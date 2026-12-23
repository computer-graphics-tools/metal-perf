use serde::{Deserialize, Serialize};

/// The GPU generation (M5 family) whose limits these are, from the tables of Xcode's shader profiler.
pub const MODELED_GENERATION: u32 = 17;
const SIMD_WIDTH: u32 = 32;
pub const MAX_SG_PER_CORE: u32 = 96;
const MAX_TG_PER_CORE: u32 = 96;
const GPR_PAIR_BLOCKS: u32 = 104;
const MAX_TG_MEM_BYTES: u32 = 32768;

/// How many threadgroups fit on a core at once, and how close the register count is to a drop.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agx3Occupancy {
    pub gpu_cores: Option<u32>,
    pub threads_per_tg: u32,
    pub sg_per_tg: u32,
    pub gpr_blocks: u32,
    pub tg_mem_aligned_bytes: u32,
    pub max_sg_by_gpr: u32,
    pub max_tg_by_gpr: u32,
    pub max_tg_by_mem: u32,
    pub max_tg_by_threads: u32,
    pub resident_tgs_per_core: u32,
    pub resident_sg_per_core: u32,
    pub static_occupancy_pct: f64,
    pub effective_occupancy_pct: Option<f64>,
    pub gprs_until_next_drop: u32,
    pub gprs_to_cut_for_gain: Option<u32>,
    pub next_tier_occupancy_pct: Option<f64>,
    pub spill_cliff: bool,
}

pub fn compute_agx3_occupancy(
    temp_registers: u32,
    spilled_bytes: u32,
    tg_mem_bytes: u32,
    threads_per_tg: u32,
    grid_tgs: Option<u32>,
    gpu_cores: Option<u32>,
) -> Agx3Occupancy {
    let gpr_blocks = temp_registers.max(1).div_ceil(8);
    let max_sg_by_gpr = ((GPR_PAIR_BLOCKS / gpr_blocks) * 2).min(MAX_SG_PER_CORE);
    let sg_per_tg = threads_per_tg.max(1).div_ceil(SIMD_WIDTH);
    let tg_mem_aligned_bytes = tg_mem_bytes.saturating_add(15) & !15;
    let max_tg_by_gpr = (max_sg_by_gpr / sg_per_tg).min(MAX_TG_PER_CORE);
    let max_tg_by_mem =
        MAX_TG_MEM_BYTES.checked_div(tg_mem_aligned_bytes).map_or(MAX_TG_PER_CORE, |tgs| tgs.min(MAX_TG_PER_CORE));
    let max_tg_by_threads = (MAX_SG_PER_CORE / sg_per_tg).min(MAX_TG_PER_CORE);
    let resident_tgs_per_core = max_tg_by_gpr.min(max_tg_by_mem).min(max_tg_by_threads);
    let resident_sg_per_core = resident_tgs_per_core * sg_per_tg;
    let static_occupancy_pct = (resident_sg_per_core as f64 / MAX_SG_PER_CORE as f64) * 100.0;
    let effective_occupancy_pct = grid_tgs.zip(gpu_cores).map(|(tgs, cores)| {
        let active_tgs = (tgs as f64 / cores.max(1) as f64).min(resident_tgs_per_core as f64);
        ((active_tgs * sg_per_tg as f64) / MAX_SG_PER_CORE as f64) * 100.0
    });
    let gprs_until_next_drop = (gpr_blocks * 8).saturating_sub(temp_registers);

    let mut gprs_to_cut_for_gain = None;
    let mut next_tier_occupancy_pct = None;
    let cap_by_other = max_tg_by_mem.min(max_tg_by_threads);
    for candidate_blocks in (1..gpr_blocks).rev() {
        let candidate_sg = ((GPR_PAIR_BLOCKS / candidate_blocks) * 2).min(MAX_SG_PER_CORE);
        let candidate_tgs = (candidate_sg / sg_per_tg).min(cap_by_other);
        if candidate_tgs > resident_tgs_per_core {
            let max_gprs_in_tier = candidate_blocks * 8;
            gprs_to_cut_for_gain = Some(temp_registers.saturating_sub(max_gprs_in_tier));
            next_tier_occupancy_pct = Some(((candidate_tgs * sg_per_tg) as f64 / MAX_SG_PER_CORE as f64) * 100.0);
            break;
        }
    }
    let spill_cliff = spilled_bytes > 0 || temp_registers > 126;

    Agx3Occupancy {
        gpu_cores,
        threads_per_tg,
        sg_per_tg,
        gpr_blocks,
        tg_mem_aligned_bytes,
        max_sg_by_gpr,
        max_tg_by_gpr,
        max_tg_by_mem,
        max_tg_by_threads,
        resident_tgs_per_core,
        resident_sg_per_core,
        static_occupancy_pct,
        effective_occupancy_pct,
        gprs_until_next_drop,
        gprs_to_cut_for_gain,
        next_tier_occupancy_pct,
        spill_cliff,
    }
}

#[cfg(test)]
mod tests {
    use crate::shader::occupancy::compute_agx3_occupancy;

    #[test]
    fn agx3_occupancy_cliffs_match_hardware_model() {
        let occ57 = compute_agx3_occupancy(57, 0, 0, 128, None, Some(40));
        assert_eq!(occ57.gpr_blocks, 8);
        assert_eq!(occ57.resident_tgs_per_core, 6);
        assert_eq!(occ57.resident_sg_per_core, 24);
        assert!((occ57.static_occupancy_pct - 25.0).abs() < 1e-6);
        assert!(!occ57.spill_cliff);

        let occ85 = compute_agx3_occupancy(85, 0, 0, 128, None, Some(40));
        assert_eq!(occ85.gpr_blocks, 11);
        assert_eq!(occ85.resident_tgs_per_core, 4);
        assert_eq!(occ85.resident_sg_per_core, 16);
        assert!((occ85.static_occupancy_pct - (100.0 / 6.0)).abs() < 1e-6);

        let occ68 = compute_agx3_occupancy(68, 0, 0, 128, None, Some(40));
        assert_eq!(occ68.gpr_blocks, 9);
        assert_eq!(occ68.resident_tgs_per_core, 5);
        assert!((occ68.static_occupancy_pct - (20.0 / 96.0 * 100.0)).abs() < 1e-6);
        assert_eq!(occ68.gprs_until_next_drop, 4);
        assert_eq!(occ68.gprs_to_cut_for_gain, Some(4));
        assert!((occ68.next_tier_occupancy_pct.expect("next tier") - 25.0).abs() < 1e-6);

        let occ129 = compute_agx3_occupancy(129, 0, 0, 128, None, Some(40));
        assert!(occ129.spill_cliff);

        let occ_small_grid = compute_agx3_occupancy(57, 0, 0, 128, Some(40), Some(40));
        assert!((occ_small_grid.effective_occupancy_pct.expect("effective") - (4.0 / 96.0 * 100.0)).abs() < 1e-6);
    }

    #[test]
    fn leaves_out_grid_occupancy_without_a_core_count() {
        assert_eq!(compute_agx3_occupancy(57, 0, 0, 128, Some(40), None).effective_occupancy_pct, None);
    }
}
