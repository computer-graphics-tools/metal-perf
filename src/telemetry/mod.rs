//! Clocks, power, temperatures and other sensors, without administrator rights.
//!
//! NVIDIA GPUs are read through NVML and, on Windows, NVAPI, both part of the driver. Android phones are read through
//! system services.

#[cfg(target_os = "android")]
mod android;
mod error;
#[cfg(target_os = "android")]
mod hexagon;
#[cfg(windows)]
mod nvapi;
#[cfg(not(target_os = "android"))]
mod nvidia;

use serde::Serialize;

#[cfg(target_os = "android")]
pub use crate::telemetry::android::{sample, slowdowns};
pub use crate::telemetry::error::Error;
#[cfg(not(target_os = "android"))]
pub use crate::telemetry::nvidia::sample;

/// A sensor that the system does not report is left out, never zero.
#[derive(Debug, Clone, Serialize)]
pub struct Sensor {
    pub name: String,
    pub value: f64,
    pub unit: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Telemetry {
    pub device: String,
    pub sensors: Vec<Sensor>,
    /// Why the device runs slower than it can.
    pub slowdowns: Vec<String>,
}
