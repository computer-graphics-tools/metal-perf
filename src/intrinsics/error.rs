use std::{io, path::PathBuf};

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
    #[error("could not run {program}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error(
        "`xcrun -f {tool}` failed: {stderr} (install the Metal toolchain with `xcodebuild -downloadComponent MetalToolchain`)"
    )]
    Toolchain {
        tool: String,
        stderr: String,
    },
    #[error("`metal-objdump -d {path}` failed: {stderr}")]
    Disassembly {
        path: PathBuf,
        stderr: String,
    },
    #[error("no intrinsic name matches {0}")]
    NoMatch(String),
}
