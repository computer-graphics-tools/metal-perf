use clap::Subcommand;

use crate::telemetry::{Error, catalog_args::CatalogArgs, run_args::RunArgs, status_args::StatusArgs};

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {
    /// Sample thermal state, IOAccelerator utilization, GPU P-states, and energy/power over a short window
    Status(StatusArgs),
    /// Execute a command bracketed by IOReport Energy Model and GPU Stats snapshots
    Run(RunArgs),
    /// Enumerate live GPURawCounter.framework source groups, sources, triggers, and counters
    Catalog(CatalogArgs),
}

impl TelemetryCommand {
    pub fn run(&self) -> Result<(), Error> {
        match self {
            Self::Status(arguments) => arguments.run(),
            Self::Run(arguments) => arguments.run(),
            Self::Catalog(arguments) => arguments.run(),
        }
    }
}
