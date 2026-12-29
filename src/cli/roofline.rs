use std::num::NonZeroUsize;
#[cfg(target_os = "macos")]
use std::time::Duration;

use clap::Args;

#[cfg(target_os = "macos")]
use crate::apple::telemetry::Sampler;
#[cfg(target_os = "android")]
use crate::telemetry::slowdowns;
use crate::{
    cli::{Error, output::print_json, roofline_report::RooflineReport},
    roofline::{ChipLimits, Precision, Work},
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
        let precision = if self.fp16 {
            Precision::Fp16
        } else {
            Precision::Fp32
        };
        let work = self.flops.zip(self.dram_bytes).map(|(flops, dram_bytes)| Work {
            flops,
            dram_bytes,
            precision,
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
        report.print(precision);
        Ok(())
    }
}
