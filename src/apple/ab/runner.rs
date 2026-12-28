use std::{
    collections::HashSet,
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::apple::{
    ab::{Error, Mode, ReportOptions, ReportSummary, Variant, report::summarize},
    child::ChildGroup,
    telemetry::{Sampler, SleepGuard, ThermalState},
};

const READY_WINDOW: Duration = Duration::from_millis(250);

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
    pub cltm_throttled: Option<bool>,
    pub pmu_throttle_reason: Option<String>,
    pub thermal_state: ThermalState,
}

/// Runs every variant once per round, in an order that reverses each round, and judges the result.
pub struct Runner<'a> {
    /// The first variant is the baseline.
    pub variants: &'a [Variant],
    pub rounds: usize,
    /// A run is killed and the comparison fails after this long.
    pub run_timeout: Duration,
    /// Receives the logs, `telemetry.json` and `summary.json`. Must be new or empty.
    pub out: &'a Path,
    pub options: &'a ReportOptions,
    pub progress: &'a dyn Fn(&str),
}

/// How [`Runner::run_cool`] decides that the machine is ready for the next run.
pub struct Cooldown {
    pub idle: Duration,
    /// `None` skips readiness checks and telemetry. The verdict then ignores throttling.
    pub gate: Option<ReadyGate>,
}

pub struct ReadyGate {
    pub max_gpu_temp: Option<f64>,
    pub timeout: Duration,
}

/// How long [`Runner::run_hot`] heats the machine before it measures.
pub struct Soak {
    pub shortest: Duration,
    pub longest: Duration,
    /// Temperature change between runs (°C) that counts as a plateau.
    pub plateau_delta_c: f64,
}

impl Runner<'_> {
    /// Measures every run from a cool, idle machine.
    pub fn run_cool(
        &self,
        cooldown: &Cooldown,
    ) -> Result<ReportSummary, Error> {
        let baseline = self.prepare()?;
        let _awake = SleepGuard::acquire("metal-perf ab run")?;
        let mut sampler = cooldown.gate.as_ref().map(|_| Sampler::open()).transpose()?;
        let mut telemetry = Vec::new();
        for round in 1..=self.rounds {
            for variant in round_order(self.variants, round) {
                let idle_s = cooldown.idle.as_secs();
                (self.progress)(&format!("round {round}/{}: {} after {idle_s} s cooldown", self.rounds, variant.name));
                thread::sleep(cooldown.idle);
                let mut temp_before = None;
                if let (Some(sampler), Some(gate)) = (sampler.as_mut(), &cooldown.gate) {
                    let ready = sampler.wait_until_ready(READY_WINDOW, gate.max_gpu_temp, gate.timeout)?;
                    temp_before = ready.smc.gpu_or_die_temp_c();
                }
                if let Some(run) = self.measure(variant, round, sampler.as_mut(), temp_before)? {
                    telemetry.push(run);
                }
            }
        }
        let allow_throttling = self.options.allow_throttling || sampler.is_none();
        self.conclude(baseline, &telemetry, Mode::Cool, allow_throttling)
    }

    /// Heats the machine to a temperature plateau, then measures back to back.
    pub fn run_hot(
        &self,
        soak: &Soak,
    ) -> Result<ReportSummary, Error> {
        if !soak.plateau_delta_c.is_finite() || soak.plateau_delta_c <= 0.0 {
            return Err(Error::InvalidOption("the plateau temperature change must be finite and positive"));
        }
        if soak.longest < soak.shortest {
            return Err(Error::InvalidOption("the longest soak must not be shorter than the shortest"));
        }
        let baseline = self.prepare()?;
        let _awake = SleepGuard::acquire("metal-perf ab soak")?;
        let mut sampler = Sampler::open()?;
        self.heat(soak, &mut sampler)?;
        let mut telemetry = Vec::new();
        for round in 1..=self.rounds {
            for variant in round_order(self.variants, round) {
                (self.progress)(&format!("hot round {round}/{}: {}", self.rounds, variant.name));
                let temp_before = sampler.gpu_temp_c();
                telemetry.extend(self.measure(variant, round, Some(&mut sampler), temp_before)?);
            }
        }
        self.conclude(baseline, &telemetry, Mode::Soak, true)
    }

    fn heat(
        &self,
        soak: &Soak,
        sampler: &mut Sampler,
    ) -> Result<(), Error> {
        let started = Instant::now();
        let mut previous_temp_c = None;
        for (step, variant) in self.variants.iter().cycle().enumerate() {
            if soak.longest.is_zero() {
                break;
            }
            let log = self.out.join(format!("{}_{step}.soak.log", variant.name));
            let run = self.execute(variant, 0, &log, Some(&mut *sampler), None)?;
            let temp_c = run.and_then(|run| run.gpu_temp_after_c);
            let elapsed = started.elapsed();
            let shown = temp_c.map_or_else(|| "n/a".to_owned(), |temp| format!("{temp:.1}"));
            (self.progress)(&format!("soak {step} ({} s): {} {shown} C", elapsed.as_secs(), variant.name));
            if soak.is_done(elapsed, previous_temp_c, temp_c) {
                break;
            }
            previous_temp_c = temp_c;
        }
        Ok(())
    }

    fn prepare(&self) -> Result<&str, Error> {
        self.options.validate()?;
        let baseline = self.variants.first().ok_or(Error::MissingVariants)?;
        let mut names = HashSet::new();
        if let Some(duplicate) = self.variants.iter().find(|variant| !names.insert(variant.name.as_str())) {
            return Err(Error::DuplicateVariant(duplicate.name.clone()));
        }
        if self.rounds <= self.options.discard {
            return Err(Error::TooFewRounds {
                rounds: self.rounds,
                discard: self.options.discard,
            });
        }
        fs::create_dir_all(self.out).map_err(|source| Error::Write {
            path: self.out.to_owned(),
            source,
        })?;
        let mut entries = fs::read_dir(self.out).map_err(|source| Error::Read {
            path: self.out.to_owned(),
            source,
        })?;
        if entries.next().is_some() {
            return Err(Error::OutputNotEmpty(self.out.to_owned()));
        }
        Ok(&baseline.name)
    }

    fn measure(
        &self,
        variant: &Variant,
        round: usize,
        sampler: Option<&mut Sampler>,
        gpu_temp_before_c: Option<f64>,
    ) -> Result<Option<RunTelemetry>, Error> {
        let log = self.out.join(format!("{}_{round}.log", variant.name));
        self.execute(variant, round, &log, sampler, gpu_temp_before_c)
    }

    fn execute(
        &self,
        variant: &Variant,
        round: usize,
        log: &Path,
        sampler: Option<&mut Sampler>,
        gpu_temp_before_c: Option<f64>,
    ) -> Result<Option<RunTelemetry>, Error> {
        let write = |source| Error::Write {
            path: log.to_owned(),
            source,
        };
        let stdout = fs::File::create(log).map_err(write)?;
        let stderr = stdout.try_clone().map_err(write)?;
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(&variant.command)
            .env("METAL_PERF_VARIANT", &variant.name)
            .env("METAL_PERF_ROUND", round.to_string())
            .stdout(stdout)
            .stderr(stderr);
        let window = sampler.as_ref().map(|sampler| sampler.start()).transpose()?;
        let status =
            ChildGroup::spawn(&mut command).and_then(|child| child.wait(self.run_timeout)).map_err(|source| {
                Error::Child {
                    variant: variant.name.clone(),
                    round,
                    source,
                }
            })?;
        if !status.success() {
            return Err(Error::RunFailed {
                variant: variant.name.clone(),
                round,
                status: status.to_string(),
                log: log.to_owned(),
            });
        }
        let Some((sampler, window)) = sampler.zip(window) else {
            return Ok(None);
        };
        let delta = sampler.finish(&window)?;
        Ok(Some(RunTelemetry {
            variant: variant.name.clone(),
            round,
            wall_ms: delta.duration_ms,
            gpu_temp_before_c,
            gpu_temp_after_c: delta.smc.gpu_or_die_temp_c(),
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

    fn conclude(
        &self,
        baseline: &str,
        telemetry: &[RunTelemetry],
        mode: Mode,
        allow_throttling: bool,
    ) -> Result<ReportSummary, Error> {
        if !telemetry.is_empty() {
            let path = self.out.join("telemetry.json");
            fs::write(&path, serde_json::to_vec_pretty(telemetry)?).map_err(|source| Error::Write {
                path,
                source,
            })?;
        }
        summarize(self.out, baseline, telemetry, mode, self.options, allow_throttling)
    }
}

impl Soak {
    fn is_done(
        &self,
        elapsed: Duration,
        previous_temp_c: Option<f64>,
        temp_c: Option<f64>,
    ) -> bool {
        if elapsed >= self.longest {
            return true;
        }
        // Without a sensor there is no plateau to find, so only the longest soak ends it.
        elapsed >= self.shortest
            && previous_temp_c.zip(temp_c).is_some_and(|(before, after)| (after - before).abs() <= self.plateau_delta_c)
    }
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

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use crate::apple::ab::{Cooldown, Error, Metric, ReportOptions, Runner, Soak};

    #[test]
    fn soaks_until_the_temperature_settles() {
        let soak = Soak {
            shortest: Duration::from_secs(90),
            longest: Duration::from_secs(240),
            plateau_delta_c: 1.0,
        };
        let done = |seconds, before, after| soak.is_done(Duration::from_secs(seconds), before, after);
        assert!(!done(60, Some(88.0), Some(88.2)));
        assert!(!done(95, Some(85.0), Some(87.5)));
        assert!(done(95, Some(88.0), Some(88.7)));
        assert!(done(240, Some(80.0), Some(89.0)));
        assert!(!done(95, None, None));
    }

    #[test]
    fn refuses_a_used_output_directory() {
        let out = std::env::temp_dir().join(format!("metal_perf_runner_test_{}", std::process::id()));
        let options = ReportOptions::new(Metric::new(r"t=(\S+)").unwrap());
        let variants = ["base=echo t=1".parse().unwrap(), "same=echo t=1".parse().unwrap()];
        let runner = Runner {
            variants: &variants,
            rounds: 5,
            run_timeout: Duration::from_secs(10),
            out: &out,
            options: &options,
            progress: &|_| {},
        };
        let cooldown = Cooldown {
            idle: Duration::ZERO,
            gate: None,
        };
        let summary = runner.run_cool(&cooldown).unwrap();
        assert_eq!(summary.comparisons[0].pair_ratios, [1.0; 4]);
        assert!(matches!(runner.run_cool(&cooldown), Err(Error::OutputNotEmpty(_))));
        fs::remove_dir_all(&out).unwrap();
    }
}
