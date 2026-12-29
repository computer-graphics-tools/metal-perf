use serde::Serialize;

use crate::roofline::Error;

/// Measured ceilings of the shader cores, their memory and their matrix units.
#[derive(Debug, Clone, Serialize)]
pub struct ChipLimits {
    pub device: String,
    pub fp32_gflops: f64,
    pub fp16_gflops: f64,
    pub read_gbs: f64,
    pub copy_gbs: f64,
    /// Rates of the matrix units: tensor cores, or the Neural Accelerators in M5 and later GPU cores. Empty without them.
    pub matrix: Vec<MatrixRate>,
    /// Whether kernels should copy data that they read again into threadgroup memory.
    pub staging: Vec<Staging>,
}

/// How fast matrix units multiply inputs that already are in registers.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct MatrixRate {
    pub inputs: Number,
    pub sums: Number,
    /// Multiplications, each with its addition, in 10^9 per second.
    pub gmacs: f64,
}

/// Cached blocks of 16 KiB that a threadgroup reads through a copy in threadgroup memory instead of from the buffer.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Staging {
    pub values: Number,
    /// How often the threadgroup reads each value.
    pub reads: u32,
    /// Time with the copy per time without it: below one, the copy is faster.
    pub time_ratio: f64,
}

impl Staging {
    /// The counts of reads that `ChipLimits::measure` times.
    pub const READS: [u32; 3] = [1, 4, 16];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Number {
    Int4,
    Int8,
    Int16,
    Int32,
    Bf16,
    Fp16,
    Fp32,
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
    pub fn kernel(
        &self,
        work: &Work,
    ) -> Result<KernelLimit, Error> {
        if ![work.flops, work.dram_bytes].iter().all(|amount| amount.is_finite() && *amount > 0.0) {
            return Err(Error::Work);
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
            matrix: Vec::new(),
            staging: Vec::new(),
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
