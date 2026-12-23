use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    cf::{cf_dict_entries, cf_number_i64},
    iokit::Service,
    telemetry::{
        Error, Memory,
        clocks::ClockTables,
        cpu::CpuCluster,
        ioreport::{Channel, ChannelValue, StateEntry},
        neural_engine::NeuralEngine,
        residency::{
            PStateSample, highest_duty_state, summarize_bandwidth, summarize_cltm, summarize_mem_latency,
            summarize_p_states, summarize_pmu_throttle, summarize_ppm_budget, to_p_states,
        },
        smc::SmcSnapshot,
        thermal_state::ThermalState,
    },
};

/// Channel groups that [`TelemetryDelta`] decodes. A chip has either `PMP0` or `PMP`.
pub const GROUPS: [&str; 5] = ["Energy Model", "GPU Stats", "CPU Stats", "PMP0", "PMP"];
const GPU_ENERGY: &str = "GPU Energy";
const GPU_STATES: [&str; 6] = ["GPUPH", "AFRSTATE", "PWRCTRL", "GPU_CLTM", "PMU_RC", "GPU_PPM"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IoAcceleratorStats {
    pub device_utilization_pct: Option<u64>,
    pub in_use_system_memory_bytes: Option<u64>,
    pub alloc_system_memory_bytes: Option<u64>,
    pub renderer_utilization_pct: Option<u64>,
    pub tiler_utilization_pct: Option<u64>,
}

/// What the whole machine did between two samples. A field is `None` when the chip does not report it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryDelta {
    pub duration_ms: f64,
    pub thermal_state: ThermalState,
    pub ioaccel: IoAcceleratorStats,
    pub gpu_active_pct: Option<f64>,
    pub gpu_freq_mhz: Option<f64>,
    pub gpu_energy_mj: Option<f64>,
    pub gpu_power_w: Option<f64>,
    pub afr_freq_mhz: Option<f64>,
    pub pwrctrl_state: Option<String>,
    /// `None` when the chip does not report `GPU_CLTM`.
    pub cltm_throttled: Option<bool>,
    pub pmu_throttle_reason: Option<String>,
    pub ppm_budget_pct: Option<f64>,
    pub dram_read_gbs: Option<f64>,
    pub dram_write_gbs: Option<f64>,
    pub dram_total_gbs: Option<f64>,
    pub dram_peak_bucket_gbs: Option<f64>,
    pub fabric_total_gbs: Option<f64>,
    pub agx_mem_latency_cycles: Option<f64>,
    #[serde(flatten)]
    pub smc: SmcSnapshot,
    pub p_states: Vec<PStateSample>,
    pub cpu: Vec<CpuCluster>,
    pub neural_engine: Option<NeuralEngine>,
    pub memory: Option<Memory>,
}

impl TelemetryDelta {
    pub fn is_source(
        group: &str,
        subgroup: &str,
        name: &str,
    ) -> bool {
        match (group, subgroup) {
            ("Energy Model", _) => name == GPU_ENERGY,
            ("GPU Stats", _) => GPU_STATES.contains(&name),
            ("PMP0" | "PMP", "DCS BW") => name.starts_with("AMCC") || NeuralEngine::is_source(name),
            ("PMP0" | "PMP", "AFR BW") => name == "AMCC RD+WR",
            ("PMP0" | "PMP", "AGX") => name == "Mem Latency",
            ("PMP0" | "PMP", "Energy") => true,
            _ => CpuCluster::is_source(group, subgroup),
        }
    }

    pub fn from_channels(
        channels: &[Channel],
        clocks: &ClockTables,
        elapsed: Duration,
        smc: SmcSnapshot,
        memory: Option<Memory>,
    ) -> Result<Self, Error> {
        let gpu = |name| states(channels, None, name);
        let bandwidth = |subgroup, name| summarize_bandwidth(states(channels, Some(subgroup), name));
        let p_states = to_p_states(gpu("GPUPH"), &clocks.gpu);
        let (gpu_active_pct, gpu_freq_mhz) = summarize_p_states(&p_states);
        let (_, afr_freq_mhz) = summarize_p_states(&to_p_states(gpu("AFRSTATE"), &clocks.fabric));
        let gpu_energy_mj = channels.iter().filter(|channel| channel.name == GPU_ENERGY).find_map(energy_mj);
        let (dram_total_gbs, dram_peak_bucket_gbs) = bandwidth("DCS BW", "AMCC RD+WR");
        Ok(Self {
            duration_ms: elapsed.as_secs_f64() * 1e3,
            thermal_state: ThermalState::read(),
            ioaccel: IoAcceleratorStats::read()?,
            gpu_active_pct,
            gpu_freq_mhz,
            gpu_energy_mj,
            gpu_power_w: gpu_energy_mj.map(|energy| energy * 1e-3 / elapsed.as_secs_f64().max(1e-6)),
            afr_freq_mhz,
            pwrctrl_state: highest_duty_state(gpu("PWRCTRL")),
            cltm_throttled: summarize_cltm(gpu("GPU_CLTM")),
            pmu_throttle_reason: summarize_pmu_throttle(gpu("PMU_RC")),
            ppm_budget_pct: summarize_ppm_budget(gpu("GPU_PPM")),
            dram_read_gbs: bandwidth("DCS BW", "AMCC RD").0,
            dram_write_gbs: bandwidth("DCS BW", "AMCC WR").0,
            dram_total_gbs,
            dram_peak_bucket_gbs,
            fabric_total_gbs: bandwidth("AFR BW", "AMCC RD+WR").0,
            agx_mem_latency_cycles: summarize_mem_latency(states(channels, Some("AGX"), "Mem Latency")),
            smc,
            p_states,
            cpu: CpuCluster::from_channels(channels, clocks),
            neural_engine: NeuralEngine::from_channels(channels),
            memory,
        })
    }

    pub fn is_gpu_idle(&self) -> bool {
        if self.dram_total_gbs.is_some_and(|bw| bw > 18.0) {
            return false;
        }
        let classic_idle = self.ioaccel.device_utilization_pct.is_some_and(|u| u <= 25)
            && self.gpu_active_pct.is_none_or(|a| a <= 25.0);
        if classic_idle {
            return true;
        }
        let Some(power_w) = self.gpu_power_w else {
            return false;
        };
        let Some(freq_mhz) = self.gpu_freq_mhz else {
            return false;
        };
        let peak_mhz = self.p_states.iter().filter_map(|s| s.mhz).fold(0.0f64, f64::max);
        let scaled_active = if peak_mhz > 0.0 {
            self.gpu_active_pct.unwrap_or(0.0) * (freq_mhz / peak_mhz)
        } else {
            return false;
        };
        power_w <= 1.25 && freq_mhz <= 500.0 && scaled_active <= 14.0
    }

    /// Whether a benchmark may start: no thermal pressure, an idle GPU and, with a limit, a known and low enough
    /// GPU temperature.
    pub fn is_ready(
        &self,
        max_gpu_temp: Option<f64>,
    ) -> bool {
        self.unready_reasons(max_gpu_temp).is_empty()
    }

    pub fn unready_reasons(
        &self,
        max_gpu_temp: Option<f64>,
    ) -> Vec<String> {
        let mut reasons = Vec::new();
        if self.thermal_state != ThermalState::Nominal {
            reasons.push(format!("thermal={:?}", self.thermal_state));
        }
        if !self.is_gpu_idle() {
            let show = |value: Option<f64>| value.map_or_else(|| "n/a".to_owned(), |value| format!("{value:.1}"));
            reasons.push(format!(
                "gpu_busy (util={}% active={}% {} MHz {} W, dram {} GB/s)",
                self.ioaccel.device_utilization_pct.map_or_else(|| "n/a".to_owned(), |pct| pct.to_string()),
                show(self.gpu_active_pct),
                show(self.gpu_freq_mhz),
                show(self.gpu_power_w),
                show(self.dram_total_gbs),
            ));
        }
        if self.cltm_throttled == Some(true) {
            reasons.push("cltm_throttled".to_owned());
        }
        if let Some(cap) = max_gpu_temp {
            match self.smc.gpu_temp_c {
                Some(temp) if temp <= cap => {},
                Some(temp) => reasons.push(format!("gpu_temp={temp:.1}C > {cap:.1}C")),
                None => reasons.push("gpu_temp=unavailable".to_owned()),
            }
        }
        reasons
    }
}

impl IoAcceleratorStats {
    fn read() -> Result<Self, Error> {
        let services = Service::matching(c"IOAccelerator").map_err(|status| Error::IoKit {
            query: "IOServiceGetMatchingServices(IOAccelerator)",
            status,
        })?;
        let mut stats = Self::default();
        for properties in services.iter().filter_map(|service| service.property("PerformanceStatistics")) {
            for (key, value) in cf_dict_entries(properties.as_ptr()) {
                let value = cf_number_i64(value).and_then(|value| u64::try_from(value).ok());
                match key.as_str() {
                    "Device Utilization %" => stats.device_utilization_pct = value,
                    "In use system memory" => stats.in_use_system_memory_bytes = value,
                    "Alloc system memory" => stats.alloc_system_memory_bytes = value,
                    "Renderer Utilization %" => stats.renderer_utilization_pct = value,
                    "Tiler Utilization %" => stats.tiler_utilization_pct = value,
                    _ => {},
                }
            }
            if stats.device_utilization_pct.is_some() {
                break;
            }
        }
        Ok(stats)
    }
}

fn states<'a>(
    channels: &'a [Channel],
    subgroup: Option<&str>,
    name: &str,
) -> &'a [StateEntry] {
    channels
        .iter()
        .find(|channel| channel.name == name && subgroup.is_none_or(|subgroup| channel.subgroup == subgroup))
        .map_or(&[], Channel::states)
}

fn energy_mj(channel: &Channel) -> Option<f64> {
    let ChannelValue::Integer(raw) = channel.value else {
        return None;
    };
    let mj_per_unit = match channel.unit.as_str() {
        "nJ" => 1e-6,
        "uJ" => 1e-3,
        "mJ" => 1.0,
        "J" => 1e3,
        _ => return None,
    };
    Some(raw as f64 * mj_per_unit)
}

#[cfg(test)]
mod tests {
    use crate::telemetry::{
        delta::{IoAcceleratorStats, TelemetryDelta, energy_mj},
        ioreport::{Channel, ChannelValue},
        residency::PStateSample,
        smc::SmcSnapshot,
        thermal_state::ThermalState,
    };

    #[test]
    fn converts_known_energy_units_only() {
        let energy = |raw, unit: &str| {
            energy_mj(&Channel {
                group: "Energy Model".to_owned(),
                subgroup: String::new(),
                name: "GPU Energy".to_owned(),
                unit: unit.to_owned(),
                value: ChannelValue::Integer(raw),
            })
        };
        assert_eq!(energy(2_500_000, "nJ"), Some(2.5));
        assert_eq!(energy(25, "mJ"), Some(25.0));
        assert_eq!(energy(2, "J"), Some(2000.0));
        assert_eq!(energy(2, "furlong"), None);
    }

    #[test]
    fn distinguishes_promotion_p1_idle_from_compute_load() {
        let p_states = vec![
            PStateSample {
                state: "P1".to_owned(),
                duty_pct: 56.4,
                residency: 3874,
                mhz: Some(338.0),
            },
            PStateSample {
                state: "P13".to_owned(),
                duty_pct: 0.0,
                residency: 0,
                mhz: Some(1620.0),
            },
        ];
        let promotion_idle = TelemetryDelta {
            duration_ms: 300.0,
            thermal_state: ThermalState::Nominal,
            ioaccel: IoAcceleratorStats {
                device_utilization_pct: Some(45),
                in_use_system_memory_bytes: None,
                alloc_system_memory_bytes: None,
                renderer_utilization_pct: Some(44),
                tiler_utilization_pct: Some(37),
            },
            gpu_active_pct: Some(56.4),
            gpu_freq_mhz: Some(338.0),
            gpu_energy_mj: Some(195.0),
            gpu_power_w: Some(0.65),
            afr_freq_mhz: Some(1620.0),
            pwrctrl_state: Some("PERF".to_owned()),
            cltm_throttled: Some(false),
            pmu_throttle_reason: None,
            ppm_budget_pct: Some(84.5),
            dram_read_gbs: None,
            dram_write_gbs: None,
            dram_total_gbs: None,
            dram_peak_bucket_gbs: None,
            fabric_total_gbs: None,
            agx_mem_latency_cycles: None,
            smc: SmcSnapshot {
                gpu_temp_c: Some(67.2),
                ..SmcSnapshot::default()
            },
            p_states: p_states.clone(),
            cpu: Vec::new(),
            neural_engine: None,
            memory: None,
        };
        assert!(promotion_idle.is_gpu_idle());
        assert!(promotion_idle.is_ready(Some(72.0)));
        assert!(!promotion_idle.is_ready(Some(62.0)));

        let no_sensor = TelemetryDelta {
            smc: SmcSnapshot::default(),
            cltm_throttled: None,
            ..promotion_idle.clone()
        };
        assert!(no_sensor.is_ready(None));
        assert!(!no_sensor.is_ready(Some(72.0)));

        let heavy_compositing_or_video = TelemetryDelta {
            gpu_active_pct: Some(75.0),
            gpu_freq_mhz: Some(338.0),
            gpu_power_w: Some(1.8),
            dram_total_gbs: Some(30.0),
            p_states: p_states.clone(),
            ..promotion_idle.clone()
        };
        assert!(!heavy_compositing_or_video.is_gpu_idle());
        assert!(!heavy_compositing_or_video.is_ready(Some(72.0)));

        let compute_load = TelemetryDelta {
            ioaccel: IoAcceleratorStats {
                device_utilization_pct: Some(45),
                ..promotion_idle.ioaccel.clone()
            },
            gpu_active_pct: Some(45.0),
            gpu_freq_mhz: Some(1470.0),
            gpu_power_w: Some(25.0),
            p_states,
            ..promotion_idle
        };
        assert!(!compute_load.is_gpu_idle());
        assert!(!compute_load.is_ready(Some(72.0)));
    }
}
