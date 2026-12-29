use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run perfetto")]
    Run(#[from] io::Error),
    #[error("perfetto recorded nothing: {0}")]
    Empty(String),
}
