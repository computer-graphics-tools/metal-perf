use serde::Serialize;

use crate::apple::profile::counter::CounterSeries;

const GIB_TO_GB: f64 = 1.073_741_824;

/// The first thing to try, as a hypothesis for an A/B run. Counters show correlation, not cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CausalAction {
    AliasedInspectDispatches,
    RooflineSaturatedReduceBytes,
    EliminateStackSpills,
    ReduceRegisterPressure,
    ReduceL1CachePressure,
    ReduceMemoryStalls,
    UnstarveNaxOperandPrep,
    NoDominantBottleneck,
    ReduceInstructionIssue,
    OptimizeCacheOrLocality,
    ReduceLaunchOverhead,
    InspectPrimaryLimiter,
    InsufficientCounters,
}

/// What the occupancy manager says keeps threads off the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OccupancyPressure {
    RegisterPressure,
    L1CachePressure,
    MemoryRequestStalls,
}

#[derive(Debug, Clone, Serialize)]
pub struct CausalDiagnosis {
    pub mean_interval_us: f64,
    pub max_samples: usize,
    pub aliased: bool,
    pub read_bw_gbs: Option<f64>,
    pub write_bw_gbs: Option<f64>,
    pub bw_roofline_pct: Option<f64>,
    pub bw_saturated: bool,
    pub occupancy_pct: Option<f64>,
    pub omu_target_pct: Option<f64>,
    pub omu_dominant_cause: Option<OccupancyPressure>,
    pub nax_utilization_pct: Option<f64>,
    pub nax_limiter_pct: Option<f64>,
    pub nax_stall_pct: Option<f64>,
    pub stack_spill_read_gbs: Option<f64>,
    pub primary_limiter: Option<(String, f64)>,
    pub causal_action: CausalAction,
}

impl CausalDiagnosis {
    pub fn analyze(
        spans: &[(f64, f64)],
        counters: &[(String, CounterSeries)],
        peak_bw_gbs: Option<f64>,
    ) -> Self {
        let mean_interval_us = if spans.is_empty() {
            0.0
        } else {
            spans.iter().map(|&(begin, end)| (end - begin).max(0.0)).sum::<f64>() / spans.len() as f64 / 1e3
        };

        let mut max_samples = 0usize;
        let mut read_bw_gbs = None;
        let mut write_bw_gbs = None;
        let mut stack_spill_read_gbs = None;
        let mut stack_read_pct = None;
        let mut occupancy_pct = None;
        let mut omu_target_pct = None;
        let mut nax_utilization_pct = None;
        let mut nax_limiter_pct = None;
        let mut primary_limiter: Option<(String, f64)> = None;
        let mut reg_influence: Option<f64> = None;
        let mut l1_influence: Option<f64> = None;
        let mut mem_influence: Option<f64> = None;

        for (name, series) in counters {
            let (mean, count) = series.window_mean(spans);
            max_samples = max_samples.max(count);
            let Some(mean) = mean else {
                continue;
            };
            let metric = name.rsplit_once('/').map_or(name.as_str(), |(_, tail)| tail);
            let unit = series.unit.as_deref();
            match metric {
                "gpu_read_bandwidth" => read_bw_gbs = to_si_gbs(mean, unit),
                "gpu_write_bandwidth" => write_bw_gbs = to_si_gbs(mean, unit),
                "stack_l1_read_bandwidth" => stack_spill_read_gbs = to_si_gbs(mean, unit),
                "stack_l1_read_accesses" if unit == Some("Percentage of Total L1 Read Accesses") => {
                    stack_read_pct = Some(mean);
                },
                "kernel_occupancy" => occupancy_pct = Some(mean),
                "occupancy_manager_target" => omu_target_pct = Some(mean),
                "neural_accelerator_utilization" => nax_utilization_pct = Some(mean),
                "neural_accelerator_limiter" => nax_limiter_pct = Some(mean),
                "register_pressure_influence" => reg_influence = Some(mean),
                "register_pressure_influence_normalized" => {
                    if reg_influence.is_none() {
                        reg_influence = Some(mean);
                    }
                },
                "l1_cache_pressure_influence" | "l1_pressure_influence" => l1_influence = Some(mean),
                "l1_cache_pressure_influence_normalized" | "l1_pressure_influence_normalized" => {
                    if l1_influence.is_none() {
                        l1_influence = Some(mean);
                    }
                },
                "memory_request_stalls_influence" => mem_influence = Some(mean),
                "memory_request_stalls_influence_normalized" if mem_influence.is_none() => {
                    mem_influence = Some(mean);
                },
                _ => {},
            }
            if metric.ends_with("_limiter") && primary_limiter.as_ref().is_none_or(|(_, current)| mean > *current) {
                primary_limiter = Some((name.clone(), mean));
            }
        }

        let aliased = max_samples < 3 || mean_interval_us < 20.0;
        let bw_roofline_pct = match (read_bw_gbs, peak_bw_gbs) {
            (Some(read), Some(peak)) if peak > 0.0 => Some(read / peak * 100.0),
            _ => None,
        };
        let bw_saturated = bw_roofline_pct.is_some_and(|pct| pct >= 88.0);
        let omu_dominant_cause = [
            (OccupancyPressure::RegisterPressure, reg_influence),
            (OccupancyPressure::L1CachePressure, l1_influence),
            (OccupancyPressure::MemoryRequestStalls, mem_influence),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.filter(|v| *v > 0.0).map(|v| (label, v)))
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(label, _)| label);

        let nax_stall_pct = match (nax_limiter_pct, nax_utilization_pct) {
            (Some(limiter), Some(util)) => Some((limiter - util).max(0.0)),
            _ => None,
        };

        let mut diagnosis = Self {
            mean_interval_us,
            max_samples,
            aliased,
            read_bw_gbs,
            write_bw_gbs,
            bw_roofline_pct,
            bw_saturated,
            occupancy_pct,
            omu_target_pct,
            omu_dominant_cause,
            nax_utilization_pct,
            nax_limiter_pct,
            nax_stall_pct,
            stack_spill_read_gbs,
            primary_limiter,
            causal_action: CausalAction::InsufficientCounters,
        };
        diagnosis.causal_action = diagnosis.decide_causal_action(stack_read_pct);
        diagnosis
    }

    fn decide_causal_action(
        &self,
        stack_read_pct: Option<f64>,
    ) -> CausalAction {
        if self.aliased {
            return CausalAction::AliasedInspectDispatches;
        }
        if self.bw_saturated {
            return CausalAction::RooflineSaturatedReduceBytes;
        }
        // Even kernels with no ordinary spills can read the stack. Keep the measured
        // bandwidth but don't rank sub-1% L1 traffic ahead of the other limiters.
        if self.stack_spill_read_gbs.is_some_and(|bw| bw > 0.0) && stack_read_pct.is_none_or(|pct| pct >= 1.0) {
            return CausalAction::EliminateStackSpills;
        }
        let omu_throttled = self.omu_target_pct.is_some_and(|target| target < 100.0)
            || (self.omu_target_pct.is_none() && self.occupancy_pct.is_some_and(|occ| occ < 50.0));
        if omu_throttled && let Some(cause) = self.omu_dominant_cause {
            return match cause {
                OccupancyPressure::RegisterPressure => CausalAction::ReduceRegisterPressure,
                OccupancyPressure::L1CachePressure => CausalAction::ReduceL1CachePressure,
                OccupancyPressure::MemoryRequestStalls => CausalAction::ReduceMemoryStalls,
            };
        }
        if self.nax_stall_pct.is_some_and(|stall| stall >= 15.0)
            || (self.nax_utilization_pct.is_some_and(|util| util > 0.0 && util < 40.0)
                && self.nax_limiter_pct.is_some_and(|limiter| limiter < 50.0))
        {
            return CausalAction::UnstarveNaxOperandPrep;
        }
        if let Some((limiter_name, limiter_val)) = &self.primary_limiter {
            if *limiter_val <= 0.0 {
                return CausalAction::NoDominantBottleneck;
            }
            let lower = limiter_name.to_ascii_lowercase();
            if lower.contains("instruction_throughput")
                || lower.contains("shader_core")
                || lower.contains("alu")
                || lower.contains("f16")
                || lower.contains("f32")
            {
                return CausalAction::ReduceInstructionIssue;
            }
            if lower.contains("last_level_cache")
                || lower.contains("l1_cache")
                || lower.contains("l2")
                || lower.contains("mmu")
                || lower.contains("address_generation")
            {
                return CausalAction::OptimizeCacheOrLocality;
            }
            if lower.contains("launch") {
                return CausalAction::ReduceLaunchOverhead;
            }
            return CausalAction::InspectPrimaryLimiter;
        }
        if self.read_bw_gbs.is_some() || self.occupancy_pct.is_some() {
            return CausalAction::NoDominantBottleneck;
        }
        CausalAction::InsufficientCounters
    }
}

/// Gigabytes per second from units like `GiB / Second`. Unknown units give `None` rather than a guess.
fn to_si_gbs(
    value: f64,
    unit: Option<&str>,
) -> Option<f64> {
    let scale = match unit?.split(['/', ' ']).next()? {
        "GiB" => GIB_TO_GB,
        "GB" => 1.0,
        "MiB" => GIB_TO_GB / 1024.0,
        "MB" => 1e-3,
        _ => return None,
    };
    Some(value * scale)
}

#[cfg(test)]
mod tests {
    use crate::apple::profile::{
        counter::{CounterSample, CounterSeries},
        diagnosis::{CausalAction, CausalDiagnosis, OccupancyPressure, to_si_gbs},
    };

    fn series(
        unit: Option<&str>,
        samples: &[(f64, f64)],
    ) -> CounterSeries {
        CounterSeries {
            unit: unit.map(str::to_owned),
            samples: samples
                .iter()
                .map(|&(t, v)| CounterSample {
                    t,
                    v,
                })
                .collect(),
        }
    }

    #[test]
    fn converts_known_bandwidth_units_only() {
        assert_eq!(to_si_gbs(2.0, Some("GB/s")), Some(2.0));
        assert_eq!(to_si_gbs(1024.0, Some("MiB / Second")), Some(1.073_741_824));
        assert_eq!(to_si_gbs(2.0, Some("Percent")), None);
        assert_eq!(to_si_gbs(2.0, None), None);
    }

    #[test]
    fn detects_aps_nyquist_aliasing() {
        let few_samples = vec![(
            "instruction_throughput/instruction_throughput_limiter".to_owned(),
            series(Some("%"), &[(10.0, 80.0), (30.0, 82.0)]),
        )];
        let diag_few = CausalDiagnosis::analyze(&[(0.0, 50_000.0)], &few_samples, Some(500.0));
        assert!(diag_few.aliased);
        assert_eq!(diag_few.max_samples, 2);
        assert_eq!(diag_few.causal_action, CausalAction::AliasedInspectDispatches);

        let short_kernel = vec![(
            "instruction_throughput/instruction_throughput_limiter".to_owned(),
            series(Some("%"), &[(1.0, 75.0), (5.0, 75.0), (10.0, 75.0), (15.0, 75.0)]),
        )];
        let diag_short = CausalDiagnosis::analyze(&[(0.0, 18_000.0)], &short_kernel, Some(500.0));
        assert!(diag_short.aliased);
        assert!(diag_short.mean_interval_us < 20.0);
        assert_eq!(diag_short.causal_action, CausalAction::AliasedInspectDispatches);
    }

    #[test]
    fn masks_saturated_kernels_at_or_above_88_percent_bandwidth() {
        let counters = vec![
            (
                "bandwidth/gpu_read_bandwidth".to_owned(),
                series(Some("GiB / Second"), &[(10.0, 100.0), (30.0, 100.0), (50.0, 100.0)]),
            ),
            (
                "l1_read_bandwidth/stack_l1_read_bandwidth".to_owned(),
                series(Some("GiB/s"), &[(10.0, 4.0), (30.0, 4.0), (50.0, 4.0)]),
            ),
            (
                "instruction_throughput/instruction_throughput_limiter".to_owned(),
                series(Some("%"), &[(10.0, 70.0), (30.0, 70.0), (50.0, 70.0)]),
            ),
        ];
        // 100 GiB/s * 1.073741824 = 107.374 GB/s -> 89.48% of 120.0 GB/s (>= 88%)
        let diag = CausalDiagnosis::analyze(&[(0.0, 60_000.0)], &counters, Some(120.0));
        assert!(!diag.aliased);
        assert!(diag.bw_saturated);
        assert!(diag.bw_roofline_pct.is_some_and(|pct| pct >= 88.0));
        assert_eq!(diag.causal_action, CausalAction::RooflineSaturatedReduceBytes);
    }

    #[test]
    fn ranks_stack_reads_by_their_share_of_l1_accesses() {
        let mut counters = vec![
            (
                "bandwidth/gpu_read_bandwidth".to_owned(),
                series(Some("GiB / Second"), &[(10.0, 40.0), (30.0, 40.0), (50.0, 40.0)]),
            ),
            (
                "l1_read_bandwidth/stack_l1_read_bandwidth".to_owned(),
                series(Some("GiB/s"), &[(10.0, 2.5), (30.0, 2.5), (50.0, 2.5)]),
            ),
            ("occupancy/kernel_occupancy".to_owned(), series(Some("%"), &[(10.0, 30.0), (30.0, 30.0), (50.0, 30.0)])),
            (
                "occupancy_manager/occupancy_manager_target".to_owned(),
                series(Some("%"), &[(10.0, 60.0), (30.0, 60.0), (50.0, 60.0)]),
            ),
            (
                "occupancy_target_influences/register_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 80.0), (30.0, 80.0), (50.0, 80.0)]),
            ),
            (
                "instruction_throughput/instruction_throughput_limiter".to_owned(),
                series(Some("%"), &[(10.0, 90.0), (30.0, 90.0), (50.0, 90.0)]),
            ),
        ];
        let diag = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
        assert!(!diag.aliased);
        assert!(!diag.bw_saturated);
        assert!(diag.stack_spill_read_gbs.is_some_and(|bw| bw > 0.0));
        assert_eq!(diag.causal_action, CausalAction::EliminateStackSpills);
        for (share, expected) in
            [(0.00554, CausalAction::ReduceRegisterPressure), (1.0, CausalAction::EliminateStackSpills)]
        {
            counters.push((
                "l1_cache_reads/stack_l1_read_accesses".to_owned(),
                series(Some("Percentage of Total L1 Read Accesses"), &[(10.0, share), (30.0, share), (50.0, share)]),
            ));
            let measured = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
            assert_eq!(measured.stack_spill_read_gbs, diag.stack_spill_read_gbs);
            assert_eq!(measured.causal_action, expected);
            counters.pop();
        }
    }

    #[test]
    fn identifies_omu_dominant_cause() {
        let counters = vec![
            ("occupancy/kernel_occupancy".to_owned(), series(Some("%"), &[(10.0, 45.0), (30.0, 45.0), (50.0, 45.0)])),
            (
                "occupancy_manager/occupancy_manager_target".to_owned(),
                series(Some("%"), &[(10.0, 62.0), (30.0, 62.0), (50.0, 62.0)]),
            ),
            (
                "occupancy_target_influences/register_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 20.0), (30.0, 20.0), (50.0, 20.0)]),
            ),
            (
                "occupancy_target_influences/l1_cache_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 75.0), (30.0, 75.0), (50.0, 75.0)]),
            ),
            (
                "occupancy_target_influences/memory_request_stalls_influence".to_owned(),
                series(Some("%"), &[(10.0, 15.0), (30.0, 15.0), (50.0, 15.0)]),
            ),
        ];
        let diag = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
        assert_eq!(diag.omu_dominant_cause, Some(OccupancyPressure::L1CachePressure));
        assert_eq!(diag.causal_action, CausalAction::ReduceL1CachePressure);
    }
}
