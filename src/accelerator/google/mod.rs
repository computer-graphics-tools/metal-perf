//! The TPU in Google Tensor chips, through the library that Google ships with the phone and declares in LiteRT.

mod code;
mod flatbuffer;
mod hardware_buffer;
mod interface;
mod model;
mod products;
mod tpu;

pub use crate::accelerator::google::tpu::Tpu;
