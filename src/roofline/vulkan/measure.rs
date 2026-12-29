use std::num::NonZeroUsize;

use ash::vk;

use crate::{
    roofline::{
        ChipLimits, Error as RooflineError, MatrixRate, Number, Staging,
        vulkan::{
            error::Error,
            gpu::{Gpu, Push},
            pipeline::Pipeline,
        },
    },
    vulkan::{Bfloat16Features, Buffer},
};

/// Long enough for the clocks to rise and for the submission not to count, short enough not to block a desktop.
const SHORTEST_SECONDS: f64 = 0.1;
/// Enough to fill every core several times. With more of them, setup weighs more than the rounds on phones.
const GROUPS: u32 = 1_024;
/// What the kernels do: bytes per group, and operations per thread or tile in one round.
const GROUP_BYTES: u64 = 65_536;
const FLOPS_PER_GROUP: f64 = 256.0 * 16.0 * 8.0 * 2.0;
const PRODUCTS_PER_ROUND: f64 = 16.0;
const SMALL_BUFFER_BYTES: u64 = 256;
/// The blocks of 16 KiB in `staging.comp`, few enough for the caches, so that DRAM does not hide the difference.
const STAGED_BYTES: u64 = 16 * GROUP_BYTES;
const STAGED_READS: u32 = 1 << 15;
const STAGING_KERNELS: [(Number, [&[u8]; 2]); 2] = [
    (Number::Fp32, [include_bytes!("kernels/direct_fp32.spv"), include_bytes!("kernels/copied_fp32.spv")]),
    (Number::Fp16, [include_bytes!("kernels/direct_fp16.spv"), include_bytes!("kernels/copied_fp16.spv")]),
];

struct MatrixKernel {
    spirv: &'static [u8],
    inputs: (Number, vk::ComponentTypeKHR),
    sums: (Number, vk::ComponentTypeKHR),
}

const MATRIX_KERNELS: [MatrixKernel; 4] = [
    MatrixKernel {
        spirv: include_bytes!("kernels/matrix_int8.spv"),
        inputs: (Number::Int8, vk::ComponentTypeKHR::SINT8),
        sums: (Number::Int32, vk::ComponentTypeKHR::SINT32),
    },
    MatrixKernel {
        spirv: include_bytes!("kernels/matrix_fp16.spv"),
        inputs: (Number::Fp16, vk::ComponentTypeKHR::FLOAT16),
        sums: (Number::Fp16, vk::ComponentTypeKHR::FLOAT16),
    },
    MatrixKernel {
        spirv: include_bytes!("kernels/matrix_fp16_fp32.spv"),
        inputs: (Number::Fp16, vk::ComponentTypeKHR::FLOAT16),
        sums: (Number::Fp32, vk::ComponentTypeKHR::FLOAT32),
    },
    MatrixKernel {
        spirv: include_bytes!("kernels/matrix_bf16_fp32.spv"),
        inputs: (Number::Bf16, Bfloat16Features::COMPONENT_TYPE),
        sums: (Number::Fp32, vk::ComponentTypeKHR::FLOAT32),
    },
];

/// The least seconds that one of many steps takes. `run` does a number of steps and returns their seconds.
fn seconds_per_step(
    repeats: NonZeroUsize,
    run: impl Fn(u32) -> Result<f64, Error>,
) -> Result<f64, Error> {
    let mut steps = 1u32;
    let mut fastest = f64::INFINITY;
    let mut remaining = repeats.get();
    while remaining > 0 {
        let seconds = run(steps)?;
        if seconds >= SHORTEST_SECONDS {
            fastest = fastest.min(seconds / f64::from(steps));
            remaining -= 1;
            continue;
        }
        if steps == u32::MAX {
            return Err(Error::NoTime);
        }
        steps = (f64::from(steps) * (1.25 * SHORTEST_SECONDS / seconds).clamp(1.25, 8.0)).ceil() as u32;
    }
    Ok(fastest)
}

impl ChipLimits {
    /// Keeps the fastest of `repeats` runs of every probe; `gib` is the buffer size for the memory probes.
    pub fn measure(
        gib: f64,
        repeats: NonZeroUsize,
    ) -> Result<Self, RooflineError> {
        let gpu = Gpu::new()?;
        let memory_groups = (gib * (1u64 << 30) as f64) as u64 / GROUP_BYTES;
        let bytes = memory_groups * GROUP_BYTES;
        if memory_groups == 0 || memory_groups > u64::from(gpu.most_groups) || bytes > gpu.largest_buffer {
            return Err(Error::BufferSize(gib).into());
        }
        let memory_groups = memory_groups as u32;
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let buffer = |bytes, properties| -> Result<Buffer, Error> {
            Ok(Buffer::new(&gpu.device, gpu.memory_types(), bytes, vk::BufferUsageFlags::empty(), properties)?)
        };
        let result = buffer(SMALL_BUFFER_BYTES, visible)?;
        let push = |rounds| Push {
            source: 0,
            result: result.address,
            rounds,
            one: 1,
        };

        // Drivers may compress memory that was never written.
        let fill = Pipeline::new(&gpu, include_bytes!("kernels/fill.spv"), &[])?;
        let [read_gbs, copy_gbs] = {
            let source = buffer(bytes, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let target = buffer(bytes, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let push = |result| Push {
                source: source.address,
                result,
                rounds: 1,
                one: 1,
            };
            gpu.timed(&fill, push(result.address), memory_groups, 1)?;
            let rate = |spirv: &[u8], result, moved: u64| -> Result<f64, Error> {
                let pipeline = Pipeline::new(&gpu, spirv, &[])?;
                let seconds =
                    seconds_per_step(repeats, |passes| gpu.timed(&pipeline, push(result), memory_groups, passes))?;
                Ok(moved as f64 / seconds / 1e9)
            };
            [
                rate(include_bytes!("kernels/read.spv"), result.address, bytes)?,
                rate(include_bytes!("kernels/copy.spv"), target.address, 2 * bytes)?,
            ]
        };

        let peak_gflops = |spirv: &[u8]| -> Result<f64, Error> {
            let pipeline = Pipeline::new(&gpu, spirv, &[])?;
            let seconds = seconds_per_step(repeats, |rounds| gpu.timed(&pipeline, push(rounds), GROUPS, 1))?;
            Ok(f64::from(GROUPS) * FLOPS_PER_GROUP / seconds / 1e9)
        };
        let fp32_gflops = peak_gflops(include_bytes!("kernels/fma32.spv"))?;
        let fp16_gflops = peak_gflops(include_bytes!("kernels/fma16.spv"))?;

        let mut staging = Vec::new();
        let blocks = buffer(STAGED_BYTES, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let push = |rounds| Push {
            source: blocks.address,
            ..push(rounds)
        };
        gpu.timed(&fill, push(1), (STAGED_BYTES / GROUP_BYTES) as u32, 1)?;
        for (values, kernels) in STAGING_KERNELS {
            for reads in Staging::READS {
                let seconds = |spirv| {
                    let pipeline = Pipeline::new(&gpu, spirv, &[])?;
                    seconds_per_step(repeats, |passes| gpu.timed(&pipeline, push(reads), STAGED_READS / reads, passes))
                };
                staging.push(Staging {
                    values,
                    reads,
                    time_ratio: seconds(kernels[1])? / seconds(kernels[0])?,
                });
            }
        }

        let mut matrix = Vec::new();
        for kernel in MATRIX_KERNELS {
            let mut gmacs = 0.0f64;
            for shape in &gpu.matrix_shapes {
                if (shape.inputs, shape.sums) != (kernel.inputs.1, kernel.sums.1) {
                    continue;
                }
                let [rows, columns, depth] = shape.size;
                let constants = [gpu.subgroup_size, rows, columns, depth];
                let pipeline = Pipeline::new(&gpu, kernel.spirv, &constants)?;
                result.take_word().map_err(Error::from)?;
                let seconds = seconds_per_step(repeats, |rounds| gpu.timed(&pipeline, push(rounds), GROUPS, 1))?;
                if result.take_word().map_err(Error::from)? != 0 {
                    return Err(RooflineError::WrongResult {
                        inputs: kernel.inputs.0,
                        sums: kernel.sums.0,
                    });
                }
                let products: f64 = [rows, columns, depth, GROUPS].map(f64::from).iter().product();
                gmacs = gmacs.max(PRODUCTS_PER_ROUND * products / seconds / 1e9);
            }
            if gmacs > 0.0 {
                matrix.push(MatrixRate {
                    inputs: kernel.inputs.0,
                    sums: kernel.sums.0,
                    gmacs,
                });
            }
        }
        Ok(ChipLimits {
            device: gpu.name.clone(),
            fp32_gflops,
            fp16_gflops,
            read_gbs,
            copy_gbs,
            matrix,
            staging,
        })
    }
}
