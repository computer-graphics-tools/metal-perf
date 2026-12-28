use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::apple::telemetry::{delta::counted_gbs, ioreport::Channel, residency::summarize_bandwidth};

const DRAM_BANDWIDTH: &str = "DCS BW";
const WHOLE_CHIP: &str = "AMCC RD+WR";
const READ_BYTES: &str = "ANE DCS RD";
const WRITTEN_BYTES: &str = "ANE DCS WR";

/// Neural Engine activity seen from outside: whether it was powered and the DRAM traffic it caused.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeuralEngine {
    /// Share of the window in which the engine was powered. `None` on M1, which only counts bytes.
    pub powered_pct: Option<f64>,
    /// Mean over the whole window, including powered-off time.
    pub dram_read_gbs: f64,
    pub dram_write_gbs: f64,
}

impl NeuralEngine {
    pub fn is_source(name: &str) -> bool {
        name.starts_with("ANE") && !name.ends_with("RD+WR")
    }

    pub fn is_byte_counter(name: &str) -> bool {
        matches!(name, READ_BYTES | WRITTEN_BYTES)
    }

    /// `None` when the chip does not report Neural Engine traffic.
    pub fn from_channels(
        channels: &[Channel],
        elapsed: Duration,
    ) -> Option<Self> {
        if let Some((dram_read_gbs, dram_write_gbs)) =
            counted_gbs(channels, READ_BYTES, elapsed).zip(counted_gbs(channels, WRITTEN_BYTES, elapsed))
        {
            return Some(Self {
                powered_pct: None,
                dram_read_gbs,
                dram_write_gbs,
            });
        }
        let traffic = || channels.iter().filter(|channel| channel.subgroup == DRAM_BANDWIDTH);
        let ticks = |channel: &Channel| channel.states().iter().map(|state| state.residency).sum::<u64>() as f64;
        // The engine's histograms only advance while it is powered; the chip total always does.
        let window = traffic().find(|channel| channel.name == WHOLE_CHIP).map(ticks).filter(|&ticks| ticks > 0.0)?;
        let engine: Vec<&Channel> = traffic().filter(|channel| Self::is_source(&channel.name)).collect();
        let powered = engine.iter().map(|channel| ticks(channel) / window).reduce(f64::max)?.min(1.0);
        let mean = |direction| {
            engine
                .iter()
                .filter(|channel| channel.name.ends_with(direction))
                .filter_map(|channel| Some(summarize_bandwidth(channel.states()).0? * (ticks(channel) / window)))
                .fold(0.0, |total, bandwidth| total + bandwidth)
        };
        Some(Self {
            powered_pct: Some(powered * 100.0),
            dram_read_gbs: mean(" RD"),
            dram_write_gbs: mean(" WR"),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::apple::telemetry::{
        ioreport::{Channel, ChannelValue, StateEntry},
        neural_engine::NeuralEngine,
    };

    const WINDOW: Duration = Duration::from_secs(1);

    fn traffic(
        name: &str,
        idle: u64,
        busy: u64,
    ) -> Channel {
        let bucket = |name: &str, residency| StateEntry {
            name: name.to_owned(),
            residency,
            duty_pct: None,
        };
        Channel {
            group: "PMP0".to_owned(),
            subgroup: "DCS BW".to_owned(),
            name: name.to_owned(),
            unit: String::new(),
            value: ChannelValue::States(vec![bucket("2GB/s", idle), bucket("6GB/s", busy)]),
        }
    }

    #[test]
    fn scales_traffic_by_powered_time() {
        let engine = NeuralEngine::from_channels(
            &[
                traffic("AMCC RD+WR", 50, 50),
                traffic("ANE L0 RD", 0, 50),
                traffic("ANE L1 RD", 25, 25),
                traffic("ANE L0 WR", 50, 0),
            ],
            WINDOW,
        )
        .unwrap();
        assert_eq!((engine.powered_pct, engine.dram_read_gbs, engine.dram_write_gbs), (Some(50.0), 3.0, 0.0));

        let off = NeuralEngine::from_channels(&[traffic("AMCC RD+WR", 1, 0), traffic("ANE RD", 0, 0)], WINDOW).unwrap();
        assert_eq!((off.powered_pct, off.dram_read_gbs), (Some(0.0), 0.0));
        assert!(NeuralEngine::from_channels(&[traffic("AMCC RD+WR", 1, 0)], WINDOW).is_none());
    }
}
