//! Instruments for GPU performance work. [`roofline`] and `shader` run on macOS, Windows and Linux; the rest is for Apple silicon
//! and also covers the CPU, Neural Engine, memory, power and temperatures. `accelerator` is for Android phones.
//!
//! - `telemetry`: what the machine and single processes do, without privileges.
//! - `ab`: interleaved A/B runs with a verdict that is `inconclusive` when the noise is too large.
//! - `shader`, `air`, `extract`, `dwarf`: what the compiler made of a kernel.
//! - `capture`, `profile`: GPU traces, hardware counters and time per shader.
//! - `bandwidth`, `roofline`, `host`: the machine's limits and identity.
//!
//! A value that the system does not report is `None`, never zero. The `metal-perf` program is a thin layer over this
//! library: [`cli`] parses and runs its command line, so other tools can embed it. Depend on this crate with
//! `default-features = false` to leave it out.

#[cfg(target_os = "android")]
pub mod accelerator;
#[cfg(target_os = "macos")]
mod apple;
#[cfg(feature = "cli")]
pub mod cli;
mod constant;
#[cfg(not(target_os = "macos"))]
pub mod counters;
#[cfg(target_os = "android")]
mod perfetto;
pub mod roofline;
#[cfg(not(target_os = "macos"))]
pub mod telemetry;
#[cfg(not(target_os = "macos"))]
mod vulkan;

#[cfg(target_os = "macos")]
pub use crate::apple::{
    AcceptanceRule, ChildError, Evaluation, Verdict, ab, air, bandwidth, capture, dwarf, extract, geometric_mean,
    geometric_mean_interval, host, median, profile, shader, telemetry,
};
#[cfg(not(target_os = "macos"))]
pub use crate::vulkan::{Error as DriverError, shader};
