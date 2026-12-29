use ash::vk;

use crate::vulkan;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Driver(#[from] vulkan::Error),
    #[error("Vulkan reported an error")]
    Vulkan(#[from] vk::Result),
    #[error("the GPU cannot compute with 16-bit floats")]
    NoFloat16,
    #[error("no memory type fits a probe buffer")]
    NoMemoryType,
    #[error("buffers of {0} GiB are not a positive size that the GPU can allocate and address")]
    BufferSize(f64),
    #[error("a probe took no time, however much work it got")]
    NoTime,
}
