use std::{io, path::PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run gpudebug (it ships with Xcode 27 and later)")]
    Spawn(#[source] io::Error),
    #[error("gpudebug {arguments} failed: {output}")]
    Failed {
        arguments: String,
        output: String,
    },
    #[error("gpudebug did not report a session id: {0}")]
    NoSession(String),
    #[error("session {0} is not listed by `gpudebug -l`")]
    SessionMissing(String),
    #[error("session {0} entered the error state")]
    SessionFailed(String),
    #[error("profiling did not complete: {0}")]
    ProfileFailed(String),
    #[error("GPU profiler lock is busy (close other gpudebug/Xcode profiling sessions; check `gpudebug -l`): {0}")]
    ProfilerLocked(String),
    #[error("timed out waiting for {0}; allow more time")]
    Timeout(&'static str),
    #[error("`{command}` returned {found} JSON documents, expected {expected}: {output}")]
    UnexpectedJson {
        command: String,
        expected: usize,
        found: usize,
        output: String,
    },
    #[error("gpudebug cannot write to {0}: its command parser splits paths at spaces")]
    PathWithSpace(PathBuf),
    #[error("{0} is not empty; earlier counters would join this profile")]
    OutputNotEmpty(PathBuf),
    #[error("gpudebug I/O failed")]
    Io(#[source] io::Error),
    #[error("invalid JSON from gpudebug")]
    Json(#[from] serde_json::Error),
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not parse {path}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{path} has an unexpected layout: {reason}")]
    Layout {
        path: PathBuf,
        reason: &'static str,
    },
    #[error("{0} holds no shader__*.json timelines; run `metal-perf profile` first")]
    NoShaders(PathBuf),
    #[error("{0} holds no dispatch_counters.json; re-run `metal-perf profile` to collect per-dispatch counters")]
    NoDispatchCounters(PathBuf),
    #[error("encoder {index} does not exist; the profile has {count}")]
    NoEncoder {
        index: usize,
        count: usize,
    },
    #[error("a shader group must look like label=regex: {0}")]
    GroupSyntax(String),
    #[error("invalid regex")]
    Regex(#[from] regex::Error),
}
