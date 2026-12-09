#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Ab(#[from] crate::ab::Error),
    #[error(transparent)]
    Air(#[from] crate::air::Error),
    #[error(transparent)]
    Bandwidth(#[from] crate::bandwidth::Error),
    #[error(transparent)]
    Capture(#[from] crate::capture::Error),
    #[error(transparent)]
    Dwarf(#[from] crate::dwarf::Error),
    #[error(transparent)]
    Extract(#[from] crate::extract::Error),
    #[error(transparent)]
    Profile(#[from] crate::profile::Error),
    #[error(transparent)]
    Shader(#[from] crate::shader::Error),
    #[error(transparent)]
    Telemetry(#[from] crate::telemetry::Error),
}
