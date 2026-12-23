use std::{env, error::Error, process::ExitCode};

use metal_perf::cli::run;

fn main() -> ExitCode {
    run(env::args().skip(1).collect()).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        let mut source = error.source();
        while let Some(cause) = source {
            eprintln!("  caused by: {cause}");
            source = cause.source();
        }
        ExitCode::FAILURE
    })
}
