//! Private `llvm.agx*` intrinsics of the Metal toolchain: their names, read from the toolchain
//! binaries, and their signatures, recovered from the LLVM verifier inside `metal-as`.

mod error;
mod intrinsics_args;
mod signature_oracle;

pub use error::Error;
pub use intrinsics_args::IntrinsicsArgs;
