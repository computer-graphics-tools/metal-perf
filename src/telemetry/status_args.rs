use std::{
    thread,
    time::{Duration, Instant},
};

use clap::Args;
use serde::Serialize;

use crate::telemetry::{
    Error,
    ioreport::{IoReportSampler, TelemetryDelta},
};

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Sampling window in milliseconds for delta energy and GPU P-state residency
    #[arg(long, default_value_t = 250)]
    sample_ms: u64,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Serialize)]
struct StatusReport {
    ready_for_bench: bool,
    telemetry: TelemetryDelta,
}

impl StatusArgs {
    pub fn run(&self) -> Result<(), Error> {
        let sampler = IoReportSampler::open()?;
        let t0 = Instant::now();
        let s0 = sampler.sample()?;
        thread::sleep(Duration::from_millis(self.sample_ms.max(10)));
        let s1 = sampler.sample()?;
        let elapsed = t0.elapsed();
        let telemetry = sampler.delta(&s0, &s1, elapsed)?;

        let ready_for_bench = telemetry.thermal_state == "Nominal"
            && telemetry.ioaccel.device_utilization_pct.is_some_and(|u| u <= 25)
            && telemetry.gpu_active_pct.is_none_or(|a| a <= 25.0);

        if self.json {
            let payload = StatusReport {
                ready_for_bench,
                telemetry,
            };
            println!("{}", serde_json::to_string_pretty(&payload)?);
            return Ok(());
        }

        println!("ready_for_bench: {ready_for_bench}");
        println!("thermal_state:   {}", telemetry.thermal_state);
        println!(
            "ioaccel_util:    {}",
            telemetry
                .ioaccel
                .device_utilization_pct
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "unavailable".to_owned())
        );
        if let Some(active) = telemetry.gpu_active_pct {
            let freq =
                telemetry.gpu_freq_mhz.map(|m| format!("{m:.0} MHz")).unwrap_or_else(|| "freq unavailable".to_owned());
            println!("gpu_pstate:      {active:.1}% active ({freq}) over {:.1} ms", telemetry.duration_ms);
        }
        println!(
            "power (W):       GPU={}  DRAM={}  CPU={}  ANE={}",
            fmt_w(telemetry.gpu_power_w),
            fmt_w(telemetry.dram_power_w),
            fmt_w(telemetry.cpu_power_w),
            fmt_w(telemetry.ane_power_w),
        );
        if let Some(bytes) = telemetry.ioaccel.in_use_system_memory_bytes {
            println!("gpu_mem_in_use:  {:.2} MiB", bytes as f64 / (1024.0 * 1024.0));
        }
        Ok(())
    }
}

fn fmt_w(val: Option<f64>) -> String {
    val.map(|v| format!("{v:.2}")).unwrap_or_else(|| "n/a".to_owned())
}
