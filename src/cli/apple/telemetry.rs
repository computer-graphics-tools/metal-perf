use std::{process::Command, thread, time::Duration};

use clap::{Args, Subcommand};
use serde::Serialize;

use crate::{
    apple::telemetry::{CommandRun, ProcessUsage, Sampler, SleepGuard, TelemetryDelta},
    cli::{
        apple::{
            Error,
            dashboard::Dashboard,
            output::{number, or_unavailable, print_json_line},
        },
        canvas::Canvas,
        output::print_json,
    },
};

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {
    /// Sample GPU, CPU, Neural Engine, memory, power and temperatures once
    Status(StatusArgs),
    /// Sample repeatedly; with --json, one JSON document per line
    Watch(WatchArgs),
    /// CPU, GPU, memory, energy and disk use of one process
    Process(ProcessArgs),
    /// Run a command and report what it and the machine did meanwhile
    Run(RunArgs),
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Sampling window in milliseconds
    #[arg(long, default_value_t = 250)]
    sample_ms: u64,
    /// Sample until the machine is cool and idle enough for a benchmark
    #[arg(long)]
    wait_cool: bool,
    /// GPU die temperature (°C) above which the machine is not ready
    #[arg(long)]
    max_gpu_temp: Option<f64>,
    /// Longest wait in seconds with --wait-cool
    #[arg(long, default_value_t = 180)]
    timeout_s: u64,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Length of each sample in milliseconds
    #[arg(long, default_value_t = 1000)]
    interval_ms: u64,
    /// Samples to take [default: until interrupted]
    #[arg(long)]
    count: Option<usize>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct ProcessArgs {
    /// Process to read; it must belong to you
    #[arg(long)]
    pid: u32,
    /// Report only what the process does in this many milliseconds [default: its totals so far]
    #[arg(long)]
    window_ms: Option<u64>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
    /// Program and arguments
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    command: Vec<String>,
}

#[derive(Serialize)]
struct StatusReport {
    ready_for_bench: bool,
    telemetry: TelemetryDelta,
}

#[derive(Serialize)]
struct RunReport<'a> {
    command: &'a [String],
    #[serde(flatten)]
    run: CommandRun,
}

impl TelemetryCommand {
    /// Returns whether the launched command, if any, succeeded.
    pub fn run(self) -> Result<bool, Error> {
        match self {
            Self::Status(arguments) => arguments.run()?,
            Self::Watch(arguments) => arguments.run()?,
            Self::Process(arguments) => arguments.run()?,
            Self::Run(arguments) => return arguments.run(),
        }
        Ok(true)
    }
}

impl StatusArgs {
    fn run(&self) -> Result<(), Error> {
        let mut sampler = Sampler::open()?;
        let window = Duration::from_millis(self.sample_ms);
        let telemetry = if self.wait_cool {
            sampler.wait_until_ready(window, self.max_gpu_temp, Duration::from_secs(self.timeout_s))?
        } else {
            sampler.sample(window)?
        };
        let ready_for_bench = telemetry.is_ready(self.max_gpu_temp);
        if self.json {
            return Ok(print_json(
                "telemetry status",
                &StatusReport {
                    ready_for_bench,
                    telemetry,
                },
            )?);
        }
        println!("ready_for_bench: {ready_for_bench}");
        print_telemetry(&telemetry);
        Ok(())
    }
}

impl WatchArgs {
    fn run(&self) -> Result<(), Error> {
        let _awake = SleepGuard::acquire("metal-perf telemetry watch")?;
        let mut sampler = Sampler::open()?;
        let mut dashboard = Canvas::fits_output().then(Dashboard::new);
        for _ in 0..self.count.unwrap_or(usize::MAX) {
            let telemetry = sampler.sample(Duration::from_millis(self.interval_ms))?;
            if self.json {
                print_json_line("telemetry watch", &telemetry)?;
                continue;
            }
            if let Some(dashboard) = &mut dashboard {
                dashboard.show(&telemetry);
                continue;
            }
            let clusters: Vec<String> = telemetry
                .cpu
                .iter()
                .map(|cluster| format!("{} {}%", cluster.name, number(cluster.active_pct, 0)))
                .collect();
            println!(
                "gpu {}% {} MHz {} W {} C | {} | ane {}% | dram {} GB/s | sys {} W",
                number(telemetry.gpu_active_pct, 0),
                number(telemetry.gpu_freq_mhz, 0),
                number(telemetry.gpu_power_w, 1),
                number(telemetry.smc.gpu_or_die_temp_c(), 0),
                clusters.join(" "),
                number(telemetry.neural_engine.as_ref().and_then(|engine| engine.powered_pct), 0),
                number(telemetry.dram_total_gbs, 1),
                number(telemetry.smc.system_power_w, 1),
            );
        }
        Ok(())
    }
}

impl ProcessArgs {
    fn run(&self) -> Result<(), Error> {
        let mut usage = ProcessUsage::read(self.pid)?;
        if let Some(window) = self.window_ms {
            thread::sleep(Duration::from_millis(window));
            usage = ProcessUsage::read(self.pid)?.since(&usage);
        }
        if self.json {
            return Ok(print_json("telemetry process", &usage)?);
        }
        print_process(&usage);
        Ok(())
    }
}

impl RunArgs {
    fn run(&self) -> Result<bool, Error> {
        let (program, arguments) = self.command.split_first().map_or(("", &[][..]), |(first, rest)| (first, rest));
        let run = Sampler::open()?.run(Command::new(program).args(arguments))?;
        let succeeded = run.exit_code == Some(0);
        if self.json {
            print_json(
                "telemetry run",
                &RunReport {
                    command: &self.command,
                    run,
                },
            )?;
            return Ok(succeeded);
        }
        println!("exit_code: {}  wall_ms: {:.2}", or_unavailable(run.exit_code), run.telemetry.duration_ms);
        print_telemetry(&run.telemetry);
        if let Some(process) = &run.process {
            print_process(process);
        }
        Ok(succeeded)
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

fn print_process(usage: &ProcessUsage) {
    println!(
        "process:         cpu {:.1} ms ({:.1} on performance cores), gpu {} ms, energy {:.1} mJ",
        usage.cpu_ms,
        usage.performance_cpu_ms,
        number(usage.gpu_ms, 1),
        usage.cpu_energy_mj
    );
    println!(
        "process_mem:     peak {:.1} MiB, neural peak {:.1} MiB, disk read {:.1} MiB, written {:.1} MiB",
        mib(usage.peak_footprint_bytes),
        mib(usage.peak_neural_footprint_bytes),
        mib(usage.disk_read_bytes),
        mib(usage.disk_written_bytes)
    );
}

fn print_telemetry(telemetry: &TelemetryDelta) {
    let smc = &telemetry.smc;
    println!("thermal_state:   {:?}", telemetry.thermal_state);
    println!(
        "gpu:             {}% active, {} MHz, fabric {} MHz, ioaccel {}% over {:.1} ms",
        number(telemetry.gpu_active_pct, 1),
        number(telemetry.gpu_freq_mhz, 0),
        number(telemetry.afr_freq_mhz, 0),
        or_unavailable(telemetry.ioaccel.device_utilization_pct),
        telemetry.duration_ms
    );
    println!(
        "gpu_ctrl:        pwrctrl={}  cltm={}  pmu_rc={}  ppm_budget={}%",
        or_unavailable(telemetry.pwrctrl_state.as_ref()),
        or_unavailable(telemetry.cltm_throttled),
        telemetry.pmu_throttle_reason.as_deref().unwrap_or("NONE"),
        number(telemetry.ppm_budget_pct, 1),
    );
    for cluster in &telemetry.cpu {
        let cores: Vec<String> = cluster.cores.iter().map(|core| number(core.active_pct, 0)).collect();
        println!(
            "cpu {:12} {}% active, {} MHz, {} W, cores [{}]%",
            cluster.name,
            number(cluster.active_pct, 1),
            number(cluster.mhz, 0),
            number(cluster.power_w, 1),
            cores.join(" ")
        );
    }
    if let Some(engine) = &telemetry.neural_engine {
        println!(
            "neural_engine:   powered {}%, DRAM read {:.1} GB/s, write {:.1} GB/s",
            number(engine.powered_pct, 1),
            engine.dram_read_gbs,
            engine.dram_write_gbs
        );
    }
    println!(
        "temps (C):       GPU={}  DRAM={}  CPU={}  ANE={}  die={}",
        number(smc.gpu_temp_c, 1),
        number(smc.dram_temp_c, 1),
        number(smc.cpu_temp_c, 1),
        number(smc.ane_temp_c, 1),
        number(smc.die_temp_c, 1),
    );
    if !smc.fan_rpm.is_empty() {
        let fans: Vec<String> = smc.fan_rpm.iter().map(|rpm| format!("{rpm:.0}")).collect();
        println!("fans (RPM):      {}", fans.join(", "));
    }
    println!(
        "power (W):       Sys={}  SoC={}  GPU={} (E={} mJ)  PCPU={}  MCPU={}  DC={}",
        number(smc.system_power_w, 2),
        number(smc.soc_power_w, 2),
        number(telemetry.gpu_power_w, 2),
        number(telemetry.gpu_energy_mj, 2),
        number(smc.pcpu_power_w, 2),
        number(smc.mcpu_power_w, 2),
        number(smc.dc_in_power_w, 2),
    );
    println!(
        "bw (GB/s):       DRAM(rd={} wr={} tot={} peak={})  Fabric={}  mem_lat={} cyc",
        number(telemetry.dram_read_gbs, 1),
        number(telemetry.dram_write_gbs, 1),
        number(telemetry.dram_total_gbs, 1),
        number(telemetry.dram_peak_bucket_gbs, 0),
        number(telemetry.fabric_total_gbs, 1),
        number(telemetry.agx_mem_latency_cycles, 0),
    );
    if let Some(memory) = &telemetry.memory {
        println!(
            "memory (MiB):    free {:.0}, wired {:.0}, compressed {:.0}, swapped in {:.1}, out {:.1}, pressure {}",
            mib(memory.free_bytes),
            mib(memory.wired_bytes),
            mib(memory.compressed_bytes),
            mib(memory.swapped_in_bytes),
            mib(memory.swapped_out_bytes),
            or_unavailable(memory.pressure_level)
        );
    }
    if let Some(bytes) = telemetry.ioaccel.in_use_system_memory_bytes {
        println!("gpu_mem_in_use:  {:.2} MiB", mib(bytes));
    }
}
