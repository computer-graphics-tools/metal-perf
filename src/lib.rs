//! Instruments for performance work on Apple silicon: GPU first, plus the CPU, Neural Engine, memory, power and
//! temperatures around it.
//!
//! - [`telemetry`]: what the machine and single processes do, without privileges.
//! - [`ab`]: interleaved A/B runs with a verdict that is `inconclusive` when the noise is too large.
//! - [`shader`], [`air`], [`extract`], [`dwarf`]: what the compiler made of a kernel.
//! - [`capture`], [`profile`]: GPU traces, hardware counters and time per shader.
//! - [`bandwidth`], [`roofline`], [`host`]: the machine's limits and identity.
//!
//! A value that the system does not report is `None`, never zero. The `metal-perf` program is a thin layer over this
//! library: [`cli`] parses and runs its command line, so other tools can embed it. Depend on this crate with
//! `default-features = false` to leave it out.

#![cfg(target_os = "macos")]

pub mod ab;
pub mod air;
mod air_module;
pub mod bandwidth;
mod bytes;
pub mod capture;
mod cf;
mod child;
#[cfg(feature = "cli")]
pub mod cli;
pub mod dwarf;
mod error;
pub mod extract;
mod gpu;
mod gpu_binary;
pub mod host;
mod iokit;
pub mod profile;
pub mod roofline;
pub mod shader;
mod staging;
mod statistics;
mod sysctl;
pub mod telemetry;
mod verdict;

pub use crate::{
    error::ChildError,
    statistics::{geometric_mean, geometric_mean_interval, median},
    verdict::{AcceptanceRule, Evaluation, Verdict},
};
