//! The fastest a kernel can run on this chip, from its arithmetic, its memory traffic and measured ceilings.
//!
//! Metal measures them on macOS, Vulkan on every other system.

mod error;
mod limits;
#[cfg(target_os = "macos")]
mod metal;
#[cfg(not(target_os = "macos"))]
mod vulkan;

pub use crate::roofline::{
    error::{DeviceError, Error},
    limits::{Bound, ChipLimits, KernelLimit, MatrixRate, Number, Precision, Staging, Work},
};
