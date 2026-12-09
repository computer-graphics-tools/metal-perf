//! Unprivileged Apple Silicon hardware telemetry (`libIOReport.dylib`, `IOAccelerator`, `pmgr`,
//! `NSProcessInfo`, and `AppleSMC`).

mod cf;
mod error;
mod ioreport;
mod smc;

use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};

use clap::{Args, Subcommand};
use serde::Serialize;

pub use crate::telemetry::{
    error::Error,
    ioreport::{IoReportSampler, TelemetryDelta, is_gpu_idle, is_ready},
    smc::{SmcClient, SmcSnapshot},
};

const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: cf::CfStringRef,
        assertion_level: u32,
        assertion_name: cf::CfStringRef,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
}

/// RAII IOKit power assertion preventing macOS idle system sleep while active.
pub struct SleepGuard {
    assertion_id: u32,
}

impl SleepGuard {
    pub fn acquire(reason: &str) -> Result<Self, Error> {
        let kind = cf::cf_string("PreventUserIdleSystemSleep")?;
        let name = cf::cf_string(reason)?;
        let mut assertion_id: u32 = 0;
        // SAFETY: `kind` and `name` are valid CFStringRefs for the call; `assertion_id` is a valid out pointer.
        let status = unsafe {
            IOPMAssertionCreateWithName(kind.as_ptr(), K_IOPM_ASSERTION_LEVEL_ON, name.as_ptr(), &raw mut assertion_id)
        };
        if status != 0 {
            return Err(Error::IoKit {
                query: "IOPMAssertionCreateWithName",
                status,
            });
        }
        Ok(Self {
            assertion_id,
        })
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        // SAFETY: `self.assertion_id` was acquired by `IOPMAssertionCreateWithName` and is released once on drop.
        unsafe {
            IOPMAssertionRelease(self.assertion_id);
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {
    /// Sample thermal state, IOAccelerator utilization, GPU P-states, SMC sensors, and PMP0 bandwidth
    Status(StatusArgs),
    /// Execute a command bracketed by IOReport and AppleSMC snapshots
    Run(RunArgs),
}

impl TelemetryCommand {
    pub fn run(&self) -> Result<(), Error> {
        match self {
            Self::Status(arguments) => arguments.run(),
            Self::Run(arguments) => arguments.run(),
        }
    }
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Sampling window in milliseconds for delta energy, bandwidth, and GPU P-state residency
    #[arg(long, default_value_t = 250)]
    sample_ms: u64,
    /// Poll in a 500 ms loop until telemetry meets readiness gates or timeout expires
    #[arg(long)]
    wait_cool: bool,
    /// Optional GPU die temperature ceiling (°C) required for readiness
    #[arg(long)]
    max_gpu_temp: Option<f64>,
    /// Maximum wait duration in seconds when --wait-cool is enabled
    #[arg(long, default_value_t = 180)]
    timeout_s: u64,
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
        let mut smc = SmcClient::open();
        let telemetry = if self.wait_cool {
            wait_until_ready(&sampler, &mut smc, self.sample_ms, self.max_gpu_temp, self.timeout_s)?
        } else {
            sample_delta(&sampler, &mut smc, self.sample_ms)?
        };
        let ready_for_bench = is_ready(&telemetry, self.max_gpu_temp);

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
        print_telemetry_details(&telemetry);
        Ok(())
    }
}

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
        let mut smc = SmcClient::open();
        let _ = smc.as_mut().map(SmcClient::sample);
        let t0 = Instant::now();
        let before = sampler.sample()?;
        let status = Command::new(program).args(args).status().map_err(|source| Error::Spawn {
            program: program.clone(),
            source,
        })?;
        let elapsed = t0.elapsed();
        let after = sampler.sample()?;
        let smc_after: SmcSnapshot = smc.as_mut().map(SmcClient::sample).unwrap_or_default();
        let wall_ms = elapsed.as_secs_f64() * 1e3;
        let telemetry = sampler.delta(&before, &after, elapsed)?.with_smc(smc_after);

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
            println!("thermal_state:   {}", telemetry.thermal_state);
            print_telemetry_details(&telemetry);
        }

        if !status.success() {
            return Err(Error::CommandFailed {
                exit_code: status.code().unwrap_or(1),
            });
        }
        Ok(())
    }
}

pub fn sample_delta(
    sampler: &IoReportSampler,
    smc: &mut Option<SmcClient>,
    window_ms: u64,
) -> Result<TelemetryDelta, Error> {
    let t0 = Instant::now();
    let s0 = sampler.sample()?;
    thread::sleep(Duration::from_millis(window_ms.max(10)));
    let s1 = sampler.sample()?;
    let elapsed = t0.elapsed();
    let smc_snap = smc.as_mut().map(SmcClient::sample).unwrap_or_default();
    Ok(sampler.delta(&s0, &s1, elapsed)?.with_smc(smc_snap))
}

pub fn wait_until_ready(
    sampler: &IoReportSampler,
    smc: &mut Option<SmcClient>,
    sample_ms: u64,
    max_gpu_temp: Option<f64>,
    timeout_s: u64,
) -> Result<TelemetryDelta, Error> {
    let deadline = Instant::now() + Duration::from_secs(timeout_s);
    loop {
        let telemetry = sample_delta(sampler, smc, sample_ms)?;
        if is_ready(&telemetry, max_gpu_temp) {
            return Ok(telemetry);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(Error::CooldownTimeout {
                timeout_s,
                reason: unready_reason(&telemetry, max_gpu_temp),
            });
        }
        thread::sleep(Duration::from_millis(500).min(deadline.saturating_duration_since(now)));
    }
}

fn unready_reason(
    telemetry: &TelemetryDelta,
    max_gpu_temp: Option<f64>,
) -> String {
    let mut parts = Vec::new();
    if telemetry.thermal_state != "Nominal" {
        parts.push(format!("thermal={}", telemetry.thermal_state));
    }
    if !is_gpu_idle(telemetry) {
        match telemetry.ioaccel.device_utilization_pct {
            Some(u) if u <= 25 => {},
            Some(u) => parts.push(format!("ioaccel_util={u}%")),
            None => parts.push("ioaccel_util=unavailable".to_owned()),
        }
        if let Some(active) = telemetry.gpu_active_pct
            && active > 25.0
        {
            parts.push(format!("gpu_active={active:.1}%"));
        }
        if let Some(freq) = telemetry.gpu_freq_mhz
            && freq > 500.0
        {
            parts.push(format!("gpu_freq={freq:.0}MHz"));
        }
        if let Some(power_w) = telemetry.gpu_power_w
            && power_w > 1.25
        {
            parts.push(format!("gpu_power={power_w:.2}W"));
        }
        if let Some(bw) = telemetry.dram_total_gbs
            && bw > 18.0
        {
            parts.push(format!("dram_bw={bw:.1}GB/s"));
        }
    }
    if telemetry.cltm_throttled {
        parts.push("cltm_throttled=true".to_owned());
    }
    if let (Some(cap), Some(temp)) = (max_gpu_temp, telemetry.gpu_temp_c)
        && temp > cap
    {
        parts.push(format!("gpu_temp={temp:.1}C > {cap:.1}C"));
    }
    if parts.is_empty() {
        "telemetry gate unsatisfied".to_owned()
    } else {
        parts.join(", ")
    }
}

fn print_telemetry_details(t: &TelemetryDelta) {
    if let Some(active) = t.gpu_active_pct {
        let freq = t.gpu_freq_mhz.map(|m| format!("{m:.0} MHz")).unwrap_or_else(|| "freq n/a".to_owned());
        let afr = t.afr_freq_mhz.map(|m| format!(", afr {m:.0} MHz")).unwrap_or_default();
        println!("gpu_pstate:      {active:.1}% active ({freq}{afr}) over {:.1} ms", t.duration_ms);
    }
    if t.cltm_throttled || t.pwrctrl_state.is_some() || t.pmu_throttle_reason.is_some() || t.ppm_budget_pct.is_some() {
        println!(
            "gpu_ctrl:        pwrctrl={}  cltm={}  pmu_rc={}  ppm_budget={}%",
            t.pwrctrl_state.as_deref().unwrap_or("n/a"),
            t.cltm_throttled,
            t.pmu_throttle_reason.as_deref().unwrap_or("NONE"),
            fmt_num(t.ppm_budget_pct, 1),
        );
    }
    println!(
        "temps (C):       GPU={}  DRAM={}  CPU={}  ANE={}",
        fmt_num(t.gpu_temp_c, 1),
        fmt_num(t.dram_temp_c, 1),
        fmt_num(t.cpu_temp_c, 1),
        fmt_num(t.ane_temp_c, 1),
    );
    if !t.fan_rpm.is_empty() {
        let fans: Vec<String> = t.fan_rpm.iter().map(|rpm| format!("{rpm:.0}")).collect();
        println!("fans (RPM):      {}", fans.join(", "));
    }
    println!(
        "power (W):       Sys={}  SoC={}  GPU={} (E={} mJ)  PCPU={}  MCPU={}  DC={}",
        fmt_num(t.system_power_w, 2),
        fmt_num(t.soc_power_w, 2),
        fmt_num(t.gpu_power_w, 2),
        fmt_num(t.gpu_energy_mj, 2),
        fmt_num(t.pcpu_power_w, 2),
        fmt_num(t.mcpu_power_w, 2),
        fmt_num(t.dc_in_power_w, 2),
    );
    println!(
        "bw (GB/s):       DRAM(rd={} wr={} tot={} peak={})  Fabric={}  mem_lat={} cyc",
        fmt_num(t.dram_read_gbs, 1),
        fmt_num(t.dram_write_gbs, 1),
        fmt_num(t.dram_total_gbs, 1),
        fmt_num(t.dram_peak_bucket_gbs, 0),
        fmt_num(t.fabric_total_gbs, 1),
        fmt_num(t.agx_mem_latency_cycles, 0),
    );
    if let Some(bytes) = t.ioaccel.in_use_system_memory_bytes {
        println!("gpu_mem_in_use:  {:.2} MiB", bytes as f64 / (1024.0 * 1024.0));
    }
}

fn fmt_num(
    val: Option<f64>,
    decimals: usize,
) -> String {
    val.map(|v| format!("{v:.decimals$}")).unwrap_or_else(|| "n/a".to_owned())
}
