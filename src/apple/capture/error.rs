use std::{io, path::PathBuf, process::ExitStatus};

use crate::apple::error::ChildError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} exists; gpucapture needs a new path")]
    OutputExists(PathBuf),
    #[error("could not resolve {path} to an absolute path")]
    ResolveOutput {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{program} did not run to completion")]
    Target {
        program: String,
        #[source]
        source: ChildError,
    },
    #[error("could not run gpucapture (it ships with Xcode 27 and later)")]
    Gpucapture(#[source] io::Error),
    #[error("the target exited with {0} before it became capturable")]
    ExitedEarly(ExitStatus),
    #[error("the target was not listed by `gpucapture list` within {0} s")]
    Timeout(u64),
    #[error("gpucapture start exited with {0}")]
    CaptureFailed(ExitStatus),
    #[error("the trace was written to {path}, but the target exited with {status}")]
    TargetFailed {
        path: PathBuf,
        status: ExitStatus,
    },
    #[error("gpucapture was still recording after {0} s; it was stopped and the trace is incomplete")]
    CaptureTimeout(u64),
}
