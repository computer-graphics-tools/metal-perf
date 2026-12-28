#[cfg(target_os = "macos")]
pub use crate::apple::bandwidth::Error as DeviceError;
use crate::roofline::Number;
#[cfg(not(target_os = "macos"))]
pub use crate::roofline::vulkan::Error as DeviceError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Device(#[from] DeviceError),
    #[error("the matrix units computed wrong {sums:?} sums of {inputs:?} products")]
    WrongResult {
        inputs: Number,
        sums: Number,
    },
    #[error("the kernel's operations and bytes must be positive and finite")]
    Work,
}
