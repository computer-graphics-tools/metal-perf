use std::path::PathBuf;

use clap::Args;

use crate::{
    apple::shader::{ConstantSpec, Error as ShaderError, MAX_SG_PER_CORE, ShaderReport, ShaderRequest},
    cli::{
        apple::{Error, output::or_unavailable},
        output::print_json,
    },
};

#[derive(Debug, Args)]
pub struct ShaderArgs {
    /// Metal source (.metal) or compiled library (.metallib)
    input: PathBuf,
    /// Compute kernel function name (auto-selected if the library has one kernel)
    #[arg(long)]
    function: Option<String>,
    /// Function constant specialization: <index_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>
    #[arg(long = "const")]
    constants: Vec<String>,
    /// Preprocessor macro for .metal compilation: KEY or KEY=VALUE
    #[arg(long = "define")]
    defines: Vec<String>,
    /// Header search directory (-I) for .metal compilation
    #[arg(long = "include")]
    includes: Vec<PathBuf>,
    /// Threadgroup size used for the occupancy estimate
    #[arg(long, default_value_t = 128)]
    threads_per_tg: u32,
    /// Threadgroups in the grid, for the occupancy of small dispatches
    #[arg(long)]
    grid_tgs: Option<u32>,
    /// Target architecture ("host", "applegpu_g17s", "applegpu_g18g", ...)
    #[arg(long, default_value = "host")]
    arch: String,
    /// Include LLVM optimization remarks in output
    #[arg(long)]
    remarks: bool,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl ShaderArgs {
    pub fn run(self) -> Result<(), Error> {
        let constants =
            self.constants.iter().map(|spec| spec.parse()).collect::<Result<Vec<ConstantSpec>, ShaderError>>()?;
        let report = ShaderRequest {
            input: self.input,
            function: self.function,
            constants,
            defines: self.defines,
            includes: self.includes,
            threads_per_tg: self.threads_per_tg,
            grid_tgs: self.grid_tgs,
            arch: self.arch,
            remarks: self.remarks,
        }
        .analyze()?;
        if self.json {
            return Ok(print_json("shader", &report)?);
        }
        print_report(&report);
        Ok(())
    }
}

fn print_report(report: &ShaderReport) {
    let stats = &report.stats;
    println!("function: {} (arch: {})", report.function, report.arch);
    if let (Some(loc), Some(tokens)) = (report.code_loc, report.code_tokens) {
        println!("source: {loc} loc, {tokens} tokens");
    }
    println!(
        "registers: {} temp ({} uniform, {} const_temp), spill: {} B (invariant {} B)",
        stats.temp_registers,
        or_unavailable(stats.uniform_registers),
        or_unavailable(stats.const_temp_registers),
        stats.spilled_bytes,
        or_unavailable(stats.invariant_spilled_bytes)
    );
    println!(
        "threadgroup_memory: {} B, max_threads_per_tg: {}, simd_width: {}",
        stats.threadgroup_memory_bytes,
        or_unavailable(stats.max_threads_per_tg),
        or_unavailable(stats.simd_width)
    );
    let scratch = stats.nax_scratch_bytes.map(|[first, second]| format!("[{first}, {second}]"));
    println!(
        "machine_code_bytes: {}, nax_scratch_bytes: {}",
        or_unavailable(stats.machine_code_bytes),
        or_unavailable(scratch)
    );
    if let Some(occupancy) = &report.occupancy {
        let effective =
            occupancy.effective_occupancy_pct.map_or_else(String::new, |pct| format!(", effective {pct:.2}%"));
        println!(
            "occupancy: {:.2}% ({}/{MAX_SG_PER_CORE} SG, {} TG/core @ {} thr/tg, {} cores){effective}",
            occupancy.static_occupancy_pct,
            occupancy.resident_sg_per_core,
            occupancy.resident_tgs_per_core,
            occupancy.threads_per_tg,
            or_unavailable(occupancy.gpu_cores)
        );
        let gain = occupancy
            .gprs_to_cut_for_gain
            .zip(occupancy.next_tier_occupancy_pct)
            .map_or_else(String::new, |(cut, next)| format!(", gprs_to_cut_for_gain={cut} -> {next:.2}%"));
        let spill = if occupancy.spill_cliff {
            ", SPILL_CLIFF"
        } else {
            ""
        };
        println!("cliffs: gprs_until_next_drop={}{gain}{spill}", occupancy.gprs_until_next_drop);
    } else {
        println!("occupancy: n/a (modeled only for M1-generation GPUs)");
    }
    if let Some(mix) = &stats.instruction_mix {
        println!(
            "instructions: {} total (alu {}, fp16 {}, fp32 {}, int16 {}, int32 {}, wait {}, branch {})",
            mix.total,
            or_unavailable(mix.alu),
            or_unavailable(mix.fp16),
            or_unavailable(mix.fp32),
            or_unavailable(mix.int16),
            or_unavailable(mix.int32),
            or_unavailable(mix.wait),
            or_unavailable(mix.branch)
        );
        println!(
            "memory_ops: device (load {}, store {}, atomic {}), threadgroup (load {}, store {}, atomic {})",
            or_unavailable(mix.device_load),
            or_unavailable(mix.device_store),
            or_unavailable(mix.device_atomic),
            or_unavailable(mix.tg_load),
            or_unavailable(mix.tg_store),
            or_unavailable(mix.tg_atomic)
        );
    }
    if !stats.buffer_prefetch.is_empty() {
        println!("buffer_prefetch: {}", stats.buffer_prefetch.join(", "));
    }
    if let Some(remarks) = &stats.remarks {
        println!("remarks:\n{remarks}");
    }
}
