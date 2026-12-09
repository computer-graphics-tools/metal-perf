//! Sudoless Apple Silicon GPU hardware telemetry (`libIOReport.dylib`, IOKit `IOAccelerator`,
//! `NSProcessInfo`) and live `GPURawCounter.framework` counter catalog enumeration.

mod catalog_args;
mod cf;
mod error;
mod grc;
mod ioreport;
mod run_args;
mod status_args;
mod telemetry_command;

pub use error::Error;
pub use telemetry_command::TelemetryCommand;
