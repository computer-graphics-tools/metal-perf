use ash::{LoadingError, vk};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no Vulkan driver is installed")]
    Driver(#[from] LoadingError),
    #[error("Vulkan reported an error")]
    Vulkan(#[from] vk::Result),
    #[error("no GPU with Vulkan 1.3 and a compute queue")]
    NoGpu,
    #[error("the GPU cannot compute with 16-bit floats")]
    NoFloat16,
    #[error("no memory type fits a probe buffer")]
    NoMemoryType,
    #[error("buffers of {0} GiB are not a positive size that the GPU can allocate and address")]
    BufferSize(f64),
    #[error("a probe took no time, however much work it got")]
    NoTime,
}
