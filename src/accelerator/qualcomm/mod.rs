//! The Hexagon processor in Snapdragon chips, through the library that Qualcomm ships with the phone.

mod hexagon;
mod interface;
mod products;

pub use crate::accelerator::qualcomm::hexagon::Hexagon;
