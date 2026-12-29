//! The command line of `metal-perf`.

#[cfg(target_os = "macos")]
mod apple;
mod error;
mod output;
mod remote;
mod roofline;
#[cfg(not(target_os = "macos"))]
mod vulkan_shader;

use std::{iter, process::ExitCode};

use clap::{Parser, Subcommand};

#[cfg(target_os = "macos")]
use crate::cli::apple::AppleCommand;
pub use crate::cli::error::Error;
use crate::cli::roofline::RooflineArgs;
#[cfg(not(target_os = "macos"))]
use crate::cli::vulkan_shader::ShaderArgs;

#[derive(Debug, Parser)]
#[command(
    name = "metal-perf",
    version,
    about = "Performance instruments for GPUs, first of all those of Apple silicon"
)]
struct Cli {
    /// Run on another machine over SSH. metal-perf must be installed there, and file paths are paths there. Windows and
    /// Linux know only `roofline` and `shader`, so only those can be sent from them
    #[arg(long, value_name = "SSH_DESTINATION")]
    host: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Measure the chip's compute and memory ceilings and the fastest time they allow a kernel
    Roofline(RooflineArgs),
    /// Show what the driver made of a SPIR-V kernel: registers, spills and code size, without running it
    #[cfg(not(target_os = "macos"))]
    Shader(ShaderArgs),
    #[cfg(target_os = "macos")]
    #[command(flatten)]
    Apple(AppleCommand),
}

/// Parses `arguments`, without the program name, and runs the command. Like any `clap` program, it prints help and usage
/// errors itself and exits. The exit code of an A/B run tells its verdict.
pub fn run(arguments: Vec<String>) -> Result<ExitCode, Error> {
    let program = iter::once("metal-perf".to_owned());
    let cli = Cli::parse_from(program.chain(arguments.iter().cloned()));
    if let Some(host) = &cli.host {
        return remote::run(host, &arguments);
    }
    match cli.command {
        Command::Roofline(arguments) => arguments.run()?,
        #[cfg(not(target_os = "macos"))]
        Command::Shader(arguments) => arguments.run()?,
        #[cfg(target_os = "macos")]
        Command::Apple(command) => return command.run(),
    }
    Ok(ExitCode::SUCCESS)
}
