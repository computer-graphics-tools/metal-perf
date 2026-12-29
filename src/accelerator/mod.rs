//! How fast a phone's neural accelerator multiplies, reads weights and answers a call, through the library that its vendor
//! ships with the phone: the Hexagon in Snapdragon chips or the TPU in Google Tensor chips.
//!
//! Those libraries only run whole graphs that they compiled themselves. The probe therefore times stacks of matrix products:
//! what one more layer adds is the rate, and what is left without layers is the cost of a call.

mod error;
mod google;
mod limits;
mod qualcomm;
mod stack;

pub use crate::accelerator::{
    error::Error,
    limits::{AcceleratorLimits, ProductRate},
};
