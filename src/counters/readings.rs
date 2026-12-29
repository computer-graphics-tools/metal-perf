#[cfg(not(target_os = "android"))]
use std::path::Path;
use std::{
    process::{Command, ExitStatus},
    time::Duration,
};

use serde::Serialize;

use crate::counters::Error;
#[cfg(not(target_os = "android"))]
use crate::counters::nvidia;
#[cfg(target_os = "android")]
use crate::counters::{Source, adreno, known, perfetto};

/// One counter over all samples.
#[derive(Debug, Clone, Default, Serialize)]
pub struct CounterReading {
    pub name: String,
    pub unit: String,
    pub samples: usize,
    pub sum: f64,
    pub max: f64,
}

impl CounterReading {
    pub fn new(
        name: &str,
        unit: &str,
    ) -> Self {
        Self {
            name: name.to_owned(),
            unit: unit.to_owned(),
            ..Self::default()
        }
    }

    pub fn add(
        &mut self,
        value: f64,
    ) {
        self.max = if self.samples == 0 {
            value
        } else {
            self.max.max(value)
        };
        self.samples += 1;
        self.sum += value;
    }

    /// `None` when the GPU gave no sample, for example because the unit did nothing.
    pub fn mean(&self) -> Option<f64> {
        (self.samples > 0).then_some(self.sum / self.samples as f64)
    }
}

#[derive(Debug)]
pub struct CounterRun {
    pub status: ExitStatus,
    /// How often the command ran. NVIDIA GPUs cannot count everything at once.
    pub runs: usize,
    /// Time that the samples cover, over all runs.
    pub sampled: Duration,
    pub counters: Vec<CounterReading>,
}

/// Runs `command` and reads the counters called `names` every `interval` meanwhile. They count what every program does on
/// the GPU. The command runs again for counters that do not fit into one pass, until it fails or all are read. `cupti` is the folder with CUPTI if it is not the CUDA toolkit's own.
#[cfg(not(target_os = "android"))]
pub fn run(
    names: &[String],
    interval: Duration,
    command: &mut Command,
    cupti: Option<&Path>,
) -> Result<CounterRun, Error> {
    nvidia::run(names, interval, command, cupti)
}

/// Runs `command` and reads the counters called `names` every `interval` meanwhile. They count what every program does on
/// the GPU.
#[cfg(target_os = "android")]
pub fn run(
    names: &[String],
    interval: Duration,
    command: &mut Command,
) -> Result<CounterRun, Error> {
    let (_, all) = known()?;
    let counters = names
        .iter()
        .map(|name| {
            let known = all.iter().find(|known| known.name == name);
            known.cloned().ok_or_else(|| Error::UnknownCounter(name.clone()))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if counters.iter().all(|counter| counter.source == Source::Raw) {
        adreno::run(&counters, interval, command)
    } else if counters.iter().all(|counter| counter.source == Source::Driver) {
        perfetto::run(&counters, interval, command)
    } else {
        Err(Error::MixedSources)
    }
}
