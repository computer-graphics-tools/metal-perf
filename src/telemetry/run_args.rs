use std::{process::Command, time::Instant};

use clap::Args;
use serde::Serialize;

use crate::telemetry::{
    Error,
    ioreport::{IoReportSampler, TelemetryDelta},
};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
    /// Program and arguments to execute under telemetry bracketing
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    command: Vec<String>,
}

#[derive(Debug, Serialize)]
struct RunReport {
    command: Vec<String>,
    exit_code: Option<i32>,
    wall_ms: f64,
    telemetry: TelemetryDelta,
}

impl RunArgs {
    pub fn run(&self) -> Result<(), Error> {
        let Some((program, args)) = self.command.split_first() else {
            return Err(Error::CoreFoundation("empty command"));
        };
        let sampler = IoReportSampler::open()?;
        let t0 = Instant::now();
        let before = sampler.sample()?;
        let status = Command::new(program).args(args).status().map_err(|source| Error::Spawn {
            program: program.clone(),
            source,
        })?;
        let after = sampler.sample()?;
        let elapsed = t0.elapsed();
        let wall_ms = elapsed.as_secs_f64() * 1e3;
        let telemetry = sampler.delta(&before, &after, elapsed)?;

        if self.json {
            let report = RunReport {
                command: self.command.clone(),
                exit_code: status.code(),
                wall_ms,
                telemetry,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("exit_code: {:?}  wall_ms: {:.2}", status.code(), wall_ms);
            println!("thermal:   {}", telemetry.thermal_state);
            if let Some(active) = telemetry.gpu_active_pct {
                let freq =
                    telemetry.gpu_freq_mhz.map(|m| format!("{m:.0} MHz")).unwrap_or_else(|| "freq n/a".to_owned());
                println!("gpu:       {active:.1}% active ({freq})");
            }
            println!(
                "energy_mj: GPU={}  DRAM={}  CPU={}  ANE={}",
                fmt_num(telemetry.gpu_energy_mj),
                fmt_num(telemetry.dram_energy_mj),
                fmt_num(telemetry.cpu_energy_mj),
                fmt_num(telemetry.ane_energy_mj),
            );
            println!(
                "power_w:   GPU={}  DRAM={}  CPU={}  ANE={}",
                fmt_num(telemetry.gpu_power_w),
                fmt_num(telemetry.dram_power_w),
                fmt_num(telemetry.cpu_power_w),
                fmt_num(telemetry.ane_power_w),
            );
        }
        Ok(())
    }
}

fn fmt_num(val: Option<f64>) -> String {
    val.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".to_owned())
}
