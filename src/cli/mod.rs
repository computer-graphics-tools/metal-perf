//! The command line of `metal-perf`.

mod ab;
mod air;
mod bandwidth;
mod binary;
mod capture;
mod error;
mod host;
mod output;
mod profile;
mod remote;
mod roofline;
mod shader;
mod telemetry;

use std::{iter, process::ExitCode};

use clap::{Parser, Subcommand};

pub use crate::cli::error::Error;
use crate::{
    Verdict,
    cli::{
        ab::AbCommand,
        air::AirArgs,
        bandwidth::BandwidthArgs,
        binary::{ExtractArgs, InlinesArgs, LinesArgs},
        capture::CaptureArgs,
        host::HostArgs,
        profile::{CountersArgs, ProfileArgs, ShadersArgs},
        roofline::RooflineArgs,
        shader::ShaderArgs,
        telemetry::TelemetryCommand,
    },
};

const REJECTED: u8 = 3;
const INCONCLUSIVE: u8 = 4;

#[derive(Debug, Parser)]
#[command(name = "metal-perf", version, about = "Performance instruments for Apple silicon and Metal")]
struct Cli {
    /// Run on another Mac over SSH. metal-perf must be installed there, and file paths are paths there
    #[arg(long, value_name = "SSH_DESTINATION")]
    host: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Identify the chip, macOS and Xcode tools
    Host(HostArgs),
    /// Measure peak GPU read and copy bandwidth
    Bandwidth(BandwidthArgs),
    /// Measure the chip's compute and memory ceilings and the fastest time they allow a kernel
    Roofline(RooflineArgs),
    /// Registers, spills, occupancy cliffs and code size of a kernel, without running it
    Shader(ShaderArgs),
    /// GPU, CPU, Neural Engine, memory, power and temperatures, without privileges
    #[command(subcommand)]
    Telemetry(TelemetryCommand),
    /// Launch a command with Metal capture enabled and record a .gputrace until it exits
    Capture(CaptureArgs),
    /// Replay a .gputrace with gpudebug and fetch timelines, counters and compiler statistics
    Profile(ProfileArgs),
    /// Per-encoder, per-shader GPU time from a fetched profile
    Shaders(ShadersArgs),
    /// Timeline or per-dispatch counters with a first hypothesis for the bottleneck
    Counters(CountersArgs),
    /// Extract compiled GPU binaries from the Metal shader cache
    Extract(ExtractArgs),
    /// Code bytes per source line from the DWARF line table of a GPU binary
    Lines(LinesArgs),
    /// Exclusive code bytes per inlined function from the DWARF of a GPU binary
    Inlines(InlinesArgs),
    /// AIR call trees and intrinsic counts of a metallib, AIR archive or LLVM IR file
    Air(AirArgs),
    /// Interleaved A/B runs with a verdict; exits with 0 for keep, 3 for reject and 4 for inconclusive
    #[command(subcommand)]
    Ab(AbCommand),
}

/// Parses `arguments`, without the program name, and runs the command. Like any `clap` program, it prints help and usage
/// errors itself and exits. The exit code of an A/B run tells its verdict.
pub fn run(arguments: Vec<String>) -> Result<ExitCode, Error> {
    let program = iter::once("metal-perf".to_owned());
    let cli = Cli::parse_from(program.chain(arguments.iter().cloned()));
    match &cli.host {
        Some(host) => remote::run(host, &arguments),
        None => cli.command.run(),
    }
}

impl Command {
    fn run(self) -> Result<ExitCode, Error> {
        match self {
            Self::Host(arguments) => arguments.run()?,
            Self::Bandwidth(arguments) => arguments.run()?,
            Self::Roofline(arguments) => arguments.run()?,
            Self::Shader(arguments) => arguments.run()?,
            Self::Telemetry(command) => {
                if !command.run()? {
                    return Ok(ExitCode::FAILURE);
                }
            },
            Self::Capture(arguments) => arguments.run()?,
            Self::Profile(arguments) => arguments.run()?,
            Self::Shaders(arguments) => arguments.run()?,
            Self::Counters(arguments) => arguments.run()?,
            Self::Extract(arguments) => arguments.run()?,
            Self::Lines(arguments) => arguments.run()?,
            Self::Inlines(arguments) => arguments.run()?,
            Self::Air(arguments) => arguments.run()?,
            Self::Ab(command) => {
                return Ok(match command.run()? {
                    None | Some(Verdict::Keep) => ExitCode::SUCCESS,
                    Some(Verdict::Reject) => ExitCode::from(REJECTED),
                    Some(Verdict::Inconclusive) => ExitCode::from(INCONCLUSIVE),
                });
            },
        }
        Ok(ExitCode::SUCCESS)
    }
}
