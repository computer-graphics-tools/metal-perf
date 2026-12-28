use std::{collections::BTreeMap, fs, io, path::Path};

use serde::Serialize;

use crate::apple::{
    ab::{Error, Metric, RunTelemetry},
    statistics::{geometric_mean, median, quantile},
    verdict::{AcceptanceRule, Verdict},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Every run started from a cool, idle machine.
    Cool,
    /// Runs followed each other on a machine at its hot plateau.
    Soak,
}

/// How to read logs and judge the difference.
#[derive(Debug, Clone)]
pub struct ReportOptions {
    pub metric: Metric,
    /// Leading rounds dropped as warm-up.
    pub discard: usize,
    pub higher_is_better: bool,
    /// Net owned lines of code the candidate adds.
    pub delta_loc: isize,
    /// Gain (%) that 100 added lines must pay for.
    pub lambda_pct: f64,
    pub min_gain_pct: f64,
    /// Decide even if the GPU throttled or the chip does not report throttling.
    pub allow_throttling: bool,
}

impl ReportOptions {
    pub fn new(metric: Metric) -> Self {
        Self {
            metric,
            discard: 1,
            higher_is_better: false,
            delta_loc: 0,
            lambda_pct: 0.15,
            min_gain_pct: 1.0,
            allow_throttling: false,
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        if !self.lambda_pct.is_finite() || self.lambda_pct < 0.0 {
            return Err(Error::InvalidOption("the gain per 100 lines must be finite and non-negative"));
        }
        if !self.min_gain_pct.is_finite() {
            return Err(Error::InvalidOption("the minimum gain must be finite"));
        }
        Ok(())
    }
}

struct RunSummary {
    median: f64,
    tail: f64,
    samples: usize,
}

impl RunSummary {
    fn new(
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
    /// 95% confidence interval of `gain_pct`.
    pub gain_interval_pct: Option<(f64, f64)>,
    pub loc_penalty_pct: f64,
    pub net_gain_pct: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_ratio_geomean: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub energy_pair_ratios: Vec<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub energy_gain_pct: Option<f64>,
    pub verdict: Verdict,
}

#[derive(Debug, Serialize)]
pub struct ReportSummary {
    pub mode: Mode,
    pub baseline: String,
    pub discard: usize,
    pub higher_is_better: bool,
    pub delta_loc: isize,
    pub lambda_pct: f64,
    pub min_gain_pct: f64,
    pub allow_throttling: bool,
    /// `None` when some counted run has no throttling data.
    pub any_cltm_throttled: Option<bool>,
    pub cltm_throttled_runs: usize,
    pub verdict: Option<Verdict>,
    pub variants: Vec<VariantSummary>,
    pub comparisons: Vec<ComparisonSummary>,
}

/// Summarizes the logs and telemetry of an earlier run and rewrites its `summary.json`.
pub fn report(
    directory: &Path,
    baseline: &str,
    mode: Mode,
    options: &ReportOptions,
) -> Result<ReportSummary, Error> {
    options.validate()?;
    summarize(directory, baseline, &read_telemetry(directory)?, mode, options, options.allow_throttling)
}

pub fn summarize(
    directory: &Path,
    baseline: &str,
    telemetry: &[RunTelemetry],
    mode: Mode,
    options: &ReportOptions,
    allow_throttling: bool,
) -> Result<ReportSummary, Error> {
    let runs = load_runs(directory, options)?;
    let base = runs.get(baseline).ok_or_else(|| Error::UnknownBaseline(baseline.to_owned()))?;
    let kept_telemetry: Vec<&RunTelemetry> = telemetry.iter().filter(|t| t.round > options.discard).collect();
    let cltm_throttled_runs = kept_telemetry.iter().filter(|t| t.cltm_throttled == Some(true)).count();
    let all_reported = !kept_telemetry.is_empty() && kept_telemetry.iter().all(|t| t.cltm_throttled.is_some());
    let any_cltm_throttled = (cltm_throttled_runs > 0 || all_reported).then_some(cltm_throttled_runs > 0);
    let rule = AcceptanceRule {
        higher_is_better: options.higher_is_better,
        delta_loc: options.delta_loc,
        lambda_pct: options.lambda_pct,
        min_gain_pct: options.min_gain_pct,
        allow_throttling,
    };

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
            best_median: best_value(&medians, options.higher_is_better),
            overall_median,
            within_spread_pct,
            medians,
            best_tail: best_value(&tails, options.higher_is_better),
            tails,
            min_samples_per_run: rounds.values().map(|run| run.samples).min().unwrap_or(0),
            telemetry: summarize_variant_telemetry(&kept_telemetry, variant),
        });
    }

    let base_medians: Vec<f64> = base.values().map(|run| run.median).collect();
    let base_best = best_value(&base_medians, options.higher_is_better);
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
        let best_run_ratio = best_value(&run_medians, options.higher_is_better) / base_best;
        let eval = rule.evaluate(&pair_ratios, any_cltm_throttled);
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
            gain_interval_pct: eval.gain_interval_pct,
            loc_penalty_pct: eval.loc_penalty_pct,
            net_gain_pct: eval.net_gain_pct,
            energy_ratio_geomean,
            energy_pair_ratios,
            energy_gain_pct,
            verdict: eval.verdict,
        });
    }

    let summary = ReportSummary {
        mode,
        baseline: baseline.to_owned(),
        discard: options.discard,
        higher_is_better: options.higher_is_better,
        delta_loc: options.delta_loc,
        lambda_pct: options.lambda_pct,
        min_gain_pct: options.min_gain_pct,
        allow_throttling,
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
    Ok(summary)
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
        let samples = options.metric.samples(&text);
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

fn read_telemetry(directory: &Path) -> Result<Vec<RunTelemetry>, Error> {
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
        cltm_runs: rows.iter().filter(|t| t.cltm_throttled == Some(true)).count(),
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

fn parse_log_filename(file_name: &str) -> Option<(&str, usize)> {
    let stem = file_name.strip_suffix(".log")?;
    let (variant, round_str) = stem.rsplit_once('_')?;
    if variant.is_empty() || round_str.is_empty() || !round_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let round = round_str.parse::<usize>().ok()?;
    Some((variant, round))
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

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::apple::{
        ab::{Metric, Mode, ReportOptions, RunTelemetry, report},
        telemetry::ThermalState,
        verdict::Verdict,
    };

    #[test]
    fn report_reads_telemetry_and_writes_the_summary() {
        let dir = std::env::temp_dir().join(format!("metal_perf_ab_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = |variant: &str, round, gpu_energy_mj, cltm_throttled| RunTelemetry {
            variant: variant.to_owned(),
            round,
            wall_ms: 100.0,
            gpu_temp_before_c: Some(50.0),
            gpu_temp_after_c: Some(82.0),
            gpu_freq_mhz: Some(1500.0),
            gpu_power_w: Some(50.0),
            gpu_energy_mj: Some(gpu_energy_mj),
            dram_total_gbs: Some(250.0),
            ppm_budget_pct: Some(100.0),
            cltm_throttled: Some(cltm_throttled),
            pmu_throttle_reason: None,
            thermal_state: ThermalState::Nominal,
        };
        let mut telemetry = Vec::new();
        for round in 2..=5 {
            fs::write(dir.join(format!("base_{round}.log")), "time 10.0\n").unwrap();
            fs::write(dir.join(format!("cand_{round}.log")), format!("time 8.0{round}\n")).unwrap();
            telemetry.push(entry("base", round, 5000.0, false));
            telemetry.push(entry("cand", round, 4500.0, round == 5));
        }
        fs::write(dir.join("telemetry.json"), serde_json::to_string(&telemetry).unwrap()).unwrap();

        let mut options = ReportOptions {
            discard: 1,
            ..ReportOptions::new(Metric::new(r"^time (\S+)$").unwrap())
        };
        let summary = || -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(dir.join("summary.json")).unwrap()).unwrap()
        };
        assert_eq!(report(&dir, "base", Mode::Cool, &options).unwrap().verdict, Some(Verdict::Inconclusive));
        assert_eq!(summary()["any_cltm_throttled"], true);
        assert_eq!(summary()["cltm_throttled_runs"], 1);
        assert_eq!(summary()["verdict"], "inconclusive");
        let energy_ratio = summary()["comparisons"][0]["energy_ratio_geomean"].as_f64().unwrap();
        assert!((energy_ratio - 0.9).abs() < 1e-9);

        options.allow_throttling = true;
        assert_eq!(report(&dir, "base", Mode::Cool, &options).unwrap().verdict, Some(Verdict::Keep));
        let _ = fs::remove_dir_all(&dir);
    }
}
