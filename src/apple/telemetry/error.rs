use std::{ffi::NulError, io, path::PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to load dynamic library {path}: {reason}")]
    Dlopen {
        path: PathBuf,
        reason: String,
    },
    #[error("missing symbol {symbol} in {library}")]
    MissingSymbol {
        library: &'static str,
        symbol: &'static str,
    },
    #[error("CoreFoundation error: {0}")]
    CoreFoundation(&'static str),
    #[error("IOReport call {call} failed: {detail}")]
    IoReport {
        call: &'static str,
        detail: String,
    },
    #[error("IOKit query {query} failed with status {status:#x}")]
    IoKit {
        query: &'static str,
        status: i32,
    },
    #[error("could not run the command")]
    Command(#[source] io::Error),
    #[error("could not read the resource use of process {pid}")]
    Process {
        pid: u32,
        #[source]
        source: io::Error,
    },
    #[error("telemetry cooldown timed out after {timeout_s}s: {reason}")]
    CooldownTimeout {
        timeout_s: u64,
        reason: String,
    },
    #[error("invalid C string argument")]
    NulByte(#[from] NulError),
}
