use std::num::NonZeroUsize;

use metal::{
    MTLLanguageVersion,
    prelude::{MTLBuffer, MTLComputeCommandEncoder, MTLComputeCommandEncoderExt, MTLComputePipelineState, MTLSize},
};

use crate::{
    apple::{bandwidth, bandwidth::Error, gpu::Gpu},
    roofline::{ChipLimits, Error as RooflineError, MatrixRate, Number, Staging},
};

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
const MATRIX_GROUPS: usize = 4096;
const MATRIX_ROUNDS: u32 = 512;
/// Rows, columns and depth of a product, and products per round and SIMD group in `matrix.metal`.
const MATRIX_SIZE: [usize; 3] = [16, 32, 16];
const MATRIX_PRODUCTS: usize = 16;
const MATRIX_KERNELS: [(&str, Number, Number); 2] =
    [("int8", Number::Int8, Number::Int32), ("bf16", Number::Bf16, Number::Fp32)];
const STAGED_BLOCK_BYTES: usize = 16 << 10;
/// As many blocks as `staging.metal` reads, few enough for the caches, so that DRAM does not hide the difference.
const STAGED_BLOCKS: usize = 64;
const STAGED_READS: usize = 1 << 19;
const STAGING_KERNELS: [(Number, [&str; 2]); 2] =
    [(Number::Fp32, ["direct_fp32", "copied_fp32"]), (Number::Fp16, ["direct_fp16", "copied_fp16"])];

impl ChipLimits {
    /// Keeps the fastest of at least `repeats` runs of every probe; `gib` is the buffer size for the memory probes.
    pub fn measure(
        gib: f64,
        repeats: NonZeroUsize,
    ) -> Result<Self, RooflineError> {
        let gpu = Gpu::new()?;
        let source = format!("#define CHAINS {CHAINS}\n#define STEPS {STEPS}\n{}", include_str!("roofline.metal"));
        let pipelines = gpu.pipelines(&source, None, &["fma32", "fma16"])?;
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
            matrix: matrix_rates(&gpu, repeats)?,
            staging: staging(&gpu, repeats)?,
        })
    }
}

/// Metal reaches the Neural Accelerators in GPU cores only through a language version that older systems lack.
fn matrix_rates(
    gpu: &Gpu,
    repeats: NonZeroUsize,
) -> Result<Vec<MatrixRate>, RooflineError> {
    if !gpu.has_matrix_units() {
        return Ok(Vec::new());
    }
    let [rows, columns, depth] = MATRIX_SIZE;
    let source = format!(
        "#define ROWS {rows}\n#define COLUMNS {columns}\n#define DEPTH {depth}\n{}",
        include_str!("matrix.metal")
    );
    let pipelines =
        gpu.pipelines(&source, Some(MTLLanguageVersion::VERSION_4_0), &MATRIX_KERNELS.map(|kernel| kernel.0))?;
    let wrong = gpu.shared_word()?;
    let mut rates = Vec::with_capacity(pipelines.len());
    for (pipeline, (_, inputs, sums)) in pipelines.iter().zip(MATRIX_KERNELS) {
        let width = pipeline.thread_execution_width();
        let seconds = gpu.fastest_seconds(repeats, |encoder| {
            encoder.set_compute_pipeline_state(pipeline);
            encoder.set_buffer(Some(&*wrong), 0, 0);
            encoder.set_bytes(&1u32.to_ne_bytes(), 1);
            encoder.set_bytes(&MATRIX_ROUNDS.to_ne_bytes(), 2);
            encoder.dispatch_threadgroups(MTLSize::new(MATRIX_GROUPS, 1, 1), MTLSize::new(width, 1, 1));
        })?;
        // SAFETY: The buffer holds one word, and its commands are done.
        if unsafe { wrong.contents().cast::<u32>().read_volatile() } != 0 {
            return Err(RooflineError::WrongResult {
                inputs,
                sums,
            });
        }
        let products = MATRIX_GROUPS * MATRIX_ROUNDS as usize * MATRIX_PRODUCTS;
        rates.push(MatrixRate {
            inputs,
            sums,
            gmacs: (products * rows * columns * depth) as f64 / seconds / 1e9,
        });
    }
    Ok(rates)
}

fn staging(
    gpu: &Gpu,
    repeats: NonZeroUsize,
) -> Result<Vec<Staging>, Error> {
    let source = format!("#define BLOCK_BYTES {STAGED_BLOCK_BYTES}\n{}", include_str!("staging.metal"));
    let data = gpu.private_buffer(STAGED_BLOCK_BYTES * STAGED_BLOCKS)?;
    let mut staging = Vec::new();
    for (values, kernels) in STAGING_KERNELS {
        let pipelines = gpu.pipelines(&source, None, &kernels)?;
        for reads in Staging::READS {
            let seconds = |pipeline| {
                gpu.fastest_seconds(repeats, |encoder| {
                    encoder.set_compute_pipeline_state(pipeline);
                    encoder.set_buffer(Some(&*data), 0, 0);
                    encoder.set_bytes(&reads.to_ne_bytes(), 1);
                    encoder.set_threadgroup_memory_length(STAGED_BLOCK_BYTES, 0);
                    let groups = MTLSize::new(STAGED_READS / reads as usize, 1, 1);
                    encoder.dispatch_threadgroups(groups, MTLSize::new(THREADGROUP_WIDTH, 1, 1));
                })
            };
            staging.push(Staging {
                values,
                reads,
                time_ratio: seconds(&pipelines[1])? / seconds(&pipelines[0])?,
            });
        }
    }
    Ok(staging)
}
