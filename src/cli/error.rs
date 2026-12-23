use std::io;

use crate::{ab, air, bandwidth, capture, dwarf, extract, profile, shader, telemetry};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Ab(#[from] ab::Error),
    #[error(transparent)]
    Air(#[from] air::Error),
    #[error(transparent)]
    Bandwidth(#[from] bandwidth::Error),
    #[error(transparent)]
    Capture(#[from] capture::Error),
    #[error(transparent)]
    Dwarf(#[from] dwarf::Error),
    #[error(transparent)]
    Extract(#[from] extract::Error),
    #[error(transparent)]
    Profile(#[from] profile::Error),
    #[error(transparent)]
    Shader(#[from] shader::Error),
    #[error(transparent)]
    Telemetry(#[from] telemetry::Error),
    #[error("could not print JSON")]
    Json(#[from] serde_json::Error),
    #[error("could not run ssh")]
    Ssh(#[source] io::Error),
}
