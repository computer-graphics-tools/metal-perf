use std::{
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    path::Path,
};

use metal::{
    FunctionConstantValue, MTLFunctionType,
    prelude::{
        MTLComputePipelineDescriptor, MTLComputePipelineState, MTLDevice, MTLFunction, MTLFunctionConstantValues,
        MTLLibrary, MTLLibraryExt, ProtocolObject, Retained,
    },
};
use serde::{Deserialize, Serialize};

use crate::{
    apple::{
        cf::{cf_array_get, cf_array_len, cf_data_bytes, cf_dict_get, cf_number_i64, cf_string_to_string},
        shader::Error,
    },
    constant::{ConstantId, ConstantSpec, ConstantValue},
};

const COMPILE_PERF_STATS_OPTION: usize = (1 << 18) | 3;

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn object_getClass(obj: *const c_void) -> *const c_void;
    fn class_respondsToSelector(
        cls: *const c_void,
        sel: *const c_void,
    ) -> u8;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstructionMix {
    pub total: u32,
    pub alu: Option<u32>,
    pub fp16: Option<u32>,
    pub fp32: Option<u32>,
    pub int16: Option<u32>,
    pub int32: Option<u32>,
    pub wait: Option<u32>,
    pub branch: Option<u32>,
    pub device_load: Option<u32>,
    pub device_store: Option<u32>,
    pub device_atomic: Option<u32>,
    pub tg_load: Option<u32>,
    pub tg_store: Option<u32>,
    pub tg_atomic: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticShaderStats {
    pub temp_registers: u32,
    pub uniform_registers: Option<u32>,
    pub const_temp_registers: Option<u32>,
    pub spilled_bytes: u32,
    pub invariant_spilled_bytes: Option<u32>,
    pub threadgroup_memory_bytes: u32,
    /// `None` with `--arch`: only a pipeline built for this Mac has these limits.
    pub max_threads_per_tg: Option<u32>,
    pub simd_width: Option<u32>,
    pub machine_code_bytes: Option<u64>,
    pub nax_scratch_bytes: Option<[u32; 2]>,
    pub instruction_mix: Option<InstructionMix>,
    pub buffer_prefetch: Vec<String>,
    pub remarks: Option<String>,
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn push() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` on Drop on the same thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

pub fn resolve_host_function_name(
    library: &ProtocolObject<dyn MTLLibrary>,
    path: &Path,
    requested: Option<&str>,
) -> Result<String, Error> {
    if let Some(name) = requested {
        return Ok(name.to_owned());
    }
    let names = library.function_names();
    if names.is_empty() {
        return Err(Error::NoFunctions(path.to_owned()));
    }
    if names.len() == 1 {
        return Ok(names[0].clone());
    }
    let mut kernels = Vec::new();
    for name in &names {
        if let Some(function) = library.new_function(name)
            && function.function_type() == MTLFunctionType::KERNEL
        {
            kernels.push(name.clone());
        }
    }
    match kernels.len() {
        1 => Ok(kernels.remove(0)),
        0 => Err(Error::AmbiguousFunction {
            path: path.to_owned(),
            functions: names.to_vec(),
        }),
        _ => Err(Error::AmbiguousFunction {
            path: path.to_owned(),
            functions: kernels,
        }),
    }
}

pub fn instantiate_host_function(
    library: &ProtocolObject<dyn MTLLibrary>,
    path: &Path,
    fn_name: &str,
    constants: &[ConstantSpec],
) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, Error> {
    if constants.is_empty() {
        return library.new_function(fn_name).ok_or_else(|| Error::MissingFunction {
            path: path.to_owned(),
            function: fn_name.to_owned(),
        });
    }
    let values = MTLFunctionConstantValues::new();
    for constant in constants {
        apply_host_constant(&values, constant);
    }
    Ok(library.new_function_with_constant_values(fn_name, &values)?)
}

fn apply_host_constant(
    values: &MTLFunctionConstantValues,
    spec: &ConstantSpec,
) {
    match &spec.value {
        ConstantValue::Bool(value) => set_constant(values, &spec.id, value),
        ConstantValue::U32(value) => set_constant(values, &spec.id, value),
        ConstantValue::I32(value) => set_constant(values, &spec.id, value),
        ConstantValue::F32(value) => set_constant(values, &spec.id, value),
        ConstantValue::U16(value) => set_constant(values, &spec.id, value),
        ConstantValue::I16(value) => set_constant(values, &spec.id, value),
        ConstantValue::U8(value) => set_constant(values, &spec.id, value),
    }
}

fn set_constant(
    values: &MTLFunctionConstantValues,
    id: &ConstantId,
    value: &impl FunctionConstantValue,
) {
    match id {
        ConstantId::Index(index) => values.set_constant_value(value, *index),
        ConstantId::Name(name) => values.set_constant_value_with_name(value, name),
    }
}

pub fn compile_host_pipeline_stats(
    device: &Retained<ProtocolObject<dyn MTLDevice>>,
    function: &ProtocolObject<dyn MTLFunction>,
    include_remarks: bool,
) -> Result<StaticShaderStats, Error> {
    let desc = MTLComputePipelineDescriptor::new();
    desc.set_compute_function(Some(function));

    let _pool = AutoreleasePool::push();
    type FnNewComputePsoWithDesc = unsafe extern "C" fn(
        *const c_void,
        *const c_void,
        *const c_void,
        usize,
        *mut *mut c_void,
        *mut *mut c_void,
    ) -> *mut c_void;

    let mut refl_ptr: *mut c_void = std::ptr::null_mut();
    let mut err_ptr: *mut c_void = std::ptr::null_mut();

    // SAFETY: `device` and `desc` are valid Objective-C objects; selector signature matches
    // `-newComputePipelineStateWithDescriptor:options:reflection:error:`.
    let pso_raw = unsafe {
        let sel = sel_registerName(c"newComputePipelineStateWithDescriptor:options:reflection:error:".as_ptr());
        let send: FnNewComputePsoWithDesc = transmute(objc_msgSend as *const c_void);
        send(
            Retained::as_ptr(device).cast::<c_void>(),
            sel,
            Retained::as_ptr(&desc).cast::<c_void>(),
            COMPILE_PERF_STATS_OPTION,
            &raw mut refl_ptr,
            &raw mut err_ptr,
        )
    };

    // SAFETY: `newComputePipelineStateWithDescriptor:...` returns a +1 retained pipeline object.
    let Some(pso) = (unsafe { Retained::from_raw(pso_raw.cast::<ProtocolObject<dyn MTLComputePipelineState>>()) })
    else {
        let detail = objc_error_description(err_ptr.cast_const());
        return Err(Error::Pipeline(detail));
    };

    let pso_ptr = Retained::as_ptr(&pso).cast::<c_void>();
    let machine_code_bytes = read_pipeline_binary_size(pso_ptr);
    let max_threads_per_tg = pso.max_total_threads_per_threadgroup() as u32;
    let simd_width = pso.thread_execution_width() as u32;
    let static_tg_mem = pso.static_threadgroup_memory_length() as u32;

    let perf_dict = objc_get_object_if_supported(refl_ptr.cast_const(), c"performanceStatistics");

    let required = |key| dict_u32(perf_dict, key).ok_or(Error::MissingStatistic(key));
    let temp_registers = required("Temporary register count")?;
    let uniform_registers = dict_u32(perf_dict, "Uniform register count");
    let const_temp_registers = dict_u32(perf_dict, "Constant calculation temporary register count");
    let spilled_bytes = required("Spilled bytes")?;
    let invariant_spilled_bytes = dict_u32(perf_dict, "Thread invariant spilled bytes");
    let threadgroup_memory_bytes = dict_u32(perf_dict, "Threadgroup memory").unwrap_or(0).max(static_tg_mem);
    let instruction_mix = read_instruction_mix(perf_dict);
    let buffer_prefetch = dict_string_array(perf_dict, "ComputeBufferPrefetch");
    let remarks = if include_remarks {
        dict_string(perf_dict, "Remarks")
    } else {
        None
    };

    Ok(StaticShaderStats {
        temp_registers,
        uniform_registers,
        const_temp_registers,
        spilled_bytes,
        invariant_spilled_bytes,
        threadgroup_memory_bytes,
        max_threads_per_tg: Some(max_threads_per_tg),
        simd_width: Some(simd_width),
        machine_code_bytes,
        nax_scratch_bytes: None,
        instruction_mix,
        buffer_prefetch,
        remarks,
    })
}

fn read_pipeline_binary_size(pso_ptr: *const c_void) -> Option<u64> {
    let binaries = objc_get_object_if_supported(pso_ptr, c"pipelineBinaries");
    let first = cf_array_get(cf_dict_get(binaries, "compute")?, 0)?;
    let binary = objc_get_object_if_supported(first, c"binary");
    cf_data_bytes(binary).map(|bytes| bytes.len() as u64)
}

fn read_instruction_mix(perf_dict: *const c_void) -> Option<InstructionMix> {
    let total = dict_u32(perf_dict, "Instruction count")?;
    Some(InstructionMix {
        total,
        alu: dict_u32(perf_dict, "ALU instruction count"),
        fp16: dict_u32(perf_dict, "FP16 instruction count"),
        fp32: dict_u32(perf_dict, "FP32 instruction count"),
        int16: dict_u32(perf_dict, "INT16 instruction count"),
        int32: dict_u32(perf_dict, "INT32 instruction count"),
        wait: dict_u32(perf_dict, "Wait instruction count"),
        branch: dict_u32(perf_dict, "Branch instruction count"),
        device_load: dict_u32(perf_dict, "Device load instruction count"),
        device_store: dict_u32(perf_dict, "Device store instruction count"),
        device_atomic: dict_u32(perf_dict, "Device atomic instruction count"),
        tg_load: dict_u32(perf_dict, "Threadgroup load instruction count"),
        tg_store: dict_u32(perf_dict, "Threadgroup store instruction count"),
        tg_atomic: dict_u32(perf_dict, "Threadgroup atomic instruction count"),
    })
}

fn objc_get_object_if_supported(
    obj: *const c_void,
    sel_name: &CStr,
) -> *const c_void {
    if obj.is_null() {
        return std::ptr::null();
    }
    type FnGetObj = unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void;
    // SAFETY: Checks `class_respondsToSelector` before sending zero-argument object getter message.
    unsafe {
        let cls = object_getClass(obj);
        if cls.is_null() {
            return std::ptr::null();
        }
        let sel = sel_registerName(sel_name.as_ptr());
        if class_respondsToSelector(cls, sel) == 0 {
            return std::ptr::null();
        }
        let send: FnGetObj = transmute(objc_msgSend as *const c_void);
        send(obj, sel)
    }
}

fn objc_error_description(err_ptr: *const c_void) -> String {
    let desc = objc_get_object_if_supported(err_ptr, c"localizedDescription");
    cf_string_to_string(desc).unwrap_or_else(|| "unknown Metal pipeline error".to_owned())
}

fn dict_u32(
    dict: *const c_void,
    key: &str,
) -> Option<u32> {
    u32::try_from(cf_number_i64(cf_dict_get(dict, key)?)?).ok()
}

fn dict_string(
    dict: *const c_void,
    key: &str,
) -> Option<String> {
    cf_string_to_string(cf_dict_get(dict, key)?)
}

fn dict_string_array(
    dict: *const c_void,
    key: &str,
) -> Vec<String> {
    let Some(array) = cf_dict_get(dict, key) else {
        return Vec::new();
    };
    (0..cf_array_len(array)).filter_map(|index| cf_string_to_string(cf_array_get(array, index)?)).collect()
}
