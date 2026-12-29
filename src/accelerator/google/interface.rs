//! The functions of `libedgetpu_litert.so` that the probe calls. LiteRT declares them in `edgetpu_compiler_api.h`,
//! `sb_api.h` and `sb_api_features.h`.

use std::ffi::{c_char, c_int, c_void};

use libloading::Library;

pub type Handle = *mut c_void;
type Name = *const c_char;

pub const MODEL: c_int = 2;
pub const ACCELERATOR_NODE: c_int = 2;
pub const TENSOR_EDGE: c_int = 1;
pub const HARDWARE_BUFFER: c_int = 1;
pub const METRICS_SUMMARY: c_int = 1;

/// Named numbers about the last run. The driver owns both lists.
#[repr(C)]
pub struct Metrics {
    pub version: c_int,
    pub count: c_int,
    pub names: *const Name,
    pub values: *const i64,
}

macro_rules! interface {
    ($($field:ident: $name:literal = fn($($argument:ty),*) -> $result:ty,)*) => {
        pub struct Interface {
            $(pub $field: unsafe extern "C" fn($($argument),*) -> $result,)*
        }

        impl Interface {
            pub fn new(library: &Library) -> Result<Self, libloading::Error> {
                // SAFETY: the types are those in the headers.
                unsafe { Ok(Self { $($field: *library.get($name)?,)* }) }
            }
        }
    };
}

interface! {
    create_compiler: b"EdgeTpuCompilerCreate" = fn(*mut Handle) -> c_int,
    free_compiler: b"EdgeTpuCompilerDestroy" = fn(Handle) -> (),
    compile: b"EdgeTpuCompilerCompileFlatbuffer" = fn(
        Handle, *const u8, usize, *const u8, usize, *mut *mut *mut c_char, *mut *mut usize, *mut usize, *mut *mut c_char
    ) -> c_int,
    free_code: b"EdgeTpuCompilerFreeCompiledCode" = fn(Handle, *mut *mut c_char, *mut usize, usize) -> (),
    free_message: b"EdgeTpuCompilerFreeErrorMessage" = fn(Handle, *mut c_char) -> (),
    initialize: b"thrInitialize" = fn() -> c_int,
    version: b"thrGetVendorApiVersion" = fn() -> Name,
    create_context: b"thrContextCreate" = fn() -> Handle,
    free_context: b"thrContextDelete" = fn(Handle) -> c_int,
    set_attribute: b"thrVendorSetSystemAttributeStr" = fn(Handle, Name, Name) -> c_int,
    load_code: b"thrLoadSqContainer" = fn(Handle, c_int, *const c_char, usize, *mut u64) -> c_int,
    unload_code: b"thrUnloadSqContainer" = fn(Handle, u64) -> c_int,
    create_graph: b"thrGraphCreate" = fn(Handle) -> Handle,
    free_graph: b"thrGraphDelete" = fn(Handle) -> c_int,
    add_node: b"thrGraphAddSqNode" = fn(Handle, Name, c_int) -> c_int,
    annotate_graph: b"thrGraphAnnotateGraph" = fn(Handle, Name, Name) -> c_int,
    assign_code: b"thrGraphAssignSq" = fn(Handle, Name, u64, Name) -> c_int,
    add_edge: b"thrGraphAddEdge" = fn(Handle, Name, c_int) -> c_int,
    connect_input: b"thrGraphConnectNodeInput" = fn(Handle, Name, Name) -> c_int,
    connect_output: b"thrGraphConnectNodeOutput" = fn(Handle, Name, Name) -> c_int,
    set_input: b"thrGraphSetInputEdge" = fn(Handle, Name) -> c_int,
    set_output: b"thrGraphSetOutputEdge" = fn(Handle, Name) -> c_int,
    register_buffer: b"thrRegisterBuffer" = fn(Handle, c_int, *mut c_void, usize, *mut u64) -> c_int,
    unregister_buffer: b"thrUnregisterBuffer" = fn(Handle, u64) -> c_int,
    create_invocation: b"thrInvocationContextGet" = fn(Handle, Handle) -> Handle,
    free_invocation: b"thrInvocationContextDelete" = fn(Handle, Handle) -> c_int,
    attach_buffer: b"thrInvocationContextAttachBuffer" = fn(Handle, Handle, Name, u64) -> c_int,
    detach_buffer: b"thrInvocationContextDetachBuffer" = fn(Handle, Handle, Name, u64) -> c_int,
    prepare: b"thrInvocationContextPrepareForInvoke" = fn(Handle, bool) -> c_int,
    invoke: b"thrInvocationContextInvokeOnce" = fn(Handle) -> c_int,
    wait: b"thrInvocationContextWait" = fn(Handle) -> c_int,
    start_metrics: b"thrInvocationContextStartMetricsCollection" = fn(Handle, c_int) -> c_int,
    stop_metrics: b"thrInvocationContextStopMetricsCollection" = fn(Handle, *mut Metrics) -> c_int,
}
