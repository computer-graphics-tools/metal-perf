#[cfg(target_os = "android")]
use std::io;

#[cfg(target_os = "android")]
use crate::perfetto;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(not(target_os = "android"))]
    #[error("telemetry needs an NVIDIA GPU and its driver")]
    NoDriver(#[from] libloading::Error),
    #[cfg(not(target_os = "android"))]
    #[error("{call} failed, NVML error {status}")]
    Nvml {
        call: &'static str,
        status: i32,
    },
    #[cfg(target_os = "android")]
    #[error("could not ask the system for {service}")]
    System {
        service: &'static str,
        #[source]
        source: io::Error,
    },
    #[cfg(target_os = "android")]
    #[error(transparent)]
    Perfetto(#[from] perfetto::Error),
}
