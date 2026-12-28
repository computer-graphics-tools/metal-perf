use std::{
    thread,
    time::{Duration, Instant},
};

use crate::apple::telemetry::{
    Error, Memory, TelemetryDelta,
    clocks::ClockTables,
    delta::GROUPS,
    ioreport::{IoReport, Snapshot},
    smc::SmcClient,
};

const RETRY_INTERVAL: Duration = Duration::from_millis(500);
const SHORTEST_WINDOW: Duration = Duration::from_millis(10);

/// Reads every telemetry source of this machine. Needs no privileges.
pub struct Sampler {
    reports: IoReport,
    sensors: Option<SmcClient>,
    clocks: ClockTables,
}

/// The start of a measurement, from [`Sampler::start`].
pub struct Window {
    started: Instant,
    snapshot: Snapshot,
    memory: Option<Memory>,
}

impl Sampler {
    pub fn open() -> Result<Self, Error> {
        Ok(Self {
            reports: IoReport::open(&GROUPS)?,
            sensors: SmcClient::open(),
            clocks: ClockTables::read(),
        })
    }

    pub fn start(&self) -> Result<Window, Error> {
        Ok(Window {
            memory: Memory::read(),
            snapshot: self.reports.sample()?,
            started: Instant::now(),
        })
    }

    pub fn finish(
        &mut self,
        window: &Window,
    ) -> Result<TelemetryDelta, Error> {
        let elapsed = window.started.elapsed();
        let after = self.reports.sample()?;
        let sensors = self.sensors.as_mut().map(SmcClient::sample).unwrap_or_default();
        let memory = Memory::read().zip(window.memory.as_ref()).map(|(after, before)| after.since(before));
        let channels = self.reports.delta(&window.snapshot, &after, TelemetryDelta::is_source)?;
        TelemetryDelta::from_channels(&channels, &self.clocks, elapsed, sensors, memory)
    }

    pub fn sample(
        &mut self,
        length: Duration,
    ) -> Result<TelemetryDelta, Error> {
        let window = self.start()?;
        thread::sleep(length.max(SHORTEST_WINDOW));
        self.finish(&window)
    }

    /// From [`SmcSnapshot::gpu_or_die_temp_c`](crate::apple::telemetry::SmcSnapshot::gpu_or_die_temp_c).
    pub fn gpu_temp_c(&mut self) -> Option<f64> {
        self.sensors.as_mut()?.sample().gpu_or_die_temp_c()
    }

    /// Samples until [`TelemetryDelta::is_ready`], or fails after `timeout` with the reasons.
    pub fn wait_until_ready(
        &mut self,
        length: Duration,
        max_gpu_temp: Option<f64>,
        timeout: Duration,
    ) -> Result<TelemetryDelta, Error> {
        let deadline = Instant::now() + timeout;
        loop {
            let telemetry = self.sample(length)?;
            let reasons = telemetry.unready_reasons(max_gpu_temp);
            if reasons.is_empty() {
                return Ok(telemetry);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::CooldownTimeout {
                    timeout_s: timeout.as_secs(),
                    reason: reasons.join(", "),
                });
            }
            thread::sleep(RETRY_INTERVAL.min(remaining));
        }
    }
}
