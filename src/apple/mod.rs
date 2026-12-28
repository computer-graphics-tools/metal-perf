//! Instruments that only macOS on Apple silicon has.

pub mod ab;
pub mod air;
mod air_module;
pub mod bandwidth;
mod bytes;
pub mod capture;
mod cf;
mod child;
pub mod dwarf;
mod error;
pub mod extract;
pub mod gpu;
mod gpu_binary;
pub mod host;
mod iokit;
pub mod profile;
pub mod shader;
mod staging;
mod statistics;
mod sysctl;
pub mod telemetry;
mod verdict;

pub use crate::apple::{
    error::ChildError,
    statistics::{geometric_mean, geometric_mean_interval, median},
    verdict::{AcceptanceRule, Evaluation, Verdict},
};
