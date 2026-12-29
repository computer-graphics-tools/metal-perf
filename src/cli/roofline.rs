use std::num::NonZeroUsize;
#[cfg(target_os = "macos")]
use std::time::Duration;

use clap::Args;
use serde::Serialize;

#[cfg(target_os = "macos")]
use crate::apple::telemetry::Sampler;
#[cfg(target_os = "android")]
use crate::telemetry::slowdowns;
use crate::{
    cli::{Error, output::print_json},
    roofline::{Bound, ChipLimits, KernelLimit, Precision, Work},
};

#[cfg(target_os = "macos")]
const IDLE_CHECK: Duration = Duration::from_millis(250);

#[derive(Debug, Args)]
pub struct RooflineArgs {
    /// Floating-point operations of one kernel run on the shader cores, without its matrix units; a fused multiply-add
    /// counts as two
    #[arg(long, requires = "dram_bytes")]
    flops: Option<f64>,
    /// Bytes one kernel run moves to and from DRAM
    #[arg(long, requires = "flops")]
    dram_bytes: Option<f64>,
    /// The kernel computes in 16-bit instead of 32-bit floating point
    #[arg(long, requires = "flops")]
    fp16: bool,
    /// Measured GPU time of one run in milliseconds, to compare with the limit
    #[arg(long, requires = "flops")]
    gpu_ms: Option<f64>,
    /// Size of each buffer for the memory probes in GiB; keep it well above the system-level cache
    #[arg(long, default_value_t = 1.0)]
    gib: f64,
    /// Smallest number of timed runs per probe; the fastest one counts
    #[arg(long, default_value = "4")]
    repeats: NonZeroUsize,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct RooflineReport {
    chip: ChipLimits,
    kernel: Option<KernelLimit>,
    /// Share of the limit that the measured time reaches.
    achieved_pct: Option<f64>,
    /// Why the ceilings may be too low, such as other work on the GPU. Empty on an idle, cool machine, `None` where the
    /// system does not tell.
    disturbances: Option<Vec<String>>,
}

#[cfg(target_os = "macos")]
fn disturbances() -> Result<Option<Vec<String>>, Error> {
    Ok(Some(Sampler::open()?.sample(IDLE_CHECK)?.unready_reasons(None)))
}

#[cfg(target_os = "android")]
fn disturbances() -> Result<Option<Vec<String>>, Error> {
    Ok(Some(slowdowns()?))
}

#[cfg(not(any(target_os = "macos", target_os = "android")))]
fn disturbances() -> Result<Option<Vec<String>>, Error> {
    Ok(None)
}

impl RooflineArgs {
    pub fn run(&self) -> Result<(), Error> {
        // A phone's screen may go off during the measurement, and the measurement itself makes a Mac busy.
        #[cfg(not(target_os = "android"))]
        let disturbances = disturbances()?;
        let chip = ChipLimits::measure(self.gib, self.repeats)?;
        #[cfg(target_os = "android")]
        let disturbances = disturbances()?;
        let work = self.flops.zip(self.dram_bytes).map(|(flops, dram_bytes)| Work {
            flops,
            dram_bytes,
            precision: if self.fp16 {
                Precision::Fp16
            } else {
                Precision::Fp32
            },
        });
        let kernel = work.map(|work| chip.kernel(&work)).transpose()?;
        let report = RooflineReport {
            achieved_pct: kernel.as_ref().zip(self.gpu_ms).map(|(kernel, gpu_ms)| 100.0 * kernel.fastest_ms / gpu_ms),
            kernel,
            chip,
            disturbances,
        };
        if self.json {
            return Ok(print_json("roofline", &report)?);
        }
        let chip = &report.chip;
        println!("device {}", chip.device);
        println!("compute:  {:.0} GFLOP/s fp32, {:.0} GFLOP/s fp16", chip.fp32_gflops, chip.fp16_gflops);
        println!("memory:   {:.1} GB/s read, {:.1} GB/s copy", chip.read_gbs, chip.copy_gbs);
        for rate in &chip.matrix {
            println!("matrix:   {:.0} GMAC/s {:?} to {:?}", rate.gmacs, rate.inputs, rate.sums);
        }
        for kinds in chip.staging.chunk_by(|a, b| a.values == b.values) {
            let ratios: Vec<_> =
                kinds.iter().map(|staging| format!("{:.2} at {}", staging.time_ratio, staging.reads)).collect();
            println!(
                "staging:  {:?} data read through a copy in threadgroup memory takes this share of the direct time: {} reads per value",
                kinds[0].values,
                ratios.join(", ")
            );
        }
        println!(
            "balance:  {:.1} FLOP/byte fp32, {:.1} fp16; kernels below it are limited by memory",
            chip.fp32_gflops / chip.read_gbs,
            chip.fp16_gflops / chip.read_gbs
        );
        if let Some(kernel) = &report.kernel {
            let bound = match kernel.bound {
                Bound::Compute => "arithmetic",
                Bound::Memory => "memory",
            };
            println!(
                "kernel:   {:.2} FLOP/byte, limited by {bound}: at most {:.0} GFLOP/s, at least {:.3} ms",
                kernel.flops_per_byte, kernel.attainable_gflops, kernel.fastest_ms
            );
        }
        for disturbance in report.disturbances.iter().flatten() {
            println!("warning:  the ceilings may be too low: {disturbance}");
        }
        if let Some(achieved) = report.achieved_pct {
            println!("achieved: {achieved:.1}% of the limit");
        }
        Ok(())
    }
}
