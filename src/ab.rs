use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    str::FromStr,
    thread,
    time::{Duration, Instant},
};

use clap::{Args, Subcommand};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{
    statistics::{geometric_mean, median, quantile},
    telemetry::{IoReportSampler, SleepGuard, SmcClient, wait_until_ready},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a variant must look like name=command with a name of letters, digits, '.', '_' or '-': {0}")]
    VariantSyntax(String),
    #[error("variant names must be unique: {0}")]
    DuplicateVariant(String),
    #[error("at least one --variant is required")]
    MissingVariants,
    #[error("{rounds} rounds leave nothing after discarding {discard} warm-up rounds")]
    TooFewRounds {
        rounds: usize,
        discard: usize,
    },
    #[error("the metric regex needs exactly one capture group, it has {0}")]
    MetricGroups(usize),
    #[error("invalid A/B option: {0}")]
    InvalidOption(&'static str),
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not start variant {variant}")]
    Spawn {
        variant: String,
        #[source]
        source: io::Error,
    },
    #[error("variant {variant} failed in round {round} with {status}; see {log}")]
    RunFailed {
        variant: String,
        round: usize,
        status: String,
        log: PathBuf,
    },
    #[error("the metric matched no numbers in {0}")]
    NoSamples(PathBuf),
    #[error("{0} holds no <variant>_<round>.log files after the warm-up rounds")]
    NoRuns(PathBuf),
    #[error("the baseline {0} has no runs")]
    UnknownBaseline(String),
    #[error("variant {variant} has no matching paired rounds against baseline {baseline}")]
    NoPairedRounds {
        variant: String,
        baseline: String,
    },
    #[error("metric values must be finite and positive for ratios/throughput (got {value} for {variant})")]
    NonPositiveMetric {
        variant: String,
        value: f64,
    },
    #[error(transparent)]
    Telemetry(#[from] crate::telemetry::Error),
    #[error("JSON serialization error")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Subcommand)]
pub enum AbCommand {
    /// Run every variant once per round in alternating order with thermal gating, then report
    Run(RunArgs),
    /// Pre-soak to thermal equilibrium, then run back-to-back interleaved ABBA pairs on the hot plateau
    Soak(SoakArgs),
    /// Summarize the logs of an earlier run, for example with another metric or LOC delta
    Report(ReportArgs),
}

impl AbCommand {
    pub fn run(&self) -> Result<(), Error> {
        match self {
            Self::Run(arguments) => arguments.run(),
            Self::Soak(arguments) => arguments.run(),
            Self::Report(arguments) => arguments.run(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub name: String,
    pub command: String,
}

impl FromStr for Variant {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let syntax = || Error::VariantSyntax(text.to_owned());
        let (name, command) = text.split_once('=').ok_or_else(syntax)?;
        let valid_name = !name.is_empty()
            && name.chars().all(|character| character.is_ascii_alphanumeric() || "._-".contains(character));
        if !valid_name || command.trim().is_empty() {
            return Err(syntax());
        }
        Ok(Self {
            name: name.to_owned(),
            command: command.to_owned(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTelemetry {
    pub variant: String,
    pub round: usize,
    pub wall_ms: f64,
    pub gpu_temp_before_c: Option<f64>,
    pub gpu_temp_after_c: Option<f64>,
    pub gpu_freq_mhz: Option<f64>,
    pub gpu_power_w: Option<f64>,
    pub gpu_energy_mj: Option<f64>,
    pub dram_total_gbs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ppm_budget_pct: Option<f64>,
    pub cltm_throttled: bool,
    pub pmu_throttle_reason: Option<String>,
    pub thermal_state: String,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// A variant as name=command, run with `sh -c`; repeat for each variant, the first is the baseline
    #[arg(long = "variant", required = true)]
    variants: Vec<Variant>,
    /// Rounds; the variant order reverses every round
    #[arg(long, default_value_t = 4)]
    rounds: usize,
    /// Seconds of idle time before every run, so clocks and temperature recover
    #[arg(long, default_value_t = 15)]
    cooldown: u64,
    /// Optional GPU die temperature ceiling (°C) checked before launching each run
    #[arg(long)]
    max_gpu_temp: Option<f64>,
    /// Maximum wait duration in seconds for telemetry readiness after cooldown
    #[arg(long, default_value_t = 120)]
    cooldown_timeout: u64,
    /// Skip IOReport/SMC pre-run readiness gating and per-run telemetry capture
    #[arg(long)]
    no_telemetry_gate: bool,
    /// Directory for <variant>_<round>.log files, telemetry.json, and summary.json
    #[arg(long)]
    out: PathBuf,
    #[command(flatten)]
    report: ReportOptions,
}

impl RunArgs {
    pub fn run(&self) -> Result<(), Error> {
        let baseline = validate_run_setup(&self.variants, self.rounds, &self.report, &self.out)?;
        let _sleep_guard = SleepGuard::acquire("metal-perf ab run")?;

        let mut telemetry_ctx = if self.no_telemetry_gate {
            None
        } else {
            Some((IoReportSampler::open()?, SmcClient::open()))
        };
        let mut telemetry_runs = Vec::new();

        for round in 1..=self.rounds {
            let order = round_order(&self.variants, round);
            for variant in order {
                eprintln!("round {round}/{}: {} after {} s cooldown", self.rounds, variant.name, self.cooldown);
                thread::sleep(Duration::from_secs(self.cooldown));

                let log = self.out.join(format!("{}_{round}.log", variant.name));
                let temp_before = if let Some((sampler, smc)) = telemetry_ctx.as_mut() {
                    let ready = wait_until_ready(sampler, smc, 250, self.max_gpu_temp, self.cooldown_timeout)?;
                    Some(ready.gpu_temp_c)
                } else {
                    None
                };

                if let Some(entry) =
                    execute_variant_run(variant, round, &log, telemetry_ctx.as_mut(), temp_before.flatten())?
                {
                    telemetry_runs.push(entry);
                    write_json(&self.out.join("telemetry.json"), &telemetry_runs)?;
                }
            }
        }

        let explicit_telemetry = (!self.no_telemetry_gate).then_some(telemetry_runs.as_slice());
        self.report.report_with_telemetry(&self.out, &baseline.name, explicit_telemetry, "cool", self.report.allow_cltm)
    }
}

#[derive(Debug, Args)]
pub struct SoakArgs {
    /// A variant as name=command, run with `sh -c`; repeat for each variant, the first is the baseline
    #[arg(long = "variant", required = true)]
    variants: Vec<Variant>,
    /// Measured back-to-back rounds after the thermal plateau is reached (order reverses every round)
    #[arg(long, default_value_t = 6)]
    rounds: usize,
    /// Minimum pre-soak duration in seconds before checking for GPU temperature plateau
    #[arg(long, default_value_t = 90)]
    soak_seconds: u64,
    /// Maximum pre-soak duration in seconds before starting measured hot rounds
    #[arg(long, default_value_t = 240)]
    max_soak_seconds: u64,
    /// Consecutive pre-soak GPU temperature delta (°C) that defines thermal plateau
    #[arg(long, default_value_t = 1.0)]
    plateau_delta_c: f64,
    /// Directory for <variant>_<round>.log files, telemetry.json, and summary.json
    #[arg(long)]
    out: PathBuf,
    #[command(flatten)]
    report: ReportOptions,
}

impl SoakArgs {
    pub fn run(&self) -> Result<(), Error> {
        if !self.plateau_delta_c.is_finite() || self.plateau_delta_c <= 0.0 {
            return Err(Error::InvalidOption("plateau-delta-c must be finite and positive"));
        }
        if self.max_soak_seconds < self.soak_seconds {
            return Err(Error::InvalidOption("max-soak-seconds must be >= soak-seconds"));
        }
        let baseline = validate_run_setup(&self.variants, self.rounds, &self.report, &self.out)?;
        let _sleep_guard = SleepGuard::acquire("metal-perf ab soak")?;

        let mut telemetry_ctx = (IoReportSampler::open()?, SmcClient::open());
        let soak_start = Instant::now();
        let mut soak_step = 0usize;
        let mut prev_temp_c: Option<f64> = None;

        if self.soak_seconds > 0 {
            loop {
                let variant = &self.variants[soak_step % self.variants.len()];
                soak_step += 1;
                let log = self.out.join(format!("soak_{soak_step}_{}.log", variant.name));
                let temp_before = telemetry_ctx.1.as_mut().and_then(|s| s.sample().gpu_temp_c);
                let entry = execute_variant_run(variant, 0, &log, Some(&mut telemetry_ctx), temp_before)?;
                let elapsed_s = soak_start.elapsed().as_secs();
                let temp_after = entry.as_ref().and_then(|t| t.gpu_temp_after_c);
                let freq = entry.as_ref().and_then(|t| t.gpu_freq_mhz).unwrap_or(f64::NAN);
                let cltm = entry.as_ref().is_some_and(|t| t.cltm_throttled);
                eprintln!(
                    "soak #{soak_step} ({elapsed_s}s): {} temp={}C freq={freq:.0}MHz cltm={cltm}",
                    variant.name,
                    temp_after.map_or_else(|| "n/a".to_owned(), |t| format!("{t:.1}")),
                );
                if soak_plateau_reached(
                    elapsed_s,
                    self.soak_seconds,
                    self.max_soak_seconds,
                    prev_temp_c,
                    temp_after,
                    self.plateau_delta_c,
                ) {
                    break;
                }
                prev_temp_c = temp_after;
            }
        }

        let mut telemetry_runs = Vec::new();
        for round in 1..=self.rounds {
            let order = round_order(&self.variants, round);
            for variant in order {
                let temp_before = telemetry_ctx.1.as_mut().and_then(|s| s.sample().gpu_temp_c);
                eprintln!(
                    "soak round {round}/{}: {} (hot, 0s cooldown, start={}C)",
                    self.rounds,
                    variant.name,
                    temp_before.map_or_else(|| "n/a".to_owned(), |t| format!("{t:.1}")),
                );
                let log = self.out.join(format!("{}_{round}.log", variant.name));
                if let Some(entry) = execute_variant_run(variant, round, &log, Some(&mut telemetry_ctx), temp_before)? {
                    telemetry_runs.push(entry);
                    write_json(&self.out.join("telemetry.json"), &telemetry_runs)?;
                }
            }
        }

        self.report.report_with_telemetry(&self.out, &baseline.name, Some(&telemetry_runs), "soak", true)
    }
}

fn validate_run_setup<'a>(
    variants: &'a [Variant],
    rounds: usize,
    report: &ReportOptions,
    out: &Path,
) -> Result<&'a Variant, Error> {
    report.validate()?;
    let baseline = variants.first().ok_or(Error::MissingVariants)?;
    let mut names = HashSet::new();
    if let Some(duplicate) = variants.iter().find(|variant| !names.insert(variant.name.as_str())) {
        return Err(Error::DuplicateVariant(duplicate.name.clone()));
    }
    if rounds <= report.discard() {
        return Err(Error::TooFewRounds {
            rounds,
            discard: report.discard(),
        });
    }
    fs::create_dir_all(out).map_err(|source| Error::Write {
        path: out.to_owned(),
        source,
    })?;
    Ok(baseline)
}

fn round_order(
    variants: &[Variant],
    round: usize,
) -> Vec<&Variant> {
    let mut order: Vec<&Variant> = variants.iter().collect();
    if round.is_multiple_of(2) {
        order.reverse();
    }
    order
}

fn soak_plateau_reached(
    elapsed_s: u64,
    min_soak_s: u64,
    max_soak_s: u64,
    prev_temp_c: Option<f64>,
    curr_temp_c: Option<f64>,
    plateau_delta_c: f64,
) -> bool {
    if elapsed_s >= max_soak_s {
        return true;
    }
    if elapsed_s < min_soak_s {
        return false;
    }
    match (prev_temp_c, curr_temp_c) {
        (Some(prev), Some(curr)) => (curr - prev).abs() <= plateau_delta_c,
        _ => true,
    }
}

fn execute_variant_run(
    variant: &Variant,
    round: usize,
    log: &Path,
    telemetry_ctx: Option<&mut (IoReportSampler, Option<SmcClient>)>,
    gpu_temp_before_c: Option<f64>,
) -> Result<Option<RunTelemetry>, Error> {
    let write = |source| Error::Write {
        path: log.to_owned(),
        source,
    };
    let stdout = fs::File::create(log).map_err(write)?;
    let stderr = stdout.try_clone().map_err(write)?;

    let pre = match telemetry_ctx.as_ref() {
        Some((sampler, _)) => Some((Instant::now(), sampler.sample()?)),
        None => None,
    };

    let status = spawn_variant(variant, round, stdout, stderr)?;
    if !status.success() {
        return Err(Error::RunFailed {
            variant: variant.name.clone(),
            round,
            status: status.to_string(),
            log: log.to_owned(),
        });
    }

    let Some((sampler, smc)) = telemetry_ctx else {
        return Ok(None);
    };
    let Some((t0, before)) = pre else {
        return Ok(None);
    };
    let elapsed = t0.elapsed();
    let after = sampler.sample()?;
    let smc_after = smc.as_mut().map(SmcClient::sample).unwrap_or_default();
    let delta = sampler.delta(&before, &after, elapsed)?.with_smc(smc_after);
    Ok(Some(RunTelemetry {
        variant: variant.name.clone(),
        round,
        wall_ms: elapsed.as_secs_f64() * 1e3,
        gpu_temp_before_c,
        gpu_temp_after_c: delta.gpu_temp_c,
        gpu_freq_mhz: delta.gpu_freq_mhz,
        gpu_power_w: delta.gpu_power_w,
        gpu_energy_mj: delta.gpu_energy_mj,
        dram_total_gbs: delta.dram_total_gbs,
        ppm_budget_pct: delta.ppm_budget_pct,
        cltm_throttled: delta.cltm_throttled,
        pmu_throttle_reason: delta.pmu_throttle_reason,
        thermal_state: delta.thermal_state,
    }))
}

fn spawn_variant(
    variant: &Variant,
    round: usize,
    stdout: fs::File,
    stderr: fs::File,
) -> Result<std::process::ExitStatus, Error> {
    Command::new("sh")
        .arg("-c")
        .arg(&variant.command)
        .env("METAL_PERF_VARIANT", &variant.name)
        .env("METAL_PERF_ROUND", round.to_string())
        .stdout(stdout)
        .stderr(stderr)
        .status()
        .map_err(|source| Error::Spawn {
            variant: variant.name.clone(),
            source,
        })
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Directory of <variant>_<round>.log files written by `metal-perf ab run`
    directory: PathBuf,
    /// Variant the others are compared against
    #[arg(long)]
    baseline: String,
    #[command(flatten)]
    options: ReportOptions,
}

impl ReportArgs {
    pub fn run(&self) -> Result<(), Error> {
        self.options.report(&self.directory, &self.baseline)
    }
}

pub struct RunSummary {
    pub median: f64,
    pub tail: f64,
    pub samples: usize,
}

impl RunSummary {
    pub fn new(
        mut samples: Vec<f64>,
        tail_fraction: f64,
    ) -> Self {
        samples.sort_by(f64::total_cmp);
        Self {
            median: median(&samples),
            tail: quantile(&samples, tail_fraction),
            samples: samples.len(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct VariantTelemetrySummary {
    pub median_energy_mj: Option<f64>,
    pub median_power_w: Option<f64>,
    pub median_freq_mhz: Option<f64>,
    pub median_temp_after_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub median_ppm_budget_pct: Option<f64>,
    pub cltm_runs: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct VariantSummary {
    pub name: String,
    pub runs: usize,
    pub medians: Vec<f64>,
    pub overall_median: f64,
    pub best_median: f64,
    pub within_spread_pct: f64,
    pub tails: Vec<f64>,
    pub best_tail: f64,
    pub min_samples_per_run: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<VariantTelemetrySummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ComparisonSummary {
    pub variant: String,
    pub baseline: String,
    pub ratio_geomean: f64,
    pub pair_ratios: Vec<f64>,
    pub tail_ratio_geomean: f64,
    pub best_run_ratio: f64,
    pub j_base: f64,
    pub j_cand: f64,
    pub gain_pct: f64,
    pub loc_penalty_pct: f64,
    pub net_gain_pct: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_ratio_geomean: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub energy_pair_ratios: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_gain_pct: Option<f64>,
    pub verdict: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ReportSummary {
    pub mode: &'static str,
    pub baseline: String,
    pub discard: usize,
    pub higher_is_better: bool,
    pub delta_loc: isize,
    pub lambda_pct: f64,
    pub min_gain_pct: f64,
    pub allow_cltm: bool,
    pub any_cltm_throttled: bool,
    pub cltm_throttled_runs: usize,
    pub verdict: Option<&'static str>,
    pub variants: Vec<VariantSummary>,
    pub comparisons: Vec<ComparisonSummary>,
}

#[derive(Debug, Clone, Copy)]
pub struct VerdictEval {
    pub j_base: f64,
    pub j_cand: f64,
    pub gain_pct: f64,
    pub loc_penalty_pct: f64,
    pub net_gain_pct: f64,
    pub keep: bool,
}

#[derive(Debug, Args)]
pub struct ReportOptions {
    /// Regex with one capture group that extracts a number from a log line
    #[arg(long)]
    metric: Regex,
    /// Leading rounds dropped as warm-up (page-in, shader compilation, clocks ramping)
    #[arg(long, default_value_t = 1)]
    discard: usize,
    /// Larger values are better, as for throughput [default: smaller is better, as for time]
    #[arg(long)]
    higher_is_better: bool,
    /// Net owned LOC change of candidate relative to baseline for regularized verdict
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    delta_loc: isize,
    /// Scale-invariant gain penalty (% of baseline per +100 positive net LOC)
    #[arg(long, default_value_t = 0.15)]
    lambda_pct: f64,
    /// Minimum relative gain (%) required for positive/zero delta_loc acceptance
    #[arg(long, default_value_t = 1.0)]
    min_gain_pct: f64,
    /// Allow GPU_CLTM throttling without forcing reject (enabled automatically by `ab soak`)
    #[arg(long)]
    allow_cltm: bool,
    /// Emit summary JSON to stdout (summary.json is always written to the output directory)
    #[arg(long)]
    json: bool,
}

impl ReportOptions {
    pub fn discard(&self) -> usize {
        self.discard
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.metric.captures_len() != 2 {
            return Err(Error::MetricGroups(self.metric.captures_len().saturating_sub(1)));
        }
        if !self.lambda_pct.is_finite() || self.lambda_pct < 0.0 {
            return Err(Error::InvalidOption("lambda-pct must be finite and non-negative"));
        }
        if !self.min_gain_pct.is_finite() {
            return Err(Error::InvalidOption("min-gain-pct must be finite"));
        }
        Ok(())
    }

    pub fn samples(
        &self,
        text: &str,
    ) -> Vec<f64> {
        text.lines()
            .filter_map(|line| {
                let captures = self.metric.captures(line)?;
                let value = captures.get(1)?.as_str();
                if value.contains(',') && !is_valid_grouped_number(value) {
                    return None;
                }
                value.replace(',', "").parse().ok()
            })
            .collect()
    }

    pub fn report(
        &self,
        directory: &Path,
        baseline: &str,
    ) -> Result<(), Error> {
        let mode = if self.allow_cltm {
            "soak"
        } else {
            "cool"
        };
        self.report_with_telemetry(directory, baseline, None, mode, self.allow_cltm)
    }

    fn report_with_telemetry(
        &self,
        directory: &Path,
        baseline: &str,
        telemetry_override: Option<&[RunTelemetry]>,
        mode: &'static str,
        allow_cltm: bool,
    ) -> Result<(), Error> {
        self.validate()?;
        let tail_label = if self.higher_is_better {
            "p90"
        } else {
            "p10"
        };
        let runs = load_runs(directory, self)?;
        let base = runs.get(baseline).ok_or_else(|| Error::UnknownBaseline(baseline.to_owned()))?;
        let owned_telemetry;
        let telemetry_entries: &[RunTelemetry] = match telemetry_override {
            Some(runs_tel) => runs_tel,
            None => {
                owned_telemetry = read_telemetry_entries(directory)?;
                &owned_telemetry
            },
        };
        let kept_telemetry: Vec<&RunTelemetry> = telemetry_entries.iter().filter(|t| t.round > self.discard).collect();
        let cltm_throttled_runs = kept_telemetry.iter().filter(|t| t.cltm_throttled).count();
        let any_cltm_throttled = cltm_throttled_runs > 0;

        let mut variant_summaries = Vec::with_capacity(runs.len());
        for (variant, rounds) in &runs {
            let medians: Vec<f64> = rounds.values().map(|run| run.median).collect();
            let tails: Vec<f64> = rounds.values().map(|run| run.tail).collect();
            let mut sorted_medians = medians.clone();
            sorted_medians.sort_by(f64::total_cmp);
            let overall_median = median(&sorted_medians);
            let min_median = sorted_medians.first().copied().unwrap_or(0.0);
            let max_median = sorted_medians.last().copied().unwrap_or(0.0);
            let within_spread_pct = if overall_median.abs() > 0.0 {
                (max_median - min_median) / overall_median * 100.0
            } else {
                0.0
            };
            variant_summaries.push(VariantSummary {
                name: variant.clone(),
                runs: rounds.len(),
                best_median: best_value(&medians, self.higher_is_better),
                overall_median,
                within_spread_pct,
                medians,
                best_tail: best_value(&tails, self.higher_is_better),
                tails,
                min_samples_per_run: rounds.values().map(|run| run.samples).min().unwrap_or(0),
                telemetry: summarize_variant_telemetry(&kept_telemetry, variant),
            });
        }

        let base_medians: Vec<f64> = base.values().map(|run| run.median).collect();
        let base_best = best_value(&base_medians, self.higher_is_better);
        let mut comparisons = Vec::new();
        for (variant, rounds) in runs.iter().filter(|(variant, _)| variant.as_str() != baseline) {
            let pairs: Vec<(usize, &RunSummary, &RunSummary)> =
                rounds.iter().filter_map(|(&round, run)| Some((round, run, base.get(&round)?))).collect();
            if pairs.is_empty() {
                return Err(Error::NoPairedRounds {
                    variant: variant.clone(),
                    baseline: baseline.to_owned(),
                });
            }
            let pair_ratios: Vec<f64> = pairs.iter().map(|(_, run, b)| run.median / b.median).collect();
            let tail_ratios: Vec<f64> = pairs.iter().map(|(_, run, b)| run.tail / b.tail).collect();
            for (&ratio, (&tail_r, (_, run, b))) in pair_ratios.iter().zip(tail_ratios.iter().zip(pairs.iter())) {
                if !ratio.is_finite() || ratio <= 0.0 {
                    return Err(Error::NonPositiveMetric {
                        variant: variant.clone(),
                        value: run.median,
                    });
                }
                if !tail_r.is_finite() || tail_r <= 0.0 {
                    return Err(Error::NonPositiveMetric {
                        variant: variant.clone(),
                        value: b.tail,
                    });
                }
            }
            let ratio_geomean = geometric_mean(&pair_ratios);
            let tail_ratio_geomean = geometric_mean(&tail_ratios);
            let run_medians: Vec<f64> = rounds.values().map(|run| run.median).collect();
            let best_run_ratio = best_value(&run_medians, self.higher_is_better) / base_best;
            let eval = evaluate_verdict(ratio_geomean, self, any_cltm_throttled, allow_cltm).map_err(|value| {
                Error::NonPositiveMetric {
                    variant: variant.clone(),
                    value,
                }
            })?;
            let (energy_ratio_geomean, energy_pair_ratios, energy_gain_pct) =
                paired_energy_ratios(&kept_telemetry, baseline, variant);
            comparisons.push(ComparisonSummary {
                variant: variant.clone(),
                baseline: baseline.to_owned(),
                ratio_geomean,
                pair_ratios,
                tail_ratio_geomean,
                best_run_ratio,
                j_base: eval.j_base,
                j_cand: eval.j_cand,
                gain_pct: eval.gain_pct,
                loc_penalty_pct: eval.loc_penalty_pct,
                net_gain_pct: eval.net_gain_pct,
                energy_ratio_geomean,
                energy_pair_ratios,
                energy_gain_pct,
                verdict: if eval.keep {
                    "keep"
                } else {
                    "reject"
                },
            });
        }

        let summary = ReportSummary {
            mode,
            baseline: baseline.to_owned(),
            discard: self.discard,
            higher_is_better: self.higher_is_better,
            delta_loc: self.delta_loc,
            lambda_pct: self.lambda_pct,
            min_gain_pct: self.min_gain_pct,
            allow_cltm,
            any_cltm_throttled,
            cltm_throttled_runs,
            verdict: (comparisons.len() == 1).then(|| comparisons[0].verdict),
            variants: variant_summaries,
            comparisons,
        };

        let summary_path = directory.join("summary.json");
        let summary_json = serde_json::to_string_pretty(&summary)?;
        fs::write(&summary_path, &summary_json).map_err(|source| Error::Write {
            path: summary_path,
            source,
        })?;

        if self.json {
            println!("{summary_json}");
            return Ok(());
        }

        for v in &summary.variants {
            println!(
                "{:24} runs {}  median/run {}  best-run {:.3}  {tail_label}/run {}  best-{tail_label} {:.3}  samples/run {}",
                v.name,
                v.runs,
                list(&v.medians),
                v.best_median,
                list(&v.tails),
                v.best_tail,
                v.min_samples_per_run,
            );
            if let Some(tel) = &v.telemetry {
                println!(
                    "  telemetry: energy={} mJ  power={} W  freq={} MHz  temp_after={} C  cltm_runs={}",
                    fmt_opt(tel.median_energy_mj, 1),
                    fmt_opt(tel.median_power_w, 2),
                    fmt_opt(tel.median_freq_mhz, 0),
                    fmt_opt(tel.median_temp_after_c, 1),
                    tel.cltm_runs,
                );
            }
        }
        let direction = if self.higher_is_better {
            "higher"
        } else {
            "lower"
        };
        println!("ratios are variant / {baseline}; {direction} values are better (mode={mode})");
        for cmp in &summary.comparisons {
            println!(
                "{} / {}: median ratio geomean {:.3} (pairs {}), {tail_label} ratio geomean {:.3}, best-run ratio {:.3}",
                cmp.variant,
                cmp.baseline,
                cmp.ratio_geomean,
                list(&cmp.pair_ratios),
                cmp.tail_ratio_geomean,
                cmp.best_run_ratio,
            );
            if let (Some(e_ratio), Some(e_gain)) = (cmp.energy_ratio_geomean, cmp.energy_gain_pct) {
                println!(
                    "energy mJ ({} / {}): ratio geomean {:.3} ({:+.2}% saved, pairs {})",
                    cmp.variant,
                    cmp.baseline,
                    e_ratio,
                    e_gain,
                    list(&cmp.energy_pair_ratios),
                );
            }
            println!(
                "objective J: base={:.4} cand={:.4} delta_loc={} gain={:+.2}% penalty=-{:.2}% net={:+.2}% verdict={}",
                cmp.j_base,
                cmp.j_cand,
                self.delta_loc,
                cmp.gain_pct,
                cmp.loc_penalty_pct,
                cmp.net_gain_pct,
                cmp.verdict,
            );
        }
        Ok(())
    }
}

pub fn evaluate_verdict(
    geomean_ratio: f64,
    options: &ReportOptions,
    any_cltm_throttled: bool,
    allow_cltm: bool,
) -> Result<VerdictEval, f64> {
    if !geomean_ratio.is_finite() || geomean_ratio <= 0.0 {
        return Err(geomean_ratio);
    }
    let loc_penalty_pct = options.lambda_pct * (options.delta_loc.max(0) as f64) / 100.0;
    let penalty_factor = 1.0 + loc_penalty_pct / 100.0;
    let (j_base, j_cand, gain_pct) = if options.higher_is_better {
        (1.0, penalty_factor / geomean_ratio, (geomean_ratio - 1.0) * 100.0)
    } else {
        (1.0, geomean_ratio * penalty_factor, (1.0 - geomean_ratio) * 100.0)
    };
    let net_gain_pct = gain_pct - loc_penalty_pct;

    let cltm_ok = allow_cltm || !any_cltm_throttled;
    let keep = cltm_ok
        && ((gain_pct >= options.min_gain_pct && net_gain_pct > 0.0) || (options.delta_loc < 0 && gain_pct >= -0.2));
    Ok(VerdictEval {
        j_base,
        j_cand,
        gain_pct,
        loc_penalty_pct,
        net_gain_pct,
        keep,
    })
}

fn load_runs(
    directory: &Path,
    options: &ReportOptions,
) -> Result<BTreeMap<String, BTreeMap<usize, RunSummary>>, Error> {
    let tail_fraction = if options.higher_is_better {
        0.9
    } else {
        0.1
    };
    let read_dir_err = |source| Error::Read {
        path: directory.to_owned(),
        source,
    };
    let mut runs: BTreeMap<String, BTreeMap<usize, RunSummary>> = BTreeMap::new();
    for entry in fs::read_dir(directory).map_err(read_dir_err)? {
        let path = entry.map_err(read_dir_err)?.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some((variant, round)) = parse_log_filename(file_name) else {
            continue;
        };
        if round <= options.discard {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|source| Error::Read {
            path: path.clone(),
            source,
        })?;
        let samples = options.samples(&text);
        if samples.is_empty() {
            return Err(Error::NoSamples(path));
        }
        runs.entry(variant.to_owned()).or_default().insert(round, RunSummary::new(samples, tail_fraction));
    }
    if runs.is_empty() {
        return Err(Error::NoRuns(directory.to_owned()));
    }
    Ok(runs)
}

fn read_telemetry_entries(directory: &Path) -> Result<Vec<RunTelemetry>, Error> {
    let path = directory.join("telemetry.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Read {
                path,
                source,
            });
        },
    };
    Ok(serde_json::from_str(&text)?)
}

fn summarize_variant_telemetry(
    entries: &[&RunTelemetry],
    variant: &str,
) -> Option<VariantTelemetrySummary> {
    let rows: Vec<&RunTelemetry> = entries.iter().copied().filter(|t| t.variant == variant).collect();
    if rows.is_empty() {
        return None;
    }
    Some(VariantTelemetrySummary {
        median_energy_mj: opt_median(rows.iter().filter_map(|t| t.gpu_energy_mj)),
        median_power_w: opt_median(rows.iter().filter_map(|t| t.gpu_power_w)),
        median_freq_mhz: opt_median(rows.iter().filter_map(|t| t.gpu_freq_mhz)),
        median_temp_after_c: opt_median(rows.iter().filter_map(|t| t.gpu_temp_after_c)),
        median_ppm_budget_pct: opt_median(rows.iter().filter_map(|t| t.ppm_budget_pct)),
        cltm_runs: rows.iter().filter(|t| t.cltm_throttled).count(),
    })
}

fn paired_energy_ratios(
    entries: &[&RunTelemetry],
    baseline: &str,
    variant: &str,
) -> (Option<f64>, Vec<f64>, Option<f64>) {
    let base_by_round: BTreeMap<usize, f64> = entries
        .iter()
        .filter(|t| t.variant == baseline)
        .filter_map(|t| t.gpu_energy_mj.filter(|&e| e.is_finite() && e > 0.0).map(|e| (t.round, e)))
        .collect();
    let cand_by_round: BTreeMap<usize, f64> = entries
        .iter()
        .filter(|t| t.variant == variant)
        .filter_map(|t| t.gpu_energy_mj.filter(|&e| e.is_finite() && e > 0.0).map(|e| (t.round, e)))
        .collect();
    let pair_ratios: Vec<f64> = cand_by_round
        .iter()
        .filter_map(|(round, &cand_e)| base_by_round.get(round).map(|&base_e| cand_e / base_e))
        .collect();
    if pair_ratios.is_empty() {
        return (None, Vec::new(), None);
    }
    let ratio = geometric_mean(&pair_ratios);
    (Some(ratio), pair_ratios, Some((1.0 - ratio) * 100.0))
}

fn opt_median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let vals: Vec<f64> = values.filter(|v| v.is_finite()).collect();
    (!vals.is_empty()).then(|| median_of(&vals))
}

fn fmt_opt(
    value: Option<f64>,
    decimals: usize,
) -> String {
    value.map_or_else(|| "n/a".to_owned(), |v| format!("{v:.decimals$}"))
}

fn write_json<T: Serialize>(
    path: &Path,
    value: &T,
) -> Result<(), Error> {
    let text = serde_json::to_string_pretty(value)?;
    fs::write(path, text).map_err(|source| Error::Write {
        path: path.to_owned(),
        source,
    })
}

fn parse_log_filename(file_name: &str) -> Option<(&str, usize)> {
    let stem = file_name.strip_suffix(".log")?;
    let (variant, round_str) = stem.rsplit_once('_')?;
    if variant.is_empty() || round_str.is_empty() || !round_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let round = round_str.parse::<usize>().ok()?;
    Some((variant, round))
}

fn is_valid_grouped_number(value: &str) -> bool {
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (mantissa, exp) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (body, None),
    };
    if let Some(exp_str) = exp {
        let digits = exp_str.strip_prefix(['+', '-']).unwrap_or(exp_str);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (mantissa, None),
    };
    if let Some(frac) = frac_part
        && !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let mut parts = int_part.split(',');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(1..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 0usize;
    for group in parts {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 1
}

fn median_of(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    median(&sorted)
}

fn best_value(
    values: &[f64],
    higher_is_better: bool,
) -> f64 {
    let fold = if higher_is_better {
        f64::max
    } else {
        f64::min
    };
    values.iter().copied().reduce(fold).unwrap_or(f64::NAN)
}

fn list(values: &[f64]) -> String {
    format!("[{}]", values.iter().map(|value| format!("{value:.3}")).collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use regex::Regex;

    use crate::{
        ab::{ReportOptions, RunTelemetry, Variant, evaluate_verdict, soak_plateau_reached},
        telemetry::SleepGuard,
    };

    fn test_options() -> ReportOptions {
        ReportOptions {
            metric: Regex::new(r"^time (\S+)$").unwrap(),
            discard: 0,
            higher_is_better: false,
            delta_loc: 0,
            lambda_pct: 0.15,
            min_gain_pct: 1.0,
            allow_cltm: false,
            json: false,
        }
    }

    #[test]
    fn parses_name_and_command() {
        let variant: Variant = "main=GPU_TIMES=1 ./bench --mode a=b".parse().expect("valid variant");
        assert_eq!(variant.name, "main");
        assert_eq!(variant.command, "GPU_TIMES=1 ./bench --mode a=b");
        assert!("a b=cmd".parse::<Variant>().is_err());
        assert!("name=".parse::<Variant>().is_err());
        assert!("=cmd".parse::<Variant>().is_err());
    }

    #[test]
    fn extracts_grouped_and_plain_metrics() {
        let options = test_options();
        assert_eq!(
            options.samples("time 8,802\ntime 1,234,567.25\ntime -1,234e2\ntime 1.25\ntime .5"),
            vec![8802.0, 1234567.25, -123400.0, 1.25, 0.5],
        );
        assert!(options.samples("time 1,23\ntime 1234,567\ntime 1.2,345\ntime 1,234e1,2").is_empty());
    }

    #[test]
    fn parses_negative_delta_loc() {
        let cli = <crate::Cli as clap::Parser>::try_parse_from([
            "metal-perf",
            "ab",
            "report",
            "dir",
            "--baseline",
            "base",
            "--metric",
            r"x (\S+)",
            "--delta-loc",
            "-25",
        ]);
        if let Err(err) = cli {
            panic!("{err}");
        }
    }

    #[test]
    fn evaluates_scale_invariant_loc_regularized_verdicts() {
        let mut opts = test_options();
        opts.delta_loc = 432;
        let fast_clean = evaluate_verdict(0.9799, &opts, false, false).unwrap();
        assert!(fast_clean.keep);
        assert!((fast_clean.gain_pct - 2.01).abs() < 1e-6);
        assert!((fast_clean.loc_penalty_pct - 0.648).abs() < 1e-6);
        assert!(fast_clean.net_gain_pct > 1.3);

        // Large LOC bloat (+1000 LOC => 1.5% penalty) rejects a +1.2% gain even though gain >= min_gain_pct.
        opts.delta_loc = 1000;
        let penalized_out = evaluate_verdict(0.988, &opts, false, false).unwrap();
        assert!(!penalized_out.keep);

        opts.delta_loc = -25;
        let negative_loc_parity = evaluate_verdict(1.001, &opts, false, false).unwrap();
        assert!(negative_loc_parity.keep);

        let negative_loc_regression = evaluate_verdict(1.005, &opts, false, false).unwrap();
        assert!(!negative_loc_regression.keep);

        // Cool mode rejects CLTM; soak mode (`allow_cltm = true`) accepts sustained gain under CLTM.
        opts.delta_loc = 0;
        assert!(!evaluate_verdict(0.95, &opts, true, false).unwrap().keep);
        assert!(evaluate_verdict(0.95, &opts, true, true).unwrap().keep);

        opts.higher_is_better = true;
        opts.delta_loc = 100;
        let tput_keep = evaluate_verdict(1.02, &opts, false, false).unwrap();
        assert!(tput_keep.keep);

        opts.delta_loc = 2000;
        let tput_penalized = evaluate_verdict(1.02, &opts, false, false).unwrap();
        assert!(!tput_penalized.keep);
    }

    #[test]
    fn detects_soak_thermal_plateau() {
        assert!(!soak_plateau_reached(60, 90, 240, Some(88.0), Some(88.2), 1.0));
        assert!(!soak_plateau_reached(95, 90, 240, Some(85.0), Some(87.5), 1.0));
        assert!(soak_plateau_reached(95, 90, 240, Some(88.0), Some(88.7), 1.0));
        assert!(soak_plateau_reached(240, 90, 240, Some(80.0), Some(89.0), 1.0));
    }

    #[test]
    fn acquires_and_releases_sleep_guard() {
        let guard = SleepGuard::acquire("metal-perf unit test").expect("sleep assertion");
        drop(guard);
    }

    #[test]
    fn report_reads_telemetry_json_and_writes_energy_and_summary_json() {
        let dir = std::env::temp_dir().join(format!("metal_perf_ab_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("base_2.log"), "time 10.0\n").unwrap();
        fs::write(dir.join("cand_2.log"), "time 8.0\n").unwrap();

        let telemetry = vec![
            RunTelemetry {
                variant: "base".to_owned(),
                round: 2,
                wall_ms: 100.0,
                gpu_temp_before_c: Some(50.0),
                gpu_temp_after_c: Some(82.0),
                gpu_freq_mhz: Some(1500.0),
                gpu_power_w: Some(50.0),
                gpu_energy_mj: Some(5000.0),
                dram_total_gbs: Some(250.0),
                ppm_budget_pct: Some(100.0),
                cltm_throttled: false,
                pmu_throttle_reason: None,
                thermal_state: "Nominal".to_owned(),
            },
            RunTelemetry {
                variant: "cand".to_owned(),
                round: 2,
                wall_ms: 90.0,
                gpu_temp_before_c: Some(50.0),
                gpu_temp_after_c: Some(85.0),
                gpu_freq_mhz: Some(1500.0),
                gpu_power_w: Some(45.0),
                gpu_energy_mj: Some(4500.0),
                dram_total_gbs: Some(250.0),
                ppm_budget_pct: Some(92.0),
                cltm_throttled: true,
                pmu_throttle_reason: Some("GPU0_TH".to_owned()),
                thermal_state: "Serious".to_owned(),
            },
        ];
        fs::write(dir.join("telemetry.json"), serde_json::to_string(&telemetry).unwrap()).unwrap();

        let mut options = ReportOptions {
            metric: Regex::new(r"^time (\S+)$").unwrap(),
            discard: 1,
            higher_is_better: false,
            delta_loc: 0,
            lambda_pct: 0.15,
            min_gain_pct: 1.0,
            allow_cltm: false,
            json: true,
        };
        options.report(&dir, "base").unwrap();

        let summary_text = fs::read_to_string(dir.join("summary.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&summary_text).unwrap();
        assert_eq!(parsed["any_cltm_throttled"], true);
        assert_eq!(parsed["cltm_throttled_runs"], 1);
        assert_eq!(parsed["verdict"], "reject");
        let energy_ratio = parsed["comparisons"][0]["energy_ratio_geomean"].as_f64().unwrap();
        assert!((energy_ratio - 0.9).abs() < 1e-9);
        let energy_gain = parsed["comparisons"][0]["energy_gain_pct"].as_f64().unwrap();
        assert!((energy_gain - 10.0).abs() < 1e-9);

        options.allow_cltm = true;
        options.report(&dir, "base").unwrap();
        let soak_summary: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.join("summary.json")).unwrap()).unwrap();
        assert_eq!(soak_summary["mode"], "soak");
        assert_eq!(soak_summary["verdict"], "keep");

        let _ = fs::remove_dir_all(&dir);
    }
}
