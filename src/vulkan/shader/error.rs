use std::{io, path::PathBuf};

use ash::vk;

use crate::vulkan;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the input is not a complete SPIR-V module")]
    NotSpirv,
    #[error("the module has no compute kernel named `{0}`")]
    MissingFunction(String),
    #[error("the module has several compute kernels or none ({}); pass --function", .0.join(", "))]
    AmbiguousFunction(Vec<String>),
    #[error("the module has no specialization constant `{0}`")]
    MissingConstant(String),
    #[error("the specialization constant `{name}` has {bits} bits, unlike the given value")]
    ConstantType {
        name: String,
        bits: u32,
    },
    #[error("cannot tell what kind of resource is bound at set {set}, binding {binding}")]
    UnknownBinding {
        set: u32,
        binding: u32,
    },
    #[error(transparent)]
    Driver(#[from] vulkan::Error),
    #[error("Vulkan reported an error")]
    Vulkan(#[from] vk::Result),
    #[error("the driver does not tell what it compiled (VK_KHR_pipeline_executable_properties)")]
    NoStatistics,
}
