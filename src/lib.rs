//! Command-line instruments for Apple GPU (Metal) compute performance work.
//!
//! Covers bandwidth ceilings, unprivileged AppleSMC/IOReport telemetry, sub-100ms static AGX3 shader analysis,
//! batched `gpudebug` trace profiling and M5 causal diagnostics, DWARF attribution, AIR call trees, and
//! thermal-gated LOC-regularized A/B benchmarking.

mod ab;
mod air;
mod air_module;
mod bandwidth;
mod capture;
mod command;
mod dwarf;
mod error;
mod extract;
mod gpu_binary;
mod profile;
mod shader;
mod statistics;
mod telemetry;

pub use command::Cli;
pub use error::Error;
