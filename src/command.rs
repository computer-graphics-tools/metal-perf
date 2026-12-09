use clap::{Parser, Subcommand};

use crate::{
    Error,
    ab::AbCommand,
    air::AirArgs,
    bandwidth::BandwidthArgs,
    capture::CaptureArgs,
    dwarf::{InlinesArgs, LinesArgs},
    extract::ExtractArgs,
    profile::{CountersArgs, ProfileArgs, ShadersArgs},
    shader::ShaderArgs,
    telemetry::TelemetryCommand,
};

#[derive(Debug, Parser)]
#[command(name = "metal-perf", version, about = "Instruments for Apple GPU (Metal) compute performance work")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    pub fn run(self) -> Result<(), Error> {
        self.command.run()
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Measure peak GPU read and copy bandwidth: the roofline ceiling
    Bandwidth(BandwidthArgs),
    /// Static AGX3 compiler stats, occupancy cliffs, and code size without GPU capture
    Shader(ShaderArgs),
    /// Sample Apple Silicon GPU thermal/power/P-state/bandwidth telemetry
    #[command(subcommand)]
    Telemetry(TelemetryCommand),
    /// Launch a command with Metal capture enabled and record a .gputrace until it exits
    Capture(CaptureArgs),
    /// Replay a .gputrace with gpudebug and fetch timelines, counters and compiler statistics
    Profile(ProfileArgs),
    /// Per-encoder, per-shader GPU time from a fetched profile
    Shaders(ShadersArgs),
    /// Timeline or per-dispatch counters with M5 causal bottleneck attribution
    Counters(CountersArgs),
    /// Extract compiled GPU binaries from the Metal shader cache
    Extract(ExtractArgs),
    /// Code bytes per source line from the DWARF line table of a GPU binary
    Lines(LinesArgs),
    /// Exclusive code bytes per inlined function from the DWARF of a GPU binary
    Inlines(InlinesArgs),
    /// AIR call trees and intrinsic counts of a metallib, AIR archive or LLVM IR file
    Air(AirArgs),
    /// Thermal-gated interleaved A/B benchmark runs with LOC-regularized verdict
    #[command(subcommand)]
    Ab(AbCommand),
}

impl Command {
    pub fn run(self) -> Result<(), Error> {
        match self {
            Self::Bandwidth(arguments) => arguments.run()?,
            Self::Shader(arguments) => arguments.run()?,
            Self::Telemetry(command) => command.run()?,
            Self::Capture(arguments) => arguments.run()?,
            Self::Profile(arguments) => arguments.run()?,
            Self::Shaders(arguments) => arguments.run()?,
            Self::Counters(arguments) => arguments.run()?,
            Self::Extract(arguments) => arguments.run()?,
            Self::Lines(arguments) => arguments.run()?,
            Self::Inlines(arguments) => arguments.run()?,
            Self::Air(arguments) => arguments.run()?,
            Self::Ab(command) => command.run()?,
        }
        Ok(())
    }
}
