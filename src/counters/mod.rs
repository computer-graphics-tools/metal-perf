//! Hardware counters of the GPU while a command runs, and the list of those that are known.
//!
//! NVIDIA GPUs are read through CUPTI, which must be on the machine. Phones with an Adreno GPU are read through its kernel
//! driver and, like those with a PowerVR GPU, through Perfetto; both are part of the system.

#[cfg(target_os = "android")]
mod adreno;
mod error;
mod known;
#[cfg(not(target_os = "android"))]
mod nvidia;
#[cfg(target_os = "android")]
mod perfetto;
#[cfg(not(target_os = "android"))]
mod push_value;
mod readings;

pub use crate::counters::{
    error::Error,
    known::{KnownCounter, Source, known},
    readings::{CounterReading, CounterRun, run},
};
#[cfg(not(target_os = "android"))]
pub use crate::counters::{
    error::InvalidPush,
    nvidia::{CounterValue, KernelCounters, KernelRun, profile},
    push_value::PushValue,
};
