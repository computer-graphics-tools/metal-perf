use crate::accelerator::stack::Stack;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this phone has no neural accelerator library that programs may use: {hexagon}; {tpu}")]
    Missing {
        hexagon: libloading::Error,
        tpu: libloading::Error,
    },
    #[error(transparent)]
    Library(#[from] libloading::Error),
    #[error("{call} failed with {code:#x}")]
    Call {
        call: &'static str,
        code: u64,
    },
    #[error("the compiler refused {stack:?} with status {status}: {message}")]
    Compile {
        stack: Stack,
        status: i32,
        message: String,
    },
    #[error("{stack:?} should return its input but differs from it by {mean_error} on average")]
    WrongResult {
        stack: Stack,
        mean_error: f64,
    },
    #[error("more layers were not slower, so the times say nothing: {0:?}")]
    Unstable(Stack),
}

impl Error {
    pub fn check(
        call: &'static str,
        code: u64,
    ) -> Result<(), Self> {
        if code == 0 {
            Ok(())
        } else {
            Err(Self::Call {
                call,
                code,
            })
        }
    }
}
