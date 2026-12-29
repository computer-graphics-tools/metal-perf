use std::time::Duration;

use clap::{Args, Subcommand};

use crate::{
    cli::{Error, output::print_json},
    telemetry::sample,
};

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {
    /// Read clocks, power, temperatures and other sensors once
    Status(StatusArgs),
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Time over which power is measured in milliseconds
    #[arg(long, default_value_t = 1000)]
    sample_ms: u64,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl TelemetryCommand {
    pub fn run(self) -> Result<(), Error> {
        let Self::Status(arguments) = self;
        let telemetry = sample(Duration::from_millis(arguments.sample_ms))?;
        if arguments.json {
            return Ok(print_json("telemetry status", &telemetry)?);
        }
        println!("device {}", telemetry.device);
        for sensor in &telemetry.sensors {
            println!("{:>12.3} {:<5} {}", sensor.value, sensor.unit, sensor.name);
        }
        for slowdown in &telemetry.slowdowns {
            println!("slowdown: {slowdown}");
        }
        Ok(())
    }
}
