//! Summaries of IOReport state residencies.

use serde::{Deserialize, Serialize};

use crate::apple::telemetry::ioreport::StateEntry;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PStateSample {
    pub state: String,
    pub duty_pct: f64,
    pub residency: u64,
    pub mhz: Option<f64>,
}

fn resolve_state_mhz(
    state: &str,
    dvfs_mhz: &[f64],
) -> Option<f64> {
    if let Some(explicit) = parse_state_mhz(state) {
        return Some(explicit);
    }
    let upper = state.to_ascii_uppercase();
    if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
        return None;
    }
    let rest = upper.strip_prefix('P')?;
    let index = rest.parse::<usize>().ok()?;
    let slot = if dvfs_mhz.first().copied() == Some(0.0) {
        index
    } else {
        index.checked_sub(1)?
    };
    dvfs_mhz.get(slot).copied().filter(|&mhz| mhz > 0.0)
}

fn parse_state_mhz(state: &str) -> Option<f64> {
    let upper = state.to_ascii_uppercase();
    if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
        return None;
    }
    let idx = upper.find("MHZ")?;
    let digits_end = upper[..idx].trim_end();
    let start = digits_end.rfind(|ch: char| !ch.is_ascii_digit() && ch != '.').map(|pos| pos + 1).unwrap_or(0);
    digits_end[start..].parse::<f64>().ok()
}

pub fn summarize_p_states(states: &[PStateSample]) -> (Option<f64>, Option<f64>) {
    if states.is_empty() {
        return (None, None);
    }
    let mut idle_pct = 0.0;
    let mut active_pct = 0.0;
    let mut weighted_mhz_sum = 0.0;
    let mut weighted_duty_sum = 0.0;
    for s in states {
        let upper = s.state.to_ascii_uppercase();
        if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
            idle_pct += s.duty_pct;
        } else {
            active_pct += s.duty_pct;
            if let Some(mhz) = s.mhz {
                weighted_mhz_sum += mhz * s.duty_pct;
                weighted_duty_sum += s.duty_pct;
            }
        }
    }
    let computed_active = if active_pct > 0.0 {
        active_pct
    } else {
        (100.0 - idle_pct).clamp(0.0, 100.0)
    };
    let mean_mhz = (weighted_duty_sum > 0.0).then_some(weighted_mhz_sum / weighted_duty_sum);
    (Some(computed_active), mean_mhz)
}

pub fn to_p_states(
    entries: &[StateEntry],
    dvfs_mhz: &[f64],
) -> Vec<PStateSample> {
    entries
        .iter()
        .filter_map(|entry| {
            let duty_pct = entry.duty_pct?;
            Some(PStateSample {
                state: entry.name.clone(),
                duty_pct,
                residency: entry.residency,
                mhz: resolve_state_mhz(&entry.name, dvfs_mhz),
            })
        })
        .collect()
}

pub fn highest_duty_state(entries: &[StateEntry]) -> Option<String> {
    entries
        .iter()
        .filter_map(|entry| entry.duty_pct.filter(|&duty| duty > 0.0).map(|duty| (duty, &entry.name)))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name.clone())
}

pub fn summarize_cltm(entries: &[StateEntry]) -> Option<bool> {
    entries.iter().any(|entry| entry.duty_pct.is_some()).then(|| {
        entries.iter().any(|entry| {
            !matches!(entry.name.trim(), "OFF" | "NO_CLTM") && entry.duty_pct.is_some_and(|duty| duty > 1.0)
        })
    })
}

pub fn summarize_pmu_throttle(entries: &[StateEntry]) -> Option<String> {
    entries
        .iter()
        .filter(|entry| entry.name.trim() != "NONE")
        .filter_map(|entry| entry.duty_pct.filter(|&duty| duty > 1.0).map(|duty| (duty, &entry.name)))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name.clone())
}

pub fn summarize_ppm_budget(entries: &[StateEntry]) -> Option<f64> {
    let mut weighted_sum = 0.0;
    let mut total_duty = 0.0;
    for entry in entries {
        let Some(duty) = entry.duty_pct else {
            continue;
        };
        let Some(midpoint) = parse_ppm_bucket_midpoint(&entry.name) else {
            continue;
        };
        weighted_sum += midpoint * duty;
        total_duty += duty;
    }
    (total_duty > 0.0).then_some(weighted_sum / total_duty)
}

fn parse_ppm_bucket_midpoint(name: &str) -> Option<f64> {
    let trimmed = name.trim().strip_suffix('%')?;
    if let Some((lo, hi)) = trimmed.split_once('-') {
        let lo_val = lo.trim().parse::<f64>().ok()?;
        let hi_val = hi.trim().parse::<f64>().ok()?;
        return Some((lo_val + hi_val) / 2.0);
    }
    trimmed.trim().parse::<f64>().ok()
}

/// Time-weighted mean and highest reached bucket, in GB/s. Bucket names give upper bounds.
pub fn summarize_bandwidth(entries: &[StateEntry]) -> (Option<f64>, Option<f64>) {
    let mut total_residency = 0u64;
    let mut weighted_sum = 0.0;
    let mut peak_gbs = 0.0f64;
    let mut previous_upper = None;

    for entry in entries {
        let Some(upper) = parse_suffix_f64(&entry.name, "GB/s") else {
            continue;
        };
        if !upper.is_finite() || upper < 0.0 || previous_upper.is_some_and(|lower| lower >= upper) {
            return (None, None);
        }
        total_residency += entry.residency;
        // The lowest bucket includes idle time. The remaining bounds vary by chip.
        if let Some(lower) = previous_upper.replace(upper)
            && entry.residency > 0
        {
            weighted_sum += (lower + upper) * 0.5 * entry.residency as f64;
            peak_gbs = upper;
        }
    }

    if total_residency == 0 {
        return (None, None);
    }
    (Some(weighted_sum / total_residency as f64), Some(peak_gbs))
}

/// Time-weighted mean power. Unlike traffic, power is never zero, so the lowest bucket counts as its midpoint.
pub fn summarize_watts(entries: &[StateEntry]) -> Option<f64> {
    let mut lower = 0.0;
    let mut weighted_sum = 0.0;
    let mut total_residency = 0u64;
    for entry in entries {
        let upper = parse_suffix_f64(&entry.name, "W")?;
        weighted_sum += (lower + upper) * 0.5 * entry.residency as f64;
        total_residency += entry.residency;
        lower = upper;
    }
    (total_residency > 0).then_some(weighted_sum / total_residency as f64)
}

pub fn summarize_mem_latency(entries: &[StateEntry]) -> Option<f64> {
    let mut total_residency = 0u64;
    let mut weighted_sum = 0.0;
    for entry in entries {
        let Some(upper) = parse_suffix_f64(&entry.name, "Cyc") else {
            continue;
        };
        total_residency += entry.residency;
        weighted_sum += (upper - 32.0) * (entry.residency as f64);
    }
    (total_residency > 0).then_some(weighted_sum / total_residency as f64)
}

fn parse_suffix_f64(
    text: &str,
    suffix: &str,
) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.len() <= suffix.len() {
        return None;
    }
    let split = trimmed.len() - suffix.len();
    if !trimmed[split..].eq_ignore_ascii_case(suffix) {
        return None;
    }
    trimmed[..split].trim().parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use crate::apple::telemetry::{
        ioreport::StateEntry,
        residency::{
            PStateSample, parse_state_mhz, resolve_state_mhz, summarize_bandwidth, summarize_cltm,
            summarize_mem_latency, summarize_p_states, summarize_pmu_throttle, summarize_ppm_budget,
        },
    };

    #[test]
    fn resolves_states_with_and_without_an_off_entry() {
        let gpu = [0.0, 338.0, 1620.0];
        assert_eq!(resolve_state_mhz("OFF", &gpu), None);
        assert_eq!(resolve_state_mhz("P0", &gpu), None);
        assert_eq!(resolve_state_mhz("P2", &gpu), Some(1620.0));
        assert_eq!(resolve_state_mhz("P2", &[338.0, 486.0]), Some(486.0));
    }

    #[test]
    fn computes_active_residency_and_weighted_mhz() {
        let states = [
            PStateSample {
                state: "OFF".to_owned(),
                duty_pct: 60.0,
                residency: 600,
                mhz: None,
            },
            PStateSample {
                state: "500MHz".to_owned(),
                duty_pct: 10.0,
                residency: 100,
                mhz: parse_state_mhz("500MHz"),
            },
            PStateSample {
                state: "1500MHz".to_owned(),
                duty_pct: 30.0,
                residency: 300,
                mhz: parse_state_mhz("1500MHz"),
            },
        ];
        let (active, freq) = summarize_p_states(&states);
        assert!((active.unwrap_or_default() - 40.0).abs() < 1e-6);
        assert!((freq.unwrap_or_default() - 1250.0).abs() < 1e-6);
    }

    #[test]
    fn computes_pmp_bandwidth_from_adjacent_bounds() {
        let bin = |upper: u32, residency| StateEntry {
            name: format!("{upper:4}GB/s"),
            residency,
            duty_pct: None,
        };
        let wide = [bin(32, 500), bin(64, 300), bin(544, 0), bin(576, 200)];
        let narrow = [bin(4, 500), bin(8, 300), bin(12, 200)];
        assert_eq!(summarize_bandwidth(&wide), (Some(126.4), Some(576.0)));
        assert_eq!(summarize_bandwidth(&narrow), (Some(3.8), Some(12.0)));
        assert_eq!(summarize_bandwidth(&[bin(32, 1000), bin(64, 0)]), (Some(0.0), Some(0.0)));
        assert_eq!(summarize_bandwidth(&[bin(4, 0), bin(8, 0)]), (None, None));
        assert_eq!(summarize_bandwidth(&[bin(8, 1), bin(4, 1)]), (None, None));
    }

    #[test]
    fn computes_agx_mem_latency_midpoint_weighted_average() {
        let entries = [
            StateEntry {
                name: "  64Cyc".to_owned(),
                residency: 0,
                duty_pct: Some(0.0),
            },
            StateEntry {
                name: " 128Cyc".to_owned(),
                residency: 100,
                duty_pct: Some(50.0),
            },
            StateEntry {
                name: " 192Cyc".to_owned(),
                residency: 100,
                duty_pct: Some(50.0),
            },
        ];
        let lat = summarize_mem_latency(&entries).unwrap();
        assert!((lat - 128.0).abs() < 1e-6);
    }

    #[test]
    fn detects_cltm_throttling_pmu_rc_and_ppm_budget() {
        let no_cltm = [
            StateEntry {
                name: "NO_CLTM".to_owned(),
                residency: 995,
                duty_pct: Some(99.5),
            },
            StateEntry {
                name: "P3".to_owned(),
                residency: 5,
                duty_pct: Some(0.5),
            },
        ];
        assert_eq!(summarize_cltm(&no_cltm), Some(false));
        assert_eq!(summarize_cltm(&[]), None);

        let throttled = [
            StateEntry {
                name: "NO_CLTM".to_owned(),
                residency: 900,
                duty_pct: Some(90.0),
            },
            StateEntry {
                name: "P4".to_owned(),
                residency: 100,
                duty_pct: Some(10.0),
            },
        ];
        assert_eq!(summarize_cltm(&throttled), Some(true));

        let pmu = [
            StateEntry {
                name: "NONE".to_owned(),
                residency: 800,
                duty_pct: Some(80.0),
            },
            StateEntry {
                name: "GPU0_TH".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
        ];
        assert_eq!(summarize_pmu_throttle(&pmu).as_deref(), Some("GPU0_TH"));

        let ppm = [
            StateEntry {
                name: "0-9%".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
            StateEntry {
                name: "90-99%".to_owned(),
                residency: 600,
                duty_pct: Some(60.0),
            },
            StateEntry {
                name: "100%".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
        ];
        let budget = summarize_ppm_budget(&ppm).unwrap();
        assert!((budget - 77.6).abs() < 1e-6);
    }
}
