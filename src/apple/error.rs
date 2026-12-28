use std::{io, time::Duration};

/// Why a launched command did not finish.
#[derive(Debug, thiserror::Error)]
pub enum ChildError {
    #[error("could not start the command")]
    Spawn(#[source] io::Error),
    #[error("could not wait for the command")]
    Wait(#[source] io::Error),
    #[error("the command was killed after {} s", .0.as_secs())]
    Timeout(Duration),
}
