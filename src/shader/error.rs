use std::{io, path::PathBuf};

use metal::prelude::MetalError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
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
    #[error("could not create a temporary directory")]
    Staging(#[source] io::Error),
    #[error("no Metal device is available")]
    NoDevice,
    #[error("Metal error: {0}")]
    Metal(#[from] MetalError),
    #[error("compute pipeline compilation failed: {0}")]
    Pipeline(String),
    #[error("{0} contains no shader functions")]
    NoFunctions(PathBuf),
    #[error("{path} has no function named `{function}`")]
    MissingFunction {
        path: PathBuf,
        function: String,
    },
    #[error("{path} has multiple compute kernels ({}); pass --function", functions.join(", "))]
    AmbiguousFunction {
        path: PathBuf,
        functions: Vec<String>,
    },
    #[error("invalid --const specification `{0}`; expected <index_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>")]
    InvalidConstant(String),
    #[error("offline metal-tt requires numeric constant index (FunctionConstantIndex), got named constant `{0}`")]
    OfflineNamedConstant(String),
    #[error("--threads-per-tg must be positive, got {0}")]
    InvalidThreadsPerTg(u32),
    #[error("could not run `{program}`")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("`{tool}` failed: {stderr}")]
    ToolFailed {
        tool: String,
        stderr: String,
    },
    #[error("the Metal compiler did not report `{0}` for this pipeline")]
    MissingStatistic(&'static str),
    #[error("malformed Mach-O binary")]
    Object(#[from] object::Error),
    #[error("missing Mach-O section ({segment},{section}) in {container}")]
    MissingSection {
        container: &'static str,
        segment: &'static str,
        section: &'static str,
    },
    #[error("malformed __GPU_METADATA FlatBuffer: {0}")]
    MalformedMetadata(&'static str),
}
