use std::io;

#[cfg(target_os = "macos")]
use crate::apple::{ab, air, bandwidth, capture, dwarf, extract, profile, telemetry};
use crate::{
    roofline,
    shader::{self, InvalidConstant},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Ab(#[from] ab::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Air(#[from] air::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Bandwidth(#[from] bandwidth::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Capture(#[from] capture::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Dwarf(#[from] dwarf::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Extract(#[from] extract::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Profile(#[from] profile::Error),
    #[error(transparent)]
    Constant(#[from] InvalidConstant),
    #[error(transparent)]
    Shader(#[from] shader::Error),
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Telemetry(#[from] telemetry::Error),
    #[error(transparent)]
    Roofline(#[from] roofline::Error),
    #[error("could not print JSON")]
    Json(#[from] serde_json::Error),
    #[error("could not run ssh")]
    Ssh(#[source] io::Error),
}
