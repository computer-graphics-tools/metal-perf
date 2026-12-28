//! The fastest a kernel can run on this chip, from its arithmetic, its memory traffic and two measured ceilings.

use std::num::NonZeroUsize;

use metal::prelude::{MTLComputeCommandEncoder, MTLComputeCommandEncoderExt, MTLSize};
use serde::Serialize;

use crate::{bandwidth, bandwidth::Error, gpu::Gpu};

const THREADS: usize = 1 << 18;
const THREADGROUP_WIDTH: usize = 256;
/// Keeps one run at a few milliseconds, so that some runs fit between the time slices of other GPU clients.
const ROUNDS: u32 = 256;
const CHAINS: usize = 8;
const STEPS: usize = 8;
const LANES: usize = 4;
const FLOPS_PER_FMA: usize = 2;
/// Just below one and just above zero, so that the chains neither overflow nor turn into slow denormals.
const FACTORS: [f32; 2] = [0.999, 0.001];

/// Measured ceilings of the shader cores. They leave out the Neural Accelerators in M5 and later GPU cores.
#[derive(Debug, Clone, Serialize)]
pub struct ChipLimits {
    pub device: String,
    pub fp32_gflops: f64,
    pub fp16_gflops: f64,
    pub read_gbs: f64,
    pub copy_gbs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Fp32,
    Fp16,
}

/// What one run of a kernel has to do.
#[derive(Debug, Clone, Copy)]
pub struct Work {
    /// A fused multiply-add counts as two.
    pub flops: f64,
    /// Bytes that cross the DRAM bus, not bytes that the kernel touches in a cache.
    pub dram_bytes: f64,
    pub precision: Precision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bound {
    Compute,
    Memory,
}

#[derive(Debug, Clone, Serialize)]
pub struct KernelLimit {
    pub bound: Bound,
    pub flops_per_byte: f64,
    /// Work with more operations per byte than this is limited by arithmetic, below it by memory.
    pub balance_flops_per_byte: f64,
    pub attainable_gflops: f64,
    pub fastest_ms: f64,
}

impl ChipLimits {
    /// Keeps the fastest of at least `repeats` runs of every probe; `gib` is the buffer size for the memory probes.
    pub fn measure(
        gib: f64,
        repeats: NonZeroUsize,
    ) -> Result<Self, Error> {
        let gpu = Gpu::new()?;
        let source = format!("#define CHAINS {CHAINS}\n#define STEPS {STEPS}\n{}", include_str!("roofline.metal"));
        let pipelines = gpu.pipelines(&source, &["fma32", "fma16"])?;
        let sink = gpu.private_buffer(THREADS * size_of::<f32>())?;
        let factors = FACTORS.map(f32::to_ne_bytes).concat();
        let flops = (THREADS * ROUNDS as usize * STEPS * CHAINS * LANES * FLOPS_PER_FMA) as f64;
        let peak_gflops = |pipeline| -> Result<f64, Error> {
            let seconds = gpu.fastest_seconds(repeats, |encoder| {
                encoder.set_compute_pipeline_state(pipeline);
                encoder.set_buffer(Some(&*sink), 0, 0);
                encoder.set_bytes(&factors, 1);
                encoder.set_bytes(&ROUNDS.to_ne_bytes(), 2);
                encoder.dispatch_threads(MTLSize::new(THREADS, 1, 1), MTLSize::new(THREADGROUP_WIDTH, 1, 1));
            })?;
            Ok(flops / seconds / 1e9)
        };
        let fp32_gflops = peak_gflops(&pipelines[0])?;
        let fp16_gflops = peak_gflops(&pipelines[1])?;
        let memory = bandwidth::measure(gib, &bandwidth::GRID_SIZES, repeats)?;
        Ok(Self {
            device: memory.device,
            fp32_gflops,
            fp16_gflops,
            read_gbs: memory.read_peak_gbs,
            copy_gbs: memory.copy_peak_gbs,
        })
    }

    pub fn kernel(
        &self,
        work: &Work,
    ) -> Result<KernelLimit, Error> {
        if ![work.flops, work.dram_bytes].iter().all(|amount| amount.is_finite() && *amount > 0.0) {
            return Err(Error::Shape("the kernel's operations and bytes must be positive and finite".to_owned()));
        }
        let peak_gflops = match work.precision {
            Precision::Fp32 => self.fp32_gflops,
            Precision::Fp16 => self.fp16_gflops,
        };
        let flops_per_byte = work.flops / work.dram_bytes;
        let balance_flops_per_byte = peak_gflops / self.read_gbs;
        let attainable_gflops = peak_gflops.min(flops_per_byte * self.read_gbs);
        Ok(KernelLimit {
            bound: if flops_per_byte < balance_flops_per_byte {
                Bound::Memory
            } else {
                Bound::Compute
            },
            flops_per_byte,
            balance_flops_per_byte,
            attainable_gflops,
            fastest_ms: work.flops / attainable_gflops / 1e6,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::roofline::{Bound, ChipLimits, Precision, Work};

    #[test]
    fn finds_the_ceiling_that_limits_a_kernel() {
        let chip = ChipLimits {
            device: String::new(),
            fp32_gflops: 1000.0,
            fp16_gflops: 2000.0,
            read_gbs: 100.0,
            copy_gbs: 90.0,
        };
        let limit = |flops, precision| {
            chip.kernel(&Work {
                flops,
                dram_bytes: 1e9,
                precision,
            })
        };
        let memory = limit(5e9, Precision::Fp32).unwrap();
        assert_eq!((memory.bound, memory.attainable_gflops, memory.fastest_ms), (Bound::Memory, 500.0, 10.0));
        let compute = limit(15e9, Precision::Fp32).unwrap();
        assert_eq!((compute.bound, compute.attainable_gflops, compute.fastest_ms), (Bound::Compute, 1000.0, 15.0));
        assert_eq!(limit(15e9, Precision::Fp16).unwrap().bound, Bound::Memory);
        assert!(limit(0.0, Precision::Fp32).is_err());
        assert!(limit(f64::NAN, Precision::Fp32).is_err());
    }
}
