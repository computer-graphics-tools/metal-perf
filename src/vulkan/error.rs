use ash::{LoadingError, vk};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no Vulkan driver is installed")]
    NotInstalled(#[from] LoadingError),
    #[error("Vulkan reported an error")]
    Vulkan(#[from] vk::Result),
    #[error("no GPU with Vulkan 1.3 and a compute queue")]
    NoGpu,
    #[error("no memory type fits a buffer")]
    NoMemoryType,
}
