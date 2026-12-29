use std::{path::PathBuf, time::Duration};

use clap::{Args, Subcommand, ValueEnum};

use crate::{
    apple::{
        Verdict,
        ab::{self, Cooldown, Metric, Mode, ReadyGate, ReportOptions, ReportSummary, Runner, Soak, Variant},
    },
    cli::{
        apple::{
            Error, ab_chart,
            output::{number, progress},
        },
        canvas::Canvas,
        output::print_json,
    },
};

#[derive(Debug, Subcommand)]
pub enum AbCommand {
    /// Run every variant once per round in alternating order with thermal gating, then report
    Run(RunArgs),
    /// Heat the machine to a plateau, then run back-to-back interleaved pairs
    Soak(SoakArgs),
    /// Summarize the logs of an earlier run, for example with another metric or LOC delta
    Report(ReportArgs),
}

#[derive(Debug, Args)]
struct VariantArgs {
    /// A variant as name=command, run with `sh -c`; repeat for each variant, the first is the baseline
    #[arg(long = "variant", required = true)]
    variants: Vec<Variant>,
    /// Rounds; the variant order reverses every round
    #[arg(long, default_value_t = 5)]
    rounds: usize,
    /// Seconds after which a run is killed and the comparison fails
    #[arg(long, default_value_t = 1800)]
    run_timeout: u64,
    /// New or empty directory for <variant>_<round>.log files, telemetry.json, and summary.json
    #[arg(long)]
    out: PathBuf,
    #[command(flatten)]
    report: OptionArgs,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[command(flatten)]
    variants: VariantArgs,
    /// Seconds of idle time before every run, so clocks and temperature recover
    #[arg(long, default_value_t = 15)]
    cooldown: u64,
    /// GPU die temperature (°C) that must be reached before each run
    #[arg(long)]
    max_gpu_temp: Option<f64>,
    /// Longest wait in seconds for a cool and idle machine after the cooldown
    #[arg(long, default_value_t = 120)]
    cooldown_timeout: u64,
    /// Skip the readiness checks and telemetry; the verdict then ignores throttling
    #[arg(long)]
    no_telemetry_gate: bool,
}

#[derive(Debug, Args)]
pub struct SoakArgs {
    #[command(flatten)]
    variants: VariantArgs,
    /// Shortest time in seconds before checking for a temperature plateau
    #[arg(long, default_value_t = 90)]
    soak_seconds: u64,
    /// Longest time in seconds before the measured rounds start
    #[arg(long, default_value_t = 240)]
    max_soak_seconds: u64,
    /// Temperature change between runs (°C) that counts as a plateau
    #[arg(long, default_value_t = 1.0)]
    plateau_delta_c: f64,
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Directory of <variant>_<round>.log files written by `metal-perf ab run`
    directory: PathBuf,
    /// Variant the others are compared against
    #[arg(long)]
    baseline: String,
    /// How the logs were recorded; `soak` ignores throttling
    #[arg(long, value_enum, default_value_t = ReportMode::Cool)]
    mode: ReportMode,
    #[command(flatten)]
    options: OptionArgs,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ReportMode {
    Cool,
    Soak,
}

#[derive(Debug, Args)]
struct OptionArgs {
    /// Regex with one capture group that extracts a number from a log line
    #[arg(long)]
    metric: String,
    /// Leading rounds dropped as warm-up (page-in, shader compilation, clocks ramping)
    #[arg(long, default_value_t = 1)]
    discard: usize,
    /// Larger values are better, as for throughput [default: smaller is better, as for time]
    #[arg(long)]
    higher_is_better: bool,
    /// Net owned lines of code that the candidate adds
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    delta_loc: isize,
    /// Gain (%) that every 100 added lines must pay for
    #[arg(long, default_value_t = 0.15)]
    lambda_pct: f64,
    /// Smallest gain (%) worth keeping when no lines are removed
    #[arg(long, default_value_t = 1.0)]
    min_gain_pct: f64,
    /// Decide even if the GPU throttled or the chip does not report throttling
    #[arg(long)]
    allow_throttling: bool,
    /// Emit structured JSON (summary.json is always written to the output directory)
    #[arg(long)]
    json: bool,
}

impl AbCommand {
    /// The verdict, if there are exactly two variants.
    pub fn run(self) -> Result<Option<Verdict>, Error> {
        match self {
            Self::Run(arguments) => {
                let cooldown = Cooldown {
                    idle: Duration::from_secs(arguments.cooldown),
                    gate: (!arguments.no_telemetry_gate).then_some(ReadyGate {
                        max_gpu_temp: arguments.max_gpu_temp,
                        timeout: Duration::from_secs(arguments.cooldown_timeout),
                    }),
                };
                arguments.variants.measure("ab run", |runner| runner.run_cool(&cooldown))
            },
            Self::Soak(arguments) => {
                let soak = Soak {
                    shortest: Duration::from_secs(arguments.soak_seconds),
                    longest: Duration::from_secs(arguments.max_soak_seconds),
                    plateau_delta_c: arguments.plateau_delta_c,
                };
                arguments.variants.measure("ab soak", |runner| runner.run_hot(&soak))
            },
            Self::Report(arguments) => {
                let mut options = arguments.options.parse()?;
                let mode = match arguments.mode {
                    ReportMode::Cool => Mode::Cool,
                    ReportMode::Soak => Mode::Soak,
                };
                options.allow_throttling |= mode == Mode::Soak;
                let summary = ab::report(&arguments.directory, &arguments.baseline, mode, &options)?;
                show("ab report", &summary, arguments.options.json)
            },
        }
    }
}

impl VariantArgs {
    fn measure(
        &self,
        command: &str,
        run: impl Fn(&Runner) -> Result<ReportSummary, ab::Error>,
    ) -> Result<Option<Verdict>, Error> {
        let options = self.report.parse()?;
        let summary = run(&Runner {
            variants: &self.variants,
            rounds: self.rounds,
            run_timeout: Duration::from_secs(self.run_timeout),
            out: &self.out,
            options: &options,
            progress: &progress,
        })?;
        show(command, &summary, self.report.json)
    }
}

impl OptionArgs {
    fn parse(&self) -> Result<ReportOptions, ab::Error> {
        Ok(ReportOptions {
            metric: Metric::new(&self.metric)?,
            discard: self.discard,
            higher_is_better: self.higher_is_better,
            delta_loc: self.delta_loc,
            lambda_pct: self.lambda_pct,
            min_gain_pct: self.min_gain_pct,
            allow_throttling: self.allow_throttling,
        })
    }
}

fn show(
    command: &str,
    summary: &ReportSummary,
    json: bool,
) -> Result<Option<Verdict>, Error> {
    if json {
        print_json(command, summary)?;
    } else if Canvas::fits_output() {
        ab_chart::draw(summary).print();
    } else {
        print_summary(summary);
    }
    Ok(summary.verdict)
}

fn print_summary(summary: &ReportSummary) {
    for variant in &summary.variants {
        println!(
            "{:20} median {:.4}  best {:.4}  best tail {:.4}  spread {:.2}%  runs {}  samples/run >= {}",
            variant.name,
            variant.overall_median,
            variant.best_median,
            variant.best_tail,
            variant.within_spread_pct,
            variant.runs,
            variant.min_samples_per_run
        );
        if let Some(telemetry) = &variant.telemetry {
            println!(
                "{:20} energy {} mJ, power {} W, clock {} MHz, temperature after {} C, throttled runs {}",
                "",
                number(telemetry.median_energy_mj, 1),
                number(telemetry.median_power_w, 1),
                number(telemetry.median_freq_mhz, 0),
                number(telemetry.median_temp_after_c, 1),
                telemetry.cltm_runs
            );
        }
    }
    let direction = if summary.higher_is_better {
        "larger"
    } else {
        "smaller"
    };
    println!("ratios are variant / {}; {direction} values are better", summary.baseline);
    for comparison in &summary.comparisons {
        let pairs: Vec<String> = comparison.pair_ratios.iter().map(|ratio| format!("{ratio:.4}")).collect();
        println!(
            "{:20} paired {:.4}  tail {:.4}  best run {:.4}  pairs [{}]",
            comparison.variant,
            comparison.ratio_geomean,
            comparison.tail_ratio_geomean,
            comparison.best_run_ratio,
            pairs.join(", ")
        );
        let interval = comparison
            .gain_interval_pct
            .map_or_else(|| "n/a".to_owned(), |(low, high)| format!("{low:+.2}% to {high:+.2}%"));
        println!(
            "{:20} verdict {}: gain {:+.2}% (95% interval {interval}), penalty {:.2}% for {:+} lines, net {:+.2}%",
            "",
            comparison.verdict.label(),
            comparison.gain_pct,
            comparison.loc_penalty_pct,
            summary.delta_loc,
            comparison.net_gain_pct
        );
        if let Some(gain) = comparison.energy_gain_pct {
            println!("{:20} energy gain {gain:+.2}%", "");
        }
    }
}
