//! The part of the interface of `libQnnHtp.so` that the probe calls. Names are ours, positions and values the library's.

use std::ffi::{c_char, c_void};

pub type Handle = *mut c_void;
type Unused<const COUNT: usize> = [*const c_void; COUNT];

pub type GetProviders = unsafe extern "C" fn(*mut *const *const Provider, *mut u32) -> u64;

#[repr(C)]
pub struct Provider {
    backend: u32,
    name: *const c_char,
    core_version: [u32; 3],
    backend_version: [u32; 3],
    pub functions: Functions,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Functions {
    _has_capability: Unused<1>,
    pub create_backend: unsafe extern "C" fn(Handle, *const c_void, *mut Handle) -> u64,
    _backend: Unused<2>,
    pub build_id: unsafe extern "C" fn(*mut *const c_char) -> u64,
    _operations: Unused<3>,
    pub free_backend: unsafe extern "C" fn(Handle) -> u64,
    pub create_context: unsafe extern "C" fn(Handle, Handle, *const c_void, *mut Handle) -> u64,
    _context: Unused<4>,
    pub free_context: unsafe extern "C" fn(Handle, Handle) -> u64,
    pub create_graph: unsafe extern "C" fn(Handle, *const c_char, *const c_void, *mut Handle) -> u64,
    _graph: Unused<2>,
    pub add_node: unsafe extern "C" fn(Handle, Node) -> u64,
    pub finalize: unsafe extern "C" fn(Handle, Handle, Handle) -> u64,
    _retrieve: Unused<1>,
    pub execute: unsafe extern "C" fn(Handle, *const Tensor, u32, *mut Tensor, u32, Handle, Handle) -> u64,
    _execute: Unused<2>,
    pub create_tensor: unsafe extern "C" fn(Handle, *mut Tensor) -> u64,
    _profile: Unused<14>,
    pub infrastructure: unsafe extern "C" fn(*mut *const Infrastructure) -> u64,
    pub create_device: unsafe extern "C" fn(Handle, *const c_void, *mut Handle) -> u64,
    _device: Unused<2>,
    pub free_device: unsafe extern "C" fn(Handle) -> u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Infrastructure {
    kind: u32,
    pub create_vote: unsafe extern "C" fn(u32, u32, *mut u32) -> u64,
    pub free_vote: unsafe extern "C" fn(u32) -> u64,
    pub vote: unsafe extern "C" fn(u32, *const *const PowerOption) -> u64,
}

/// One setting of the accelerator's power manager: which one, then up to 16 words.
#[repr(C)]
pub struct PowerOption {
    pub option: u32,
    pub words: [u32; 16],
}

pub const POWER_CLOCKS: u32 = 1;
pub const POWER_CALL_LATENCY: u32 = 2;
pub const POWER_POLLING_TIME: u32 = 3;
pub const POWER_MODE_PERFORMANCE: u32 = 0x10;
pub const LARGEST_VOLTAGE: u32 = 0xA0;

pub const TENSOR_INPUT: u32 = 0;
pub const TENSOR_OUTPUT: u32 = 1;
pub const TENSOR_INTERNAL: u32 = 3;
pub const TENSOR_CONSTANT: u32 = 4;

pub const TYPE_FP16: u32 = 0x216;
pub const TYPE_INT8: u32 = 0x308;
pub const TYPE_INT16: u32 = 0x316;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tensor {
    pub version: u32,
    /// 32 bits, then padding.
    pub id: u64,
    pub name: *const c_char,
    pub kind: u32,
    pub format: u32,
    pub number: u32,
    pub scale: Scale,
    pub rank: u32,
    pub dimensions: *const u32,
    pub memory: u32,
    pub data: *mut c_void,
    pub bytes: u64,
    pub later_versions: [u64; 3],
}

const _: () = assert!(size_of::<Tensor>() == 144);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Scale {
    pub defined: u32,
    pub kind: u32,
    pub value: ScaleValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union ScaleValue {
    pub none: [u64; 4],
    pub tensor: StepOffset,
    pub outputs: OutputScales,
    pub narrow_outputs: NarrowOutputScales,
}

pub const SCALE_DEFINED: u32 = 1;
pub const SCALE_UNDEFINED: u32 = 0x7FFF_FFFF;
pub const SCALE_TENSOR: u32 = 0;
pub const SCALE_OUTPUTS: u32 = 1;
pub const SCALE_NARROW_OUTPUTS: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StepOffset {
    pub step: f32,
    pub offset: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputScales {
    pub axis: i32,
    pub count: u32,
    pub scales: *const StepOffset,
}

/// For weights that use fewer bits than their storage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarrowOutputScales {
    pub bits: u32,
    pub axis: i32,
    pub count: u32,
    pub steps: *const f32,
    pub offsets: *const i32,
}

#[repr(C)]
pub struct Node {
    pub version: u32,
    pub name: *const c_char,
    pub package: *const c_char,
    pub operation: *const c_char,
    pub parameter_count: u32,
    pub parameters: *const c_void,
    pub input_count: u32,
    pub inputs: *const Tensor,
    pub output_count: u32,
    pub outputs: *const Tensor,
}

const _: () = assert!(size_of::<Node>() == 80);
