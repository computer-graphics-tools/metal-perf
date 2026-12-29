use std::{collections::BTreeMap, process::Command, thread, time::Duration};

use crate::{
    perfetto::{Value, fields, packets, record},
    telemetry::{Error, Sensor, Telemetry, hexagon},
};

const POWER_RAILS: u64 = 40;
const RAIL_DESCRIPTOR: u64 = 1;
const RAIL_ENERGY: u64 = 2;
/// Readings that the thermal service lists among the temperatures, by its number for their type.
const BATTERY_VOLTAGE: &str = "6";
const BATTERY_CURRENT: &str = "7";
const BATTERY_DRAIN: &str = "8";

/// The first and last energy reading of a rail.
#[derive(Default)]
struct Rail {
    name: String,
    readings: Vec<(u64, u64)>,
}

fn system(
    program: &'static str,
    arguments: &[&str],
) -> Result<String, Error> {
    let output = Command::new(program).args(arguments).output().map_err(|source| Error::System {
        service: program,
        source,
    })?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Phones run the CPU and the GPU at a fraction of their speed while the screen is off.
pub fn slowdowns() -> Result<Vec<String>, Error> {
    let awake = system("dumpsys", &["power"])?.lines().any(|line| line.trim() == "mWakefulness=Awake");
    Ok(if awake {
        Vec::new()
    } else {
        vec!["the screen is off, so the phone keeps its clocks low".to_owned()]
    })
}

/// The number after `key` in one line of a service's report.
fn value_of<'a>(
    line: &'a str,
    key: &str,
) -> Option<&'a str> {
    line.split_once(key)?.1.split([',', '}']).next()
}

fn thermal_readings() -> Result<Vec<Sensor>, Error> {
    let report = system("dumpsys", &["thermalservice"])?;
    let current = report.lines().skip_while(|line| !line.starts_with("Current temperatures from HAL")).skip(1);
    Ok(current
        .take_while(|line| line.trim_start().starts_with("Temperature{"))
        .filter_map(|line| {
            let (quantity, unit) = match value_of(line, "mType=")? {
                BATTERY_VOLTAGE => ("voltage", "V"),
                BATTERY_CURRENT => ("current", "A"),
                BATTERY_DRAIN => return None,
                _ => ("temperature", "°C"),
            };
            Some(Sensor {
                name: format!("{quantity} {}", value_of(line, "mName=")?),
                value: value_of(line, "mValue=")?.parse().ok()?,
                unit,
            })
        })
        .collect())
}

fn rails(window: Duration) -> Result<Vec<Sensor>, Error> {
    let config = "buffers { size_kb: 4096 }\ndata_sources { config { name: \"android.power\" android_power_config { \
                  battery_poll_ms: 250 collect_power_rails: true } } }\n";
    let (trace, ()) = record(config, || thread::sleep(window))?;
    let mut rails: BTreeMap<u64, Rail> = BTreeMap::new();
    for (kind, message) in packets(&trace)
        .flat_map(fields)
        .filter(|(field, _)| *field == POWER_RAILS)
        .filter_map(|(_, rails)| rails.bytes())
        .flat_map(fields)
    {
        let values: Vec<_> = message.bytes().into_iter().flat_map(fields).collect();
        let find = |number| values.iter().find(|(field, _)| *field == number).map(|(_, value)| *value);
        // Protobuf leaves out a zero.
        let rail = rails.entry(find(1).and_then(Value::number).unwrap_or(0)).or_default();
        match kind {
            RAIL_DESCRIPTOR => {
                rail.name = find(2).and_then(Value::bytes).map(String::from_utf8_lossy).unwrap_or_default().into_owned()
            },
            RAIL_ENERGY => {
                if let Some(time_ms) = find(2).and_then(Value::number) {
                    rail.readings.push((time_ms, find(3).and_then(Value::number).unwrap_or(0)));
                }
            },
            _ => {},
        }
    }
    Ok(rails
        .into_values()
        .filter_map(|rail| {
            let ((start_ms, start_uws), (end_ms, end_uws)) = (*rail.readings.first()?, *rail.readings.last()?);
            // A meter that stands still at zero is not connected.
            (end_ms > start_ms && end_uws > 0).then(|| Sensor {
                name: format!("power {}", rail.name),
                value: (end_uws - start_uws) as f64 / (end_ms - start_ms) as f64,
                unit: "mW",
            })
        })
        .collect())
}

/// Reads the sensors once and the energy meters over `window`.
pub fn sample(window: Duration) -> Result<Telemetry, Error> {
    let mut sensors = rails(window)?;
    sensors.extend(thermal_readings()?);
    sensors.extend(hexagon::capabilities());
    Ok(Telemetry {
        device: system("getprop", &["ro.product.model"])?,
        sensors,
        slowdowns: slowdowns()?,
    })
}
