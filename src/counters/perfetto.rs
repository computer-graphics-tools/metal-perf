use std::{
    collections::HashMap,
    fmt::Write,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    counters::{CounterReading, CounterRun, Error, KnownCounter},
    perfetto::{Value, fields, packets, record},
};

/// Publishes the driver's counters. Phones start it on demand; it stays until a restart where the system does not let the
/// shell stop it.
const PRODUCER: &str = "/system/bin/gpu_counter_producer";
const PRODUCER_START_UP: Duration = Duration::from_secs(1);

const GPU_COUNTER_EVENT: u64 = 52;
const COUNTER: u64 = 2;
const COUNTER_ID: u64 = 1;
const INT_VALUE: u64 = 2;
const DOUBLE_VALUE: u64 = 3;

fn start_producer() -> Result<(), Error> {
    let run = |program: &'static str, argument: Option<&str>| {
        Command::new(program)
            .args(argument)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|source| Error::System {
                program,
                source,
            })
    };
    if !run("pidof", Some("gpu_counter_producer"))?.success() {
        run(PRODUCER, None)?;
        thread::sleep(PRODUCER_START_UP);
    }
    Ok(())
}

fn config(
    counters: &[KnownCounter],
    interval: Duration,
) -> String {
    let mut config = format!(
        "buffers {{ size_kb: 65536 }}\ndata_sources {{ config {{ name: \"gpu.counters\" gpu_counter_config {{ counter_period_ns: {}",
        interval.as_nanos()
    );
    for counter in counters {
        write!(config, " counter_ids: {}", counter.id).expect("writing to a string cannot fail");
    }
    config + " } } }\n"
}

/// The number and value of one counter sample.
fn sample(counter: &[u8]) -> Option<(u64, f64)> {
    let (mut id, mut value) = (0, None);
    for (field, content) in fields(counter) {
        match (field, content) {
            (COUNTER_ID, Value::Number(number)) => id = number,
            (INT_VALUE, Value::Number(number)) => value = Some(number as i64 as f64),
            (DOUBLE_VALUE, Value::Number(bits)) => value = Some(f64::from_bits(bits)),
            _ => {},
        }
    }
    Some((id, value?))
}

fn timed(command: &mut Command) -> Result<(ExitStatus, Duration), Error> {
    let start = Instant::now();
    let status = command.status().map_err(Error::Command)?;
    Ok((status, start.elapsed()))
}

pub fn run(
    counters: &[KnownCounter],
    interval: Duration,
    command: &mut Command,
) -> Result<CounterRun, Error> {
    start_producer()?;
    let (trace, outcome) = record(&config(counters, interval), || timed(command))?;
    let (status, sampled) = outcome?;
    let mut readings: Vec<_> = counters.iter().map(|counter| CounterReading::new(counter.name, counter.unit)).collect();
    let positions: HashMap<_, _> = (0..).zip(counters).map(|(index, counter)| (u64::from(counter.id), index)).collect();
    let events = packets(&trace).flat_map(fields).filter(|(field, _)| *field == GPU_COUNTER_EVENT);
    for counter in events
        .filter_map(|(_, event)| event.bytes())
        .flat_map(fields)
        .filter(|(field, _)| *field == COUNTER)
        .filter_map(|(_, counter)| counter.bytes())
    {
        if let Some((id, value)) = sample(counter)
            && let Some(index) = positions.get(&id)
        {
            let index: usize = *index;
            readings[index].add(value);
        }
    }
    if readings.iter().all(|reading| reading.samples == 0) {
        return Err(Error::NoSamples);
    }
    Ok(CounterRun {
        status,
        runs: 1,
        sampled,
        counters: readings,
    })
}
