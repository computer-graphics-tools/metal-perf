use std::{
    ffi::{CStr, c_char, c_void},
    fs, io,
    mem::transmute,
    path::{Path, PathBuf},
    process::{self, Command},
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};

use clap::Args;
use metal::{
    MTLFunctionType,
    prelude::{
        MTLComputePipelineDescriptor, MTLComputePipelineState, MTLDataType, MTLDevice, MTLDeviceExt, MTLFunction,
        MTLFunctionConstantValues, MTLLibrary, MTLLibraryExt, MetalError, ProtocolObject, Retained,
    },
};
use object::{Object, ObjectSection};
use serde::Serialize;
use serde_json::{Value, json};

const COMPILE_PERF_STATS_OPTION: usize = (1 << 18) | 3;
const SIMD_WIDTH: u32 = 32;
const MAX_SG_PER_CORE: u32 = 96;
const MAX_TG_PER_CORE: u32 = 96;
const GPR_PAIR_BLOCKS: u32 = 104;
const MAX_TG_MEM_BYTES: u32 = 32768;
const DEFAULT_AGX3_CORES: u32 = 40;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;

static STAGING_COUNTER: AtomicUsize = AtomicUsize::new(0);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *const c_void;
    fn CFStringGetCStringPtr(
        string: *const c_void,
        encoding: u32,
    ) -> *const c_char;
    fn CFStringGetLength(string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(
        length: isize,
        encoding: u32,
    ) -> isize;
    fn CFStringGetCString(
        string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFDictionaryGetValue(
        dict: *const c_void,
        key: *const c_void,
    ) -> *const c_void;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(
        array: *const c_void,
        index: isize,
    ) -> *const c_void;
    fn CFNumberGetValue(
        number: *const c_void,
        the_type: isize,
        value_ptr: *mut c_void,
    ) -> u8;
    fn CFDataGetLength(the_data: *const c_void) -> isize;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: *const c_void,
        existing: *mut u32,
    ) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: *const c_void,
        allocator: *const c_void,
        options: u32,
    ) -> *const c_void;
}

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

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("no Metal device is available")]
    NoDevice,
    #[error("Metal error: {0}")]
    Metal(#[from] MetalError),
    #[error("compute pipeline compilation failed: {0}")]
    Pipeline(String),
    #[error("{0} contains no shader functions")]
    NoFunctions(PathBuf),
    #[error("{path} has no function named `{function}`")]
    MissingFunction {
        path: PathBuf,
        function: String,
    },
    #[error("{path} has multiple compute kernels ({}); pass --function", functions.join(", "))]
    AmbiguousFunction {
        path: PathBuf,
        functions: Vec<String>,
    },
    #[error("invalid --const specification `{0}`; expected <index_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>")]
    InvalidConstant(String),
    #[error("offline metal-tt requires numeric constant index (FunctionConstantIndex), got named constant `{0}`")]
    OfflineNamedConstant(String),
    #[error("--threads-per-tg must be positive, got {0}")]
    InvalidThreadsPerTg(u32),
    #[error("could not run `{program}`")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("`{tool}` failed: {stderr}")]
    ToolFailed {
        tool: String,
        stderr: String,
    },
    #[error("malformed Mach-O binary")]
    Object(#[from] object::Error),
    #[error("missing Mach-O section ({segment},{section}) in {container}")]
    MissingSection {
        container: &'static str,
        segment: &'static str,
        section: &'static str,
    },
    #[error("malformed __GPU_METADATA FlatBuffer: {0}")]
    MalformedMetadata(&'static str),
    #[error("failed to serialize JSON output")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Args)]
pub struct ShaderArgs {
    /// Metal source (.metal) or compiled library (.metallib)
    input: PathBuf,
    /// Compute kernel function name (auto-selected if the library has one kernel)
    #[arg(long)]
    function: Option<String>,
    /// Function constant specialization: <index_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>
    #[arg(long = "const")]
    constants: Vec<String>,
    /// Preprocessor macro for .metal compilation: KEY or KEY=VALUE
    #[arg(long = "define")]
    defines: Vec<String>,
    /// Header search directory (-I) for .metal compilation
    #[arg(long = "include")]
    includes: Vec<PathBuf>,
    /// Threadgroup size used for AGX3 occupancy and cliff modeling
    #[arg(long, default_value_t = 128)]
    threads_per_tg: u32,
    /// Optional grid threadgroup count for effective occupancy
    #[arg(long)]
    grid_tgs: Option<u32>,
    /// Target architecture ("host", "applegpu_g17s", "applegpu_g18g", ...)
    #[arg(long, default_value = "host")]
    arch: String,
    /// Include LLVM optimization remarks in output
    #[arg(long)]
    remarks: bool,
    /// Emit structured JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum ConstantId {
    Index(usize),
    Name(String),
}

#[derive(Debug, Clone, PartialEq)]
enum ConstantValue {
    Bool(bool),
    U32(u32),
    I32(i32),
    F32(f32),
    U16(u16),
    I16(i16),
    U8(u8),
}

#[derive(Debug, Clone, PartialEq)]
struct ConstantSpec {
    id: ConstantId,
    value: ConstantValue,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstructionMix {
    pub total: u32,
    pub alu: u32,
    pub fp16: u32,
    pub fp32: u32,
    pub int16: u32,
    pub int32: u32,
    pub wait: u32,
    pub branch: u32,
    pub device_load: u32,
    pub device_store: u32,
    pub device_atomic: u32,
    pub tg_load: u32,
    pub tg_store: u32,
    pub tg_atomic: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct StaticShaderStats {
    pub temp_registers: u32,
    pub uniform_registers: u32,
    pub const_temp_registers: u32,
    pub spilled_bytes: u32,
    pub invariant_spilled_bytes: u32,
    pub threadgroup_memory_bytes: u32,
    pub max_threads_per_tg: u32,
    pub simd_width: u32,
    pub machine_code_bytes: Option<u64>,
    pub nax_scratch_bytes: Option<[u32; 2]>,
    pub instruction_mix: Option<InstructionMix>,
    pub buffer_prefetch: Vec<String>,
    pub remarks: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Agx3Occupancy {
    pub gpu_cores: u32,
    pub threads_per_tg: u32,
    pub sg_per_tg: u32,
    pub gpr_blocks: u32,
    pub tg_mem_aligned_bytes: u32,
    pub max_sg_by_gpr: u32,
    pub max_tg_by_gpr: u32,
    pub max_tg_by_mem: u32,
    pub max_tg_by_threads: u32,
    pub resident_tgs_per_core: u32,
    pub resident_sg_per_core: u32,
    pub static_occupancy_pct: f64,
    pub effective_occupancy_pct: Option<f64>,
    pub gprs_until_next_drop: u32,
    pub gprs_to_cut_for_gain: Option<u32>,
    pub next_tier_occupancy_pct: Option<f64>,
    pub spill_cliff: bool,
}

#[derive(Debug, Clone, Serialize)]
struct ShaderReport {
    input: PathBuf,
    function: String,
    arch: String,
    code_loc: Option<usize>,
    code_tokens: Option<usize>,
    stats: StaticShaderStats,
    occupancy: Agx3Occupancy,
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn create() -> Result<Self, Error> {
        let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("metal-perf-shader-{}-{seq}", process::id()));
        fs::create_dir_all(&path).map_err(|source| Error::Write {
            path: path.clone(),
            source,
        })?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CfOwned(*const c_void);

impl CfOwned {
    fn from_raw(ptr: *const c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an owned CoreFoundation object awaiting release.
        unsafe { CFRelease(self.0) };
    }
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

impl ShaderArgs {
    pub fn run(&self) -> Result<(), Error> {
        if self.threads_per_tg == 0 {
            return Err(Error::InvalidThreadsPerTg(self.threads_per_tg));
        }
        let constants = self.constants.iter().map(|spec| parse_constant_spec(spec)).collect::<Result<Vec<_>, _>>()?;
        let is_metal = self.input.extension().is_some_and(|ext| ext == "metal");
        let source_text = if is_metal {
            Some(fs::read_to_string(&self.input).map_err(|source| Error::Read {
                path: self.input.clone(),
                source,
            })?)
        } else {
            None
        };
        let (code_loc, code_tokens) = match source_text.as_deref() {
            Some(text) => {
                let (loc, tokens) = measure_metal_source(text);
                (Some(loc), Some(tokens))
            },
            None => (None, None),
        };

        let (function, stats, gpu_cores) = if self.arch == "host" {
            let (function, stats) = self.analyze_host(source_text.as_deref(), &constants)?;
            (function, stats, query_agx_core_count())
        } else {
            let (function, stats) = self.analyze_offline(&constants)?;
            (function, stats, DEFAULT_AGX3_CORES)
        };

        let occupancy = compute_agx3_occupancy(
            stats.temp_registers,
            stats.spilled_bytes,
            stats.threadgroup_memory_bytes,
            self.threads_per_tg,
            self.grid_tgs,
            gpu_cores,
        );

        let report = ShaderReport {
            input: self.input.clone(),
            function,
            arch: self.arch.clone(),
            code_loc,
            code_tokens,
            stats,
            occupancy,
        };

        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print_text_report(&report);
        }
        Ok(())
    }

    fn analyze_host(
        &self,
        source_text: Option<&str>,
        constants: &[ConstantSpec],
    ) -> Result<(String, StaticShaderStats), Error> {
        let device = <dyn MTLDevice>::system_default().ok_or(Error::NoDevice)?;
        let library = match source_text {
            Some(text) if self.includes.is_empty() && self.defines.is_empty() => {
                device.new_library_with_source(text, None)?
            },
            Some(_) => {
                let staging = StagingDir::create()?;
                let metallib = compile_metal_to_metallib(&self.input, &self.includes, &self.defines, staging.path())?;
                let bytes = fs::read(&metallib).map_err(|source| Error::Read {
                    path: metallib,
                    source,
                })?;
                device.new_library_with_data(&bytes)?
            },
            None => {
                let bytes = fs::read(&self.input).map_err(|source| Error::Read {
                    path: self.input.clone(),
                    source,
                })?;
                device.new_library_with_data(&bytes)?
            },
        };

        let fn_name = resolve_host_function_name(&library, &self.input, self.function.as_deref())?;
        let function = instantiate_host_function(&library, &self.input, &fn_name, constants)?;
        let stats = compile_host_pipeline_stats(&device, &function, self.remarks)?;
        Ok((fn_name, stats))
    }

    fn analyze_offline(
        &self,
        constants: &[ConstantSpec],
    ) -> Result<(String, StaticShaderStats), Error> {
        let staging = StagingDir::create()?;
        let metallib = if self.input.extension().is_some_and(|ext| ext == "metal") {
            compile_metal_to_metallib(&self.input, &self.includes, &self.defines, staging.path())?
        } else {
            std::path::absolute(&self.input).map_err(|source| Error::Read {
                path: self.input.clone(),
                source,
            })?
        };
        let fn_name = match &self.function {
            Some(name) => name.clone(),
            None => resolve_metallib_function_name(&metallib)?,
        };

        let script = build_pipelines_script(&metallib, &fn_name, constants)?;
        let script_path = staging.path().join("pipeline.mtlp-json");
        fs::write(&script_path, serde_json::to_vec(&script)?).map_err(|source| Error::Write {
            path: script_path.clone(),
            source,
        })?;

        let macho_path = staging.path().join("out.macho");
        run_xcrun_tool(
            "metal-tt",
            &[
                "-arch".to_owned(),
                self.arch.clone(),
                script_path.to_string_lossy().into_owned(),
                "-o".to_owned(),
                macho_path.to_string_lossy().into_owned(),
            ],
        )?;

        let outer_bytes = fs::read(&macho_path).map_err(|source| Error::Read {
            path: macho_path,
            source,
        })?;
        let stats = parse_offline_macho(&outer_bytes)?;
        Ok((fn_name, stats))
    }
}

fn resolve_host_function_name(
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
        if let Some(function) = library.new_function_with_name(name)
            && function.function_type() == MTLFunctionType::Kernel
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

fn instantiate_host_function(
    library: &ProtocolObject<dyn MTLLibrary>,
    path: &Path,
    fn_name: &str,
    constants: &[ConstantSpec],
) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, Error> {
    if constants.is_empty() {
        return library.new_function_with_name(fn_name).ok_or_else(|| Error::MissingFunction {
            path: path.to_owned(),
            function: fn_name.to_owned(),
        });
    }
    let values = MTLFunctionConstantValues::new();
    for constant in constants {
        apply_host_constant(&values, constant);
    }
    Ok(library.new_function_with_name_constant_values(fn_name, &values)?)
}

fn apply_host_constant(
    values: &MTLFunctionConstantValues,
    spec: &ConstantSpec,
) {
    let set = |ptr: NonNull<c_void>, data_type: MTLDataType| match &spec.id {
        ConstantId::Index(index) => values.set_constant_value_type_at_index(ptr, data_type, *index),
        ConstantId::Name(name) => values.set_constant_value_type_with_name(ptr, data_type, name),
    };
    match spec.value {
        ConstantValue::Bool(v) => {
            let byte = u8::from(v);
            set(NonNull::from(&byte).cast::<c_void>(), MTLDataType::Bool);
        },
        ConstantValue::U32(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::UInt),
        ConstantValue::I32(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::Int),
        ConstantValue::F32(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::Float),
        ConstantValue::U16(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::UShort),
        ConstantValue::I16(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::Short),
        ConstantValue::U8(v) => set(NonNull::from(&v).cast::<c_void>(), MTLDataType::UChar),
    }
}

fn compile_host_pipeline_stats(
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

    let temp_registers = dict_u32(perf_dict, "Temporary register count").unwrap_or(0);
    let uniform_registers = dict_u32(perf_dict, "Uniform register count").unwrap_or(0);
    let const_temp_registers = dict_u32(perf_dict, "Constant calculation temporary register count").unwrap_or(0);
    let spilled_bytes = dict_u32(perf_dict, "Spilled bytes").unwrap_or(0);
    let invariant_spilled_bytes = dict_u32(perf_dict, "Thread invariant spilled bytes").unwrap_or(0);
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
        max_threads_per_tg,
        simd_width,
        machine_code_bytes,
        nax_scratch_bytes: None,
        instruction_mix,
        buffer_prefetch,
        remarks,
    })
}

fn read_pipeline_binary_size(pso_ptr: *const c_void) -> Option<u64> {
    let binaries = objc_get_object_if_supported(pso_ptr, c"pipelineBinaries");
    let compute = cf_dict_get(binaries, "compute");
    let first = cf_array_get(compute, 0)?;
    let binary = objc_get_object_if_supported(first, c"binary");
    cf_data_len(binary).map(|len| len as u64)
}

fn read_instruction_mix(perf_dict: *const c_void) -> Option<InstructionMix> {
    let total = dict_u32(perf_dict, "Instruction count")?;
    Some(InstructionMix {
        total,
        alu: dict_u32(perf_dict, "ALU instruction count").unwrap_or(0),
        fp16: dict_u32(perf_dict, "FP16 instruction count").unwrap_or(0),
        fp32: dict_u32(perf_dict, "FP32 instruction count").unwrap_or(0),
        int16: dict_u32(perf_dict, "INT16 instruction count").unwrap_or(0),
        int32: dict_u32(perf_dict, "INT32 instruction count").unwrap_or(0),
        wait: dict_u32(perf_dict, "Wait instruction count").unwrap_or(0),
        branch: dict_u32(perf_dict, "Branch instruction count").unwrap_or(0),
        device_load: dict_u32(perf_dict, "Device load instruction count").unwrap_or(0),
        device_store: dict_u32(perf_dict, "Device store instruction count").unwrap_or(0),
        device_atomic: dict_u32(perf_dict, "Device atomic instruction count").unwrap_or(0),
        tg_load: dict_u32(perf_dict, "Threadgroup load instruction count").unwrap_or(0),
        tg_store: dict_u32(perf_dict, "Threadgroup store instruction count").unwrap_or(0),
        tg_atomic: dict_u32(perf_dict, "Threadgroup atomic instruction count").unwrap_or(0),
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

fn cf_string(text: &str) -> Option<CfOwned> {
    let len = isize::try_from(text.len()).ok()?;
    // SAFETY: `text` is valid UTF-8 for `len` bytes.
    let ptr = unsafe {
        CFStringCreateWithBytes(std::ptr::null(), text.as_bytes().as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0)
    };
    CfOwned::from_raw(ptr)
}

fn cf_string_to_string(ptr: *const c_void) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Verifies `ptr` is a `CFString` before reading UTF-8 bytes.
    unsafe {
        if CFGetTypeID(ptr) != CFStringGetTypeID() {
            return None;
        }
        let fast = CFStringGetCStringPtr(ptr, K_CF_STRING_ENCODING_UTF8);
        if !fast.is_null() {
            return CStr::from_ptr(fast).to_str().ok().map(str::to_owned);
        }
        let utf16_len = CFStringGetLength(ptr);
        let max_bytes = CFStringGetMaximumSizeForEncoding(utf16_len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 0 {
            return Some(String::new());
        }
        let mut buf = vec![0u8; max_bytes as usize];
        if CFStringGetCString(ptr, buf.as_mut_ptr().cast::<c_char>(), max_bytes, K_CF_STRING_ENCODING_UTF8) != 0 {
            return CStr::from_ptr(buf.as_ptr().cast::<c_char>()).to_str().ok().map(str::to_owned);
        }
    }
    None
}

fn cf_dict_get(
    dict: *const c_void,
    key: &str,
) -> *const c_void {
    if dict.is_null() {
        return std::ptr::null();
    }
    // SAFETY: Verifies `dict` is a `CFDictionary` before key lookup.
    unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return std::ptr::null();
        }
        let Some(key_cf) = cf_string(key) else {
            return std::ptr::null();
        };
        CFDictionaryGetValue(dict, key_cf.as_ptr())
    }
}

fn cf_array_get(
    array: *const c_void,
    index: usize,
) -> Option<*const c_void> {
    if array.is_null() {
        return None;
    }
    // SAFETY: Verifies `array` is a `CFArray` and bounds-checks `index`.
    unsafe {
        if CFGetTypeID(array) != CFArrayGetTypeID() {
            return None;
        }
        let count = usize::try_from(CFArrayGetCount(array)).ok()?;
        if index >= count {
            return None;
        }
        let val = CFArrayGetValueAtIndex(array, isize::try_from(index).ok()?);
        (!val.is_null()).then_some(val)
    }
}

fn cf_number_u32(ptr: *const c_void) -> Option<u32> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Verifies `ptr` is a `CFNumber` before reading `i64`.
    unsafe {
        if CFGetTypeID(ptr) != CFNumberGetTypeID() {
            return None;
        }
        let mut value = 0i64;
        if CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, (&raw mut value).cast::<c_void>()) == 0 {
            return None;
        }
        u32::try_from(value).ok()
    }
}

fn cf_data_len(ptr: *const c_void) -> Option<usize> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Verifies `ptr` is a `CFData` before reading length.
    unsafe {
        if CFGetTypeID(ptr) != CFDataGetTypeID() {
            return None;
        }
        usize::try_from(CFDataGetLength(ptr)).ok()
    }
}

fn dict_u32(
    dict: *const c_void,
    key: &str,
) -> Option<u32> {
    cf_number_u32(cf_dict_get(dict, key))
}

fn dict_string(
    dict: *const c_void,
    key: &str,
) -> Option<String> {
    cf_string_to_string(cf_dict_get(dict, key))
}

fn dict_string_array(
    dict: *const c_void,
    key: &str,
) -> Vec<String> {
    let array = cf_dict_get(dict, key);
    if array.is_null() {
        return Vec::new();
    }
    // SAFETY: Verifies `array` is a `CFArray` before reading its count.
    let count = unsafe {
        if CFGetTypeID(array) != CFArrayGetTypeID() {
            return Vec::new();
        }
        usize::try_from(CFArrayGetCount(array)).unwrap_or(0)
    };
    (0..count).filter_map(|index| cf_string_to_string(cf_array_get(array, index)?)).collect()
}

fn query_agx_core_count() -> u32 {
    // SAFETY: Queries `IOAccelerator` `gpu-core-count` property via IOKit and releases handles.
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return DEFAULT_AGX3_CORES;
        }
        let mut iterator = 0u32;
        if IOServiceGetMatchingServices(0, matching.cast_const(), &raw mut iterator) != 0 {
            return DEFAULT_AGX3_CORES;
        }
        let Some(key) = cf_string("gpu-core-count") else {
            IOObjectRelease(iterator);
            return DEFAULT_AGX3_CORES;
        };
        let mut cores = None;
        loop {
            let service = IOIteratorNext(iterator);
            if service == 0 {
                break;
            }
            let raw = IORegistryEntryCreateCFProperty(service, key.as_ptr(), std::ptr::null(), 0);
            IOObjectRelease(service);
            if let Some(owned) = CfOwned::from_raw(raw)
                && let Some(count) = cf_number_u32(owned.as_ptr())
                && count > 0
            {
                cores = Some(count);
                break;
            }
        }
        IOObjectRelease(iterator);
        cores.unwrap_or(DEFAULT_AGX3_CORES)
    }
}

fn compile_metal_to_metallib(
    input: &Path,
    includes: &[PathBuf],
    defines: &[String],
    staging: &Path,
) -> Result<PathBuf, Error> {
    let air_path = staging.join("shader.air");
    let metallib_path = staging.join("shader.metallib");
    let mut metal_args = vec!["-c".to_owned(), input.to_string_lossy().into_owned()];
    for include in includes {
        metal_args.push("-I".to_owned());
        metal_args.push(include.to_string_lossy().into_owned());
    }
    for define in defines {
        metal_args.push("-D".to_owned());
        metal_args.push(define.clone());
    }
    metal_args.push("-o".to_owned());
    metal_args.push(air_path.to_string_lossy().into_owned());
    run_xcrun_tool("metal", &metal_args)?;
    run_xcrun_tool(
        "metallib",
        &[air_path.to_string_lossy().into_owned(), "-o".to_owned(), metallib_path.to_string_lossy().into_owned()],
    )?;
    Ok(metallib_path)
}

fn resolve_metallib_function_name(metallib: &Path) -> Result<String, Error> {
    let stdout = run_xcrun_tool("metal-nm", &[metallib.to_string_lossy().into_owned()])?;
    let mut defined = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(_addr) = parts.next() else {
            continue;
        };
        let Some(kind) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        if kind == "T" {
            defined.push(name.to_owned());
        }
    }
    match defined.len() {
        0 => Err(Error::NoFunctions(metallib.to_owned())),
        1 => Ok(defined.remove(0)),
        _ => Err(Error::AmbiguousFunction {
            path: metallib.to_owned(),
            functions: defined,
        }),
    }
}

fn run_xcrun_tool(
    tool: &str,
    args: &[String],
) -> Result<String, Error> {
    let output = Command::new("xcrun").arg(tool).args(args).output().map_err(|source| Error::Spawn {
        program: format!("xcrun {tool}"),
        source,
    })?;
    if !output.status.success() {
        return Err(Error::ToolFailed {
            tool: format!("xcrun {tool}"),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn build_pipelines_script(
    metallib: &Path,
    function_name: &str,
    constants: &[ConstantSpec],
) -> Result<Value, Error> {
    let lib_path = metallib.to_string_lossy().into_owned();
    if constants.is_empty() {
        return Ok(json!({
            "libraries": {
                "paths": [{ "label": "lib", "path": lib_path }],
            },
            "pipelines": {
                "compute_pipelines": [{ "compute_function": format!("alias:lib#{function_name}") }],
            },
        }));
    }

    let mut constant_values = Vec::with_capacity(constants.len());
    for constant in constants {
        let index = match &constant.id {
            ConstantId::Index(index) => *index,
            ConstantId::Name(name) => return Err(Error::OfflineNamedConstant(name.clone())),
        };
        let (value_type, value_data) = match constant.value {
            ConstantValue::Bool(v) => ("ConstantBool", json!(v)),
            ConstantValue::U32(v) => ("ConstantUInt", json!(v)),
            ConstantValue::I32(v) => ("ConstantInt", json!(v)),
            ConstantValue::F32(v) => ("ConstantFloat", json!(v)),
            ConstantValue::U16(v) => ("ConstantUShort", json!(v)),
            ConstantValue::I16(v) => ("ConstantShort", json!(v)),
            ConstantValue::U8(v) => ("ConstantUChar", json!(v)),
        };
        constant_values.push(json!({
            "id_type": "FunctionConstantIndex",
            "id": { "data": index },
            "value_type": value_type,
            "value": { "data": value_data },
        }));
    }

    Ok(json!({
        "libraries": {
            "paths": [{ "label": "lib", "path": lib_path }],
            "specialized_functions": [{
                "label": "spec",
                "function": format!("alias:lib#{function_name}"),
                "specialized_name": "spec_fn",
                "constant_values": constant_values,
            }],
        },
        "pipelines": {
            "compute_pipelines": [{ "compute_function": "alias:spec#spec_fn" }],
        },
    }))
}

fn parse_offline_macho(outer_bytes: &[u8]) -> Result<StaticShaderStats, Error> {
    let outer = object::File::parse(outer_bytes)?;
    let compute_section = find_macho_section(&outer, "__TEXT", "__compute").ok_or(Error::MissingSection {
        container: "outer Mach-O",
        segment: "__TEXT",
        section: "__compute",
    })?;
    let inner_bytes = compute_section.data()?;
    let inner = object::File::parse(inner_bytes)?;
    let text_section = find_macho_section(&inner, "__TEXT", "__text").ok_or(Error::MissingSection {
        container: "inner __compute Mach-O",
        segment: "__TEXT",
        section: "__text",
    })?;
    let metadata_section = find_macho_section(&inner, "__GPU_METADATA", "__compute").ok_or(Error::MissingSection {
        container: "inner __compute Mach-O",
        segment: "__GPU_METADATA",
        section: "__compute",
    })?;
    let metadata = parse_gpu_metadata(metadata_section.data()?)?;

    Ok(StaticShaderStats {
        temp_registers: metadata.temp_registers,
        uniform_registers: metadata.uniform_registers,
        const_temp_registers: metadata.const_temp_registers,
        spilled_bytes: metadata.spilled_bytes,
        invariant_spilled_bytes: metadata.invariant_spilled_bytes,
        threadgroup_memory_bytes: metadata.threadgroup_memory_bytes,
        max_threads_per_tg: 1024,
        simd_width: SIMD_WIDTH,
        machine_code_bytes: Some(text_section.size()),
        nax_scratch_bytes: metadata.nax_scratch_bytes,
        instruction_mix: None,
        buffer_prefetch: Vec::new(),
        remarks: None,
    })
}

fn find_macho_section<'data, 'file>(
    file: &'file object::File<'data>,
    target_segment: &str,
    target_section: &str,
) -> Option<object::Section<'data, 'file>> {
    file.sections().find(|section| {
        section.segment_name().ok().flatten() == Some(target_segment) && section.name().ok() == Some(target_section)
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct GpuMetadata {
    pub temp_registers: u32,
    pub uniform_registers: u32,
    pub const_temp_registers: u32,
    pub spilled_bytes: u32,
    pub threadgroup_memory_bytes: u32,
    pub invariant_spilled_bytes: u32,
    pub nax_scratch_bytes: Option<[u32; 2]>,
}

pub fn parse_gpu_metadata(bytes: &[u8]) -> Result<GpuMetadata, Error> {
    let root = u32_le(bytes, 0).ok_or(Error::MalformedMetadata("missing root offset"))? as usize;
    let vt = table_vtable(bytes, root).ok_or(Error::MalformedMetadata("invalid root vtable"))?;
    let f0 = slot_offset(bytes, root, vt, 0).ok_or(Error::MalformedMetadata("missing root slot 0"))?;
    let sub_rel = u32_le(bytes, f0).ok_or(Error::MalformedMetadata("missing subtable offset"))? as usize;
    let sub = f0.checked_add(sub_rel).ok_or(Error::MalformedMetadata("subtable offset overflow"))?;
    let svt = table_vtable(bytes, sub).ok_or(Error::MalformedMetadata("invalid subtable vtable"))?;

    let temp_registers = slot_u32(bytes, sub, svt, 0).unwrap_or(0);
    let uniform_registers = slot_u32(bytes, sub, svt, 1).unwrap_or(0);
    let const_temp_registers = parse_const_temp_registers(bytes, sub, svt).unwrap_or(0);
    let spilled_bytes = slot_u32(bytes, sub, svt, 14).unwrap_or(0);
    let threadgroup_memory_bytes = slot_u32(bytes, sub, svt, 28).unwrap_or(0);
    let invariant_spilled_bytes = slot_u32(bytes, sub, svt, 31).unwrap_or(0);
    let nax_scratch_bytes = if slot_offset(bytes, sub, svt, 56).is_some() || slot_offset(bytes, sub, svt, 57).is_some()
    {
        Some([slot_u32(bytes, sub, svt, 56).unwrap_or(0), slot_u32(bytes, sub, svt, 57).unwrap_or(0)])
    } else {
        None
    };

    Ok(GpuMetadata {
        temp_registers,
        uniform_registers,
        const_temp_registers,
        spilled_bytes,
        threadgroup_memory_bytes,
        invariant_spilled_bytes,
        nax_scratch_bytes,
    })
}

fn parse_const_temp_registers(
    bytes: &[u8],
    sub: usize,
    svt: usize,
) -> Option<u32> {
    if let Some(f26) = slot_offset(bytes, sub, svt, 26)
        && let Some(vec_off) = f26.checked_add(u32_le(bytes, f26)? as usize)
        && let Some(count) = u32_le(bytes, vec_off).map(|n| n as usize)
    {
        for index in 0..count {
            let elem_ptr = vec_off.checked_add(4 + index.checked_mul(4)?)?;
            let elem = elem_ptr.checked_add(u32_le(bytes, elem_ptr)? as usize)?;
            let Some(evt) = table_vtable(bytes, elem) else {
                continue;
            };
            if let Some(name) = slot_string(bytes, elem, evt, 0)
                && name.ends_with("constant_program")
                && let Some(regs) = slot_u32(bytes, elem, evt, 2)
            {
                return Some(regs);
            }
        }
    }
    let f2 = slot_offset(bytes, sub, svt, 2)?;
    let cp = f2.checked_add(u32_le(bytes, f2)? as usize)?;
    let cp_vt = table_vtable(bytes, cp)?;
    let cp_vt_len = u16_le(bytes, cp_vt)? as usize;
    if cp_vt_len >= 6 && cp_vt_len.is_multiple_of(2) && cp_vt + cp_vt_len <= cp {
        return slot_u32(bytes, cp, cp_vt, 0);
    }
    None
}

fn u16_le(
    bytes: &[u8],
    offset: usize,
) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_le(
    bytes: &[u8],
    offset: usize,
) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn i32_le(
    bytes: &[u8],
    offset: usize,
) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn table_vtable(
    bytes: &[u8],
    table_offset: usize,
) -> Option<usize> {
    let rel = i32_le(bytes, table_offset)?;
    let vt = isize::try_from(table_offset).ok()?.checked_sub(rel as isize)?;
    let vt = usize::try_from(vt).ok()?;
    let len = u16_le(bytes, vt)? as usize;
    (len >= 4 && vt.checked_add(len)? <= bytes.len()).then_some(vt)
}

fn slot_offset(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<usize> {
    let vt_len = u16_le(bytes, vt_offset)? as usize;
    let entry_offset = 4usize.checked_add(index.checked_mul(2)?)?;
    if entry_offset.checked_add(2)? > vt_len {
        return None;
    }
    let field_offset = u16_le(bytes, vt_offset + entry_offset)? as usize;
    if field_offset == 0 {
        return None;
    }
    table_offset.checked_add(field_offset)
}

fn slot_u32(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<u32> {
    u32_le(bytes, slot_offset(bytes, table_offset, vt_offset, index)?)
}

fn slot_string(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<&str> {
    let field = slot_offset(bytes, table_offset, vt_offset, index)?;
    let str_off = field.checked_add(u32_le(bytes, field)? as usize)?;
    let len = u32_le(bytes, str_off)? as usize;
    let data = bytes.get(str_off.checked_add(4)?..str_off.checked_add(4 + len)?)?;
    std::str::from_utf8(data).ok()
}

pub fn compute_agx3_occupancy(
    temp_registers: u32,
    spilled_bytes: u32,
    tg_mem_bytes: u32,
    threads_per_tg: u32,
    grid_tgs: Option<u32>,
    gpu_cores: u32,
) -> Agx3Occupancy {
    let gpr_blocks = temp_registers.max(1).div_ceil(8);
    let max_sg_by_gpr = ((GPR_PAIR_BLOCKS / gpr_blocks) * 2).min(MAX_SG_PER_CORE);
    let sg_per_tg = threads_per_tg.max(1).div_ceil(SIMD_WIDTH);
    let tg_mem_aligned_bytes = tg_mem_bytes.saturating_add(15) & !15;
    let max_tg_by_gpr = (max_sg_by_gpr / sg_per_tg).min(MAX_TG_PER_CORE);
    let max_tg_by_mem =
        MAX_TG_MEM_BYTES.checked_div(tg_mem_aligned_bytes).map_or(MAX_TG_PER_CORE, |tgs| tgs.min(MAX_TG_PER_CORE));
    let max_tg_by_threads = (MAX_SG_PER_CORE / sg_per_tg).min(MAX_TG_PER_CORE);
    let resident_tgs_per_core = max_tg_by_gpr.min(max_tg_by_mem).min(max_tg_by_threads);
    let resident_sg_per_core = resident_tgs_per_core * sg_per_tg;
    let static_occupancy_pct = (resident_sg_per_core as f64 / MAX_SG_PER_CORE as f64) * 100.0;
    let effective_occupancy_pct = grid_tgs.map(|tgs| {
        let active_tgs = (tgs as f64 / gpu_cores.max(1) as f64).min(resident_tgs_per_core as f64);
        ((active_tgs * sg_per_tg as f64) / MAX_SG_PER_CORE as f64) * 100.0
    });
    let gprs_until_next_drop = (gpr_blocks * 8).saturating_sub(temp_registers);

    let mut gprs_to_cut_for_gain = None;
    let mut next_tier_occupancy_pct = None;
    let cap_by_other = max_tg_by_mem.min(max_tg_by_threads);
    for candidate_blocks in (1..gpr_blocks).rev() {
        let candidate_sg = ((GPR_PAIR_BLOCKS / candidate_blocks) * 2).min(MAX_SG_PER_CORE);
        let candidate_tgs = (candidate_sg / sg_per_tg).min(cap_by_other);
        if candidate_tgs > resident_tgs_per_core {
            let max_gprs_in_tier = candidate_blocks * 8;
            gprs_to_cut_for_gain = Some(temp_registers.saturating_sub(max_gprs_in_tier));
            next_tier_occupancy_pct = Some(((candidate_tgs * sg_per_tg) as f64 / MAX_SG_PER_CORE as f64) * 100.0);
            break;
        }
    }
    let spill_cliff = spilled_bytes > 0 || temp_registers > 126;

    Agx3Occupancy {
        gpu_cores,
        threads_per_tg,
        sg_per_tg,
        gpr_blocks,
        tg_mem_aligned_bytes,
        max_sg_by_gpr,
        max_tg_by_gpr,
        max_tg_by_mem,
        max_tg_by_threads,
        resident_tgs_per_core,
        resident_sg_per_core,
        static_occupancy_pct,
        effective_occupancy_pct,
        gprs_until_next_drop,
        gprs_to_cut_for_gain,
        next_tier_occupancy_pct,
        spill_cliff,
    }
}

fn parse_constant_spec(spec: &str) -> Result<ConstantSpec, Error> {
    let invalid = || Error::InvalidConstant(spec.to_owned());
    let (id_part, rhs) = spec.split_once('=').ok_or_else(invalid)?;
    if id_part.is_empty() {
        return Err(invalid());
    }
    let id = match id_part.parse::<usize>() {
        Ok(index) => ConstantId::Index(index),
        Err(_) => ConstantId::Name(id_part.to_owned()),
    };
    let (ty, val) = rhs.split_once(':').ok_or_else(invalid)?;
    let value = match ty {
        "bool" => match val {
            "true" | "1" => ConstantValue::Bool(true),
            "false" | "0" => ConstantValue::Bool(false),
            _ => return Err(invalid()),
        },
        "u32" => ConstantValue::U32(val.parse().map_err(|_| invalid())?),
        "i32" => ConstantValue::I32(val.parse().map_err(|_| invalid())?),
        "f32" => {
            let parsed: f32 = val.parse().map_err(|_| invalid())?;
            if !parsed.is_finite() {
                return Err(invalid());
            }
            ConstantValue::F32(parsed)
        },
        "u16" => ConstantValue::U16(val.parse().map_err(|_| invalid())?),
        "i16" => ConstantValue::I16(val.parse().map_err(|_| invalid())?),
        "u8" => ConstantValue::U8(val.parse().map_err(|_| invalid())?),
        _ => return Err(invalid()),
    };
    Ok(ConstantSpec {
        id,
        value,
    })
}

fn measure_metal_source(source: &str) -> (usize, usize) {
    let stripped = strip_comments(source);
    let code_loc = stripped.lines().filter(|line| !line.trim().is_empty()).count();
    let mut code_tokens = 0usize;
    let mut in_word = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if !in_word {
                code_tokens += 1;
                in_word = true;
            }
        } else if ch.is_whitespace() {
            in_word = false;
        } else {
            in_word = false;
            code_tokens += 1;
        }
    }
    (code_loc, code_tokens)
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' => {
                let quote = ch;
                out.push(ch);
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if inner == '\\' {
                        if let Some(escaped) = chars.next() {
                            out.push(escaped);
                        }
                    } else if inner == quote {
                        break;
                    }
                }
            },
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            },
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                out.push(' ');
                while let Some(inner) = chars.next() {
                    if inner == '\n' {
                        out.push('\n');
                    } else if inner == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            },
            _ => out.push(ch),
        }
    }
    out
}

fn print_text_report(report: &ShaderReport) {
    let stats = &report.stats;
    let occ = &report.occupancy;
    println!("function: {} (arch: {})", report.function, report.arch);
    if let (Some(loc), Some(tokens)) = (report.code_loc, report.code_tokens) {
        println!("source: {loc} loc, {tokens} tokens");
    }
    println!(
        "registers: {} temp ({} uniform, {} const_temp), spill: {} B (invariant {} B)",
        stats.temp_registers,
        stats.uniform_registers,
        stats.const_temp_registers,
        stats.spilled_bytes,
        stats.invariant_spilled_bytes
    );
    println!(
        "threadgroup_memory: {} B (aligned {} B), max_threads_per_tg: {}, simd_width: {}",
        stats.threadgroup_memory_bytes, occ.tg_mem_aligned_bytes, stats.max_threads_per_tg, stats.simd_width
    );
    match (stats.machine_code_bytes, stats.nax_scratch_bytes) {
        (Some(bytes), Some(nax)) => {
            println!("machine_code_bytes: {bytes}, nax_scratch_bytes: [{}, {}]", nax[0], nax[1])
        },
        (Some(bytes), None) => println!("machine_code_bytes: {bytes}"),
        (None, Some(nax)) => println!("machine_code_bytes: unavailable, nax_scratch_bytes: [{}, {}]", nax[0], nax[1]),
        (None, None) => println!("machine_code_bytes: unavailable"),
    }
    let effective = occ.effective_occupancy_pct.map_or_else(String::new, |pct| format!(", effective {pct:.2}%"));
    println!(
        "occupancy: {:.2}% ({}/{} SG, {} TG/core @ {} thr/tg, {} cores){effective}",
        occ.static_occupancy_pct,
        occ.resident_sg_per_core,
        MAX_SG_PER_CORE,
        occ.resident_tgs_per_core,
        occ.threads_per_tg,
        occ.gpu_cores
    );
    let gain = occ
        .gprs_to_cut_for_gain
        .zip(occ.next_tier_occupancy_pct)
        .map_or_else(String::new, |(cut, next)| format!(", gprs_to_cut_for_gain={cut} -> {next:.2}%"));
    let spill = if occ.spill_cliff {
        ", SPILL_CLIFF"
    } else {
        ""
    };
    println!("cliffs: gprs_until_next_drop={}{gain}{spill}", occ.gprs_until_next_drop);
    if let Some(mix) = &stats.instruction_mix {
        println!(
            "instructions: {} total (alu {}, fp16 {}, fp32 {}, int16 {}, int32 {}, wait {}, branch {})",
            mix.total, mix.alu, mix.fp16, mix.fp32, mix.int16, mix.int32, mix.wait, mix.branch
        );
        println!(
            "memory_ops: device (load {}, store {}, atomic {}), threadgroup (load {}, store {}, atomic {})",
            mix.device_load, mix.device_store, mix.device_atomic, mix.tg_load, mix.tg_store, mix.tg_atomic
        );
    }
    if !stats.buffer_prefetch.is_empty() {
        println!("buffer_prefetch: {}", stats.buffer_prefetch.join(", "));
    }
    if let Some(remarks) = &stats.remarks {
        println!("remarks:\n{remarks}");
    }
}

#[cfg(test)]
mod tests {
    use crate::shader::{
        ConstantId, ConstantSpec, ConstantValue, GpuMetadata, compute_agx3_occupancy, measure_metal_source,
        parse_constant_spec, parse_gpu_metadata,
    };

    #[test]
    fn agx3_occupancy_cliffs_match_hardware_model() {
        let occ57 = compute_agx3_occupancy(57, 0, 0, 128, None, 40);
        assert_eq!(occ57.gpr_blocks, 8);
        assert_eq!(occ57.resident_tgs_per_core, 6);
        assert_eq!(occ57.resident_sg_per_core, 24);
        assert!((occ57.static_occupancy_pct - 25.0).abs() < 1e-6);
        assert!(!occ57.spill_cliff);

        let occ85 = compute_agx3_occupancy(85, 0, 0, 128, None, 40);
        assert_eq!(occ85.gpr_blocks, 11);
        assert_eq!(occ85.resident_tgs_per_core, 4);
        assert_eq!(occ85.resident_sg_per_core, 16);
        assert!((occ85.static_occupancy_pct - (100.0 / 6.0)).abs() < 1e-6);

        let occ68 = compute_agx3_occupancy(68, 0, 0, 128, None, 40);
        assert_eq!(occ68.gpr_blocks, 9);
        assert_eq!(occ68.resident_tgs_per_core, 5);
        assert!((occ68.static_occupancy_pct - (20.0 / 96.0 * 100.0)).abs() < 1e-6);
        assert_eq!(occ68.gprs_until_next_drop, 4);
        assert_eq!(occ68.gprs_to_cut_for_gain, Some(4));
        assert!((occ68.next_tier_occupancy_pct.expect("next tier") - 25.0).abs() < 1e-6);

        let occ129 = compute_agx3_occupancy(129, 0, 0, 128, None, 40);
        assert!(occ129.spill_cliff);

        let occ_small_grid = compute_agx3_occupancy(57, 0, 0, 128, Some(40), 40);
        assert!((occ_small_grid.effective_occupancy_pct.expect("effective") - (4.0 / 96.0 * 100.0)).abs() < 1e-6);
    }

    #[test]
    fn parses_flatbuffer_gpu_metadata_slots() {
        // Build a synthetic FlatBuffer matching root -> subtable (slots 0,1,2,14,28,31,56,57)
        // and constant_program subtable (slot 0 = const_temp_registers).
        let mut buf = vec![0u8; 512];
        let write_u16 = |b: &mut [u8], off: usize, v: u16| b[off..off + 2].copy_from_slice(&v.to_le_bytes());
        let write_u32 = |b: &mut [u8], off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        let write_i32 = |b: &mut [u8], off: usize, v: i32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());

        // root at 16, root_vt at 8 (rel = 8), root[0] at field_off 4 (table_off+4 = 20 -> sub at 160)
        write_u32(&mut buf, 0, 16);
        write_u16(&mut buf, 8, 6); // vt_len
        write_u16(&mut buf, 10, 8); // object size
        write_u16(&mut buf, 12, 4); // slot 0 -> +4
        write_i32(&mut buf, 16, 8); // root - 8 = 8 (vt)
        write_u32(&mut buf, 20, 140); // 20 + 140 = 160 (sub)

        // sub at 160, svt at 32 (rel = 128), svt_len = 4 + 58*2 = 120 (32..152)
        write_i32(&mut buf, 160, 128); // 160 - 128 = 32
        write_u16(&mut buf, 32, 120);
        write_u16(&mut buf, 34, 36);
        let set_svt = |b: &mut [u8], slot: usize, fo: u16| write_u16(b, 32 + 4 + slot * 2, fo);
        set_svt(&mut buf, 0, 4);
        set_svt(&mut buf, 1, 8);
        set_svt(&mut buf, 2, 12);
        set_svt(&mut buf, 14, 16);
        set_svt(&mut buf, 28, 20);
        set_svt(&mut buf, 31, 24);
        set_svt(&mut buf, 56, 28);
        set_svt(&mut buf, 57, 32);

        write_u32(&mut buf, 164, 57); // slot 0: temp_registers
        write_u32(&mut buf, 168, 12); // slot 1: uniform_registers
        write_u32(&mut buf, 172, 128); // slot 2: 172 + 128 = 300 (constant_program)
        write_u32(&mut buf, 176, 64); // slot 14: spilled_bytes
        write_u32(&mut buf, 180, 1024); // slot 28: threadgroup_memory_bytes
        write_u32(&mut buf, 184, 32); // slot 31: invariant_spilled_bytes
        write_u32(&mut buf, 188, 256); // slot 56: nax_scratch_bytes[0]
        write_u32(&mut buf, 192, 512); // slot 57: nax_scratch_bytes[1]

        // constant_program subtable at 300, cp_vt at 280 (rel = 20)
        write_i32(&mut buf, 300, 20);
        write_u16(&mut buf, 280, 6);
        write_u16(&mut buf, 282, 8);
        write_u16(&mut buf, 284, 4); // slot 0 -> +4
        write_u32(&mut buf, 304, 19); // const_temp_registers

        let parsed = parse_gpu_metadata(&buf).expect("valid synthetic metadata");
        assert_eq!(
            parsed,
            GpuMetadata {
                temp_registers: 57,
                uniform_registers: 12,
                const_temp_registers: 19,
                spilled_bytes: 64,
                threadgroup_memory_bytes: 1024,
                invariant_spilled_bytes: 32,
                nax_scratch_bytes: Some([256, 512]),
            }
        );
    }

    #[test]
    fn measures_metal_source_and_parses_constants() {
        let src = r#"
// line comment
kernel void k(device float *out) {
    /* block
       comment */
    const char *s = "// kept in string";
    int/*split*/x = 1;
}
"#;
        let (loc, tokens) = measure_metal_source(src);
        assert_eq!(loc, 4);
        assert!(tokens >= 20);

        assert_eq!(
            parse_constant_spec("0=bool:true").expect("bool const"),
            ConstantSpec {
                id: ConstantId::Index(0),
                value: ConstantValue::Bool(true),
            }
        );
        assert_eq!(
            parse_constant_spec("TILE_K=u32:64").expect("named u32 const"),
            ConstantSpec {
                id: ConstantId::Name("TILE_K".to_owned()),
                value: ConstantValue::U32(64),
            }
        );
        assert!(parse_constant_spec("0=f32:NaN").is_err());
        assert!(parse_constant_spec("=u32:1").is_err());
    }
}
