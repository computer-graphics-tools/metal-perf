#[cfg(not(target_os = "android"))]
use std::path::PathBuf;
use std::{
    process::{Command, ExitCode},
    time::Duration,
};

#[cfg(not(target_os = "android"))]
use clap::ArgAction;
use clap::{Args, Subcommand};
use serde::Serialize;

use crate::{
    cli::{Error, output::print_json},
    counters::{CounterReading, KnownCounter, known, run},
};
#[cfg(not(target_os = "android"))]
use crate::{
    counters::{KernelRun, PushValue, profile},
    shader::{ConstantSpec, ShaderRequest},
};

#[derive(Debug, Subcommand)]
pub enum CountersCommand {
    /// Show the counters of this machine's GPU
    List(ListArgs),
    /// Run a command and count what the GPU does meanwhile, for this and every other program
    Run(RunArgs),
    /// Run one SPIR-V kernel and count exactly what it does (NVIDIA)
    #[cfg(not(target_os = "android"))]
    Kernel(KernelArgs),
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Only counters whose name or group contains one of these texts, in any case
    filters: Vec<String>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Counter to read; may be repeated. The command runs again for counters that do not fit into one pass. NVIDIA's names need an ending: `.sum` or `.avg`, or for percentages
    /// `.avg.pct_of_peak_sustained_elapsed`
    #[arg(long = "counter", required = true)]
    counters: Vec<String>,
    /// Time between two samples in microseconds
    #[arg(long, default_value_t = 1000)]
    interval_us: u64,
    /// Folder with CUPTI [default: the CUDA toolkit's]
    #[cfg(not(target_os = "android"))]
    #[arg(long)]
    cupti: Option<PathBuf>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
    /// Program and arguments
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
    command: Vec<String>,
}

#[cfg(not(target_os = "android"))]
#[derive(Debug, Args)]
pub struct KernelArgs {
    /// SPIR-V module (.spv)
    input: PathBuf,
    /// Compute kernel name (auto-selected if the module has one kernel)
    #[arg(long)]
    function: Option<String>,
    /// Specialization constant: <id_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>
    #[arg(long = "const")]
    constants: Vec<ConstantSpec>,
    /// Groups to run in each direction
    #[arg(long, num_args = 3, value_names = ["X", "Y", "Z"], default_values_t = [1, 1, 1], action = ArgAction::Set)]
    groups: Vec<u32>,
    /// Push constant, in the kernel's order: `buffer` for the address of a new buffer, or <type>:<value>
    #[arg(long)]
    push: Vec<PushValue>,
    /// Size of every buffer that the kernel binds or gets an address of. They are filled with zeros
    #[arg(long, default_value_t = 64)]
    buffer_mib: u64,
    /// Counter to read, with an ending such as `.sum`; may be repeated [default: all]
    #[arg(long = "counter")]
    counters: Vec<String>,
    /// Folder with CUPTI [default: the CUDA toolkit's]
    #[arg(long)]
    cupti: Option<PathBuf>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct ListReport<'a> {
    gpu: String,
    counters: Vec<&'a KnownCounter>,
}

#[derive(Serialize)]
struct RunReport {
    exit_code: Option<i32>,
    runs: usize,
    sampled_ms: f64,
    counters: Vec<CounterReading>,
}

impl CountersCommand {
    pub fn run(self) -> Result<ExitCode, Error> {
        match self {
            Self::List(arguments) => arguments.run(),
            Self::Run(arguments) => arguments.run(),
            #[cfg(not(target_os = "android"))]
            Self::Kernel(arguments) => arguments.run(),
        }
    }
}

impl ListArgs {
    fn run(self) -> Result<ExitCode, Error> {
        let (gpu, all) = known()?;
        let filters: Vec<_> = self.filters.iter().map(|filter| filter.to_lowercase()).collect();
        let counters: Vec<_> = all
            .iter()
            .filter(|counter| {
                let text = format!("{} {}", counter.group, counter.name).to_lowercase();
                filters.is_empty() || filters.iter().any(|filter| text.contains(filter))
            })
            .collect();
        if self.json {
            print_json(
                "counters list",
                &ListReport {
                    gpu,
                    counters,
                },
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        println!("{gpu}: {} of {} counters", counters.len(), all.len());
        for counter in counters {
            println!("{:<9} {:<11} {}  {}", format!("{:?}", counter.source), counter.group, counter.name, counter.unit);
        }
        Ok(ExitCode::SUCCESS)
    }
}

impl RunArgs {
    fn run(self) -> Result<ExitCode, Error> {
        let mut command = Command::new(&self.command[0]);
        command.args(&self.command[1..]);
        let interval = Duration::from_micros(self.interval_us);
        #[cfg(not(target_os = "android"))]
        let result = run(&self.counters, interval, &mut command, self.cupti.as_deref())?;
        #[cfg(target_os = "android")]
        let result = run(&self.counters, interval, &mut command)?;
        let report = RunReport {
            exit_code: result.status.code(),
            runs: result.runs,
            sampled_ms: result.sampled.as_secs_f64() * 1000.0,
            counters: result.counters,
        };
        if self.json {
            print_json("counters run", &report)?;
        } else {
            println!("sampled {:.0} ms in {} runs", report.sampled_ms, report.runs);
            println!("{:>16} {:>16} {:>18} {:>8}  counter", "mean", "max", "sum", "samples");
            for counter in &report.counters {
                match counter.mean() {
                    Some(mean) => println!(
                        "{mean:>16.3} {:>16.3} {:>18.0} {:>8}  {} {}",
                        counter.max, counter.sum, counter.samples, counter.name, counter.unit
                    ),
                    None => println!("{:>16} {:>16} {:>18} {:>8}  {}", "-", "-", "-", 0, counter.name),
                }
            }
        }
        Ok(if result.status.success() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}

#[cfg(not(target_os = "android"))]
impl KernelArgs {
    fn run(self) -> Result<ExitCode, Error> {
        let run = KernelRun {
            shader: ShaderRequest {
                input: self.input,
                function: self.function,
                constants: self.constants,
            },
            groups: self.groups.try_into().expect("the arguments take three numbers"),
            push: self.push,
            buffer_bytes: self.buffer_mib << 20,
        };
        let report = profile(&run, &self.counters, self.cupti.as_deref())?;
        if self.json {
            print_json("counters kernel", &report)?;
            return Ok(ExitCode::SUCCESS);
        }
        println!("{}: {} counters in {} passes", report.gpu, report.counters.len(), report.passes);
        let shows_zeros = !self.counters.is_empty();
        for counter in report.counters.iter().filter(|counter| shows_zeros || counter.value != 0.0) {
            println!("{:>20.3}  {} {}", counter.value, counter.name, counter.unit);
        }
        if !shows_zeros {
            println!("Counters that stayed at zero are left out.");
        }
        if !report.uncounted.is_empty() {
            println!("{} counters need a CUDA kernel: {} ...", report.uncounted.len(), report.uncounted[0]);
        }
        Ok(ExitCode::SUCCESS)
    }
}
