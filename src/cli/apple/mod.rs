//! Commands that only macOS on Apple silicon has.

mod ab;
mod ab_chart;
mod air;
mod bandwidth;
mod binary;
mod capture;
mod dashboard;
mod host;
mod output;
mod profile;
mod shader;
mod telemetry;

use std::process::ExitCode;

use clap::Subcommand;

use crate::{
    apple::Verdict,
    cli::{
        Error,
        apple::{
            ab::AbCommand,
            air::AirArgs,
            bandwidth::BandwidthArgs,
            binary::{ExtractArgs, InlinesArgs, LinesArgs},
            capture::CaptureArgs,
            host::HostArgs,
            profile::{CountersArgs, ProfileArgs, ShadersArgs},
            shader::ShaderArgs,
            telemetry::TelemetryCommand,
        },
    },
};

const REJECTED: u8 = 3;
const INCONCLUSIVE: u8 = 4;

#[derive(Debug, Subcommand)]
pub enum AppleCommand {
    /// Identify the chip, macOS and Xcode tools
    Host(HostArgs),
    /// Measure peak GPU read and copy bandwidth
    Bandwidth(BandwidthArgs),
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

impl AppleCommand {
    pub fn run(self) -> Result<ExitCode, Error> {
        match self {
            Self::Host(arguments) => arguments.run()?,
            Self::Bandwidth(arguments) => arguments.run()?,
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
