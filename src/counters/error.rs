use std::io;
#[cfg(not(target_os = "android"))]
use std::{ffi::NulError, path::PathBuf};

#[cfg(not(target_os = "android"))]
use ash::vk;

#[cfg(target_os = "android")]
use crate::perfetto;
#[cfg(not(target_os = "android"))]
use crate::shader;
use crate::vulkan;

/// A `--push` that is neither `buffer` nor a value.
#[cfg(not(target_os = "android"))]
#[derive(Debug, thiserror::Error)]
#[error("invalid --push `{0}`; expected buffer or <bool|u32|i32|f32|u16|i16|u8>:<value>")]
pub struct InvalidPush(pub String);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Driver(#[from] vulkan::Error),
    #[error("metal-perf has no counter list for {0}")]
    UnknownGpu(String),
    #[error("could not run the command")]
    Command(#[source] io::Error),
    #[error("the command ended before the first sample; use a shorter --interval-us or a longer command")]
    NoSamples,
    #[cfg(not(target_os = "android"))]
    #[error(
        "NVIDIA's counters need CUPTI, a part of the CUDA toolkit (https://developer.nvidia.com/cuda-downloads); none in {}. \
         Pass its folder with --cupti",
        .0.display()
    )]
    NoCupti(PathBuf),
    #[cfg(not(target_os = "android"))]
    #[error("a counter name contains a zero byte")]
    Name(#[from] NulError),
    #[cfg(not(target_os = "android"))]
    #[error("could not load NVIDIA's library")]
    Library(#[from] libloading::Error),
    #[cfg(not(target_os = "android"))]
    #[error("CUDA could not start, error {0}")]
    Cuda(i32),
    #[cfg(not(target_os = "android"))]
    #[error("{call} failed: {reason}")]
    Nvidia {
        call: &'static str,
        reason: String,
    },
    #[cfg(not(target_os = "android"))]
    #[error(
        "the GPU needs {0} passes for a counter and sampling has only one; `metal-perf counters kernel` repeats a kernel"
    )]
    Passes(usize),
    #[cfg(not(target_os = "android"))]
    #[error("samples were lost because the counter buffer was full; use a longer --interval-us or fewer counters")]
    Overflow,
    #[cfg(not(target_os = "android"))]
    #[error("the GPU lost some counts of a kernel")]
    Dropped,
    #[cfg(not(target_os = "android"))]
    #[error("counting around a kernel needs an NVIDIA GPU, and {0} is the fastest one here")]
    NotNvidia(String),
    #[cfg(not(target_os = "android"))]
    #[error(transparent)]
    Shader(#[from] shader::Error),
    #[cfg(not(target_os = "android"))]
    #[error("Vulkan reported an error")]
    Vulkan(#[from] vk::Result),
    #[cfg(not(target_os = "android"))]
    #[error("the GPU runs at least one group and at most {0:?} groups in each direction")]
    Groups([u32; 3]),
    #[cfg(not(target_os = "android"))]
    #[error("the GPU takes at most {0} bytes of push constants")]
    PushSize(u32),
    #[cfg(not(target_os = "android"))]
    #[error("set {set}, binding {binding} is no buffer, and only buffers can be made for a kernel")]
    Binding {
        set: u32,
        binding: u32,
    },
    #[error("this GPU cannot read a counter called `{0}` here; `metal-perf counters list` shows all")]
    UnknownCounter(String),
    #[cfg(target_os = "android")]
    #[error("the raw and the driver's counters cannot be read together; ask for one kind at a time")]
    MixedSources,
    #[cfg(target_os = "android")]
    #[error("the kernel driver refused {operation}")]
    Kernel {
        operation: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(target_os = "android")]
    #[error("no free hardware counter for `{name}`; {group} counts only a few at a time")]
    NoFreeCounter {
        name: &'static str,
        group: &'static str,
    },
    #[cfg(target_os = "android")]
    #[error("could not run {program}")]
    System {
        program: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(target_os = "android")]
    #[error(transparent)]
    Perfetto(#[from] perfetto::Error),
}
