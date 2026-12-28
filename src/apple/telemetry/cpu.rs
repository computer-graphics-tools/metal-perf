use serde::{Deserialize, Serialize};

use crate::apple::telemetry::{
    clocks::ClockTables,
    ioreport::{Channel, StateEntry},
    residency::summarize_watts,
};

const CLUSTER_STATES: &str = "CPU Complex Performance States";
const CORE_STATES: &str = "CPU Core Performance States";

/// One CPU cluster over the sampling window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuCluster {
    pub name: String,
    pub active_pct: Option<f64>,
    /// Mean clock while active. `None` when idle or when the chip's clock table does not match.
    pub mhz: Option<f64>,
    /// Mean power from a histogram with buckets of 2 W or more.
    pub power_w: Option<f64>,
    pub cores: Vec<CpuCore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuCore {
    pub name: String,
    pub active_pct: Option<f64>,
    pub mhz: Option<f64>,
}

impl CpuCluster {
    pub fn is_source(
        group: &str,
        subgroup: &str,
    ) -> bool {
        group == "CPU Stats" && matches!(subgroup, CLUSTER_STATES | CORE_STATES)
    }

    pub fn from_channels(
        channels: &[Channel],
        clocks: &ClockTables,
    ) -> Vec<Self> {
        let named = |subgroup: &'static str| channels.iter().filter(move |channel| channel.subgroup == subgroup);
        let mut clusters: Vec<Self> = named(CLUSTER_STATES)
            .filter(|channel| is_cluster(&channel.name))
            .map(|channel| {
                let (active_pct, mhz) = summarize_states(channel, clocks);
                // The power histograms call the PCPU cluster PACC and MCPU0 MACC0.
                let power_name = channel.name.replace("CPU", "ACC");
                Self {
                    name: channel.name.clone(),
                    active_pct,
                    mhz,
                    power_w: named("Energy")
                        .find(|power| power.name == power_name)
                        .and_then(|power| summarize_watts(power.states())),
                    cores: Vec::new(),
                }
            })
            .collect();
        clusters.sort_by(|left, right| left.name.cmp(&right.name));
        for channel in named(CORE_STATES) {
            let owner = clusters
                .iter_mut()
                .filter(|cluster| channel.name.len() > cluster.name.len() && channel.name.starts_with(&cluster.name))
                .max_by_key(|cluster| cluster.name.len());
            if let Some(cluster) = owner {
                let (active_pct, mhz) = summarize_states(channel, clocks);
                cluster.cores.push(CpuCore {
                    name: channel.name.clone(),
                    active_pct,
                    mhz,
                });
            }
        }
        clusters
    }
}

/// `PCPU` up to M5 and `PACC0` on M6, but not the power-manager channels `PCPM` and `PACC0_CPM`.
fn is_cluster(name: &str) -> bool {
    !name.contains("CPM") && (name.contains("CPU") || name.contains("ACC"))
}

/// Active share and mean active clock from states named `DOWN`, `IDLE`, then `V0P19` (slowest) to `V19P0`.
fn summarize_states(
    channel: &Channel,
    clocks: &ClockTables,
) -> (Option<f64>, Option<f64>) {
    let states = channel.states();
    let total: u64 = states.iter().map(|state| state.residency).sum();
    if total == 0 {
        return (None, None);
    }
    let running: Vec<&StateEntry> = states.iter().filter(|state| state.name.starts_with('V')).collect();
    let active: u64 = running.iter().map(|state| state.residency).sum();
    let table = clocks.cpu(&channel.name, running.len());
    let mhz = table.filter(|_| active > 0).map(|table| {
        running.iter().zip(table).map(|(state, mhz)| state.residency as f64 * mhz).sum::<f64>() / active as f64
    });
    (Some(100.0 * active as f64 / total as f64), mhz)
}

#[cfg(test)]
mod tests {
    use crate::apple::telemetry::{
        clocks::ClockTables,
        cpu::CpuCluster,
        ioreport::{Channel, ChannelValue, StateEntry},
    };

    fn channel(
        subgroup: &str,
        name: &str,
        states: &[(&str, u64)],
    ) -> Channel {
        Channel {
            group: "CPU Stats".to_owned(),
            subgroup: subgroup.to_owned(),
            name: name.to_owned(),
            unit: String::new(),
            value: ChannelValue::States(
                states
                    .iter()
                    .map(|&(name, residency)| StateEntry {
                        name: name.to_owned(),
                        residency,
                        duty_pct: None,
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn groups_cores_and_resolves_clocks() {
        let busy = [("DOWN", 0), ("IDLE", 50), ("V0P1", 25), ("V1P0", 25)];
        let channels = [
            channel("CPU Complex Performance States", "PCPU", &busy),
            channel("CPU Complex Performance States", "PCPM", &busy),
            channel("CPU Complex Performance States", "MCPU0", &[("DOWN", 10), ("IDLE", 0), ("V0P0", 0)]),
            channel("CPU Core Performance States", "PCPU0", &busy),
            channel("CPU Core Performance States", "MCPU01", &[("DOWN", 0), ("IDLE", 0), ("V0P0", 0)]),
            channel("Energy", "PACC", &[("2W", 1), ("4W", 1)]),
        ];
        let clocks = ClockTables::with_cpu(vec![('P', vec![1000.0, 3000.0])]);
        let clusters = CpuCluster::from_channels(&channels, &clocks);
        let names: Vec<_> = clusters.iter().map(|cluster| cluster.name.as_str()).collect();
        assert_eq!(names, ["MCPU0", "PCPU"]);
        assert_eq!((clusters[0].active_pct, clusters[0].mhz, clusters[0].power_w), (Some(0.0), None, None));
        assert_eq!((clusters[0].cores[0].name.as_str(), clusters[0].cores[0].active_pct), ("MCPU01", None));
        assert_eq!((clusters[1].active_pct, clusters[1].mhz), (Some(50.0), Some(2000.0)));
        assert_eq!(clusters[1].power_w, Some(2.0));
        assert_eq!(clusters[1].cores.len(), 1);
    }

    #[test]
    fn reads_clusters_named_after_their_complex() {
        let busy = [("IDLE", 50), ("V0P1", 25), ("V1P0", 25)];
        let channels = [
            channel("CPU Complex Performance States", "PACC0", &busy),
            channel("CPU Complex Performance States", "PACC0_CPM", &busy),
            channel("CPU Complex Performance States", "PACC0_CPM_IDLE", &busy),
            channel("CPU Core Performance States", "PACC0_PCPU0", &busy),
            channel("CPU Core Performance States", "PACC0_MCPU2", &busy),
        ];
        let clocks = ClockTables::with_cpu(vec![('P', vec![1000.0, 3000.0])]);
        let clusters = CpuCluster::from_channels(&channels, &clocks);
        assert_eq!(clusters.len(), 1);
        assert_eq!((clusters[0].active_pct, clusters[0].mhz), (Some(50.0), Some(2000.0)));
        assert_eq!(clusters[0].cores.len(), 2);
    }
}
