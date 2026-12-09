use std::{num::NonZeroUsize, ptr::NonNull};

use clap::Args;
use metal::prelude::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferExt, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLDevice, MTLDeviceExt, MTLLibraryExt, MTLResourceOptions, MTLSize, MetalError,
    ProtocolObject, Retained,
};
use serde::Serialize;

const THREADGROUP_WIDTH: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no Metal device is available")]
    NoDevice,
    #[error("Metal could not create a {0}")]
    Allocation(&'static str),
    #[error("the probe library has no function `{0}`")]
    MissingFunction(String),
    #[error("Metal error: {0}")]
    Metal(#[from] MetalError),
    #[error("the command buffer failed: {0}")]
    CommandBuffer(MetalError),
    #[error("invalid probe shape: {0}")]
    Shape(String),
    #[error("failed to serialize JSON output")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Args)]
pub struct BandwidthArgs {
    /// Size of each buffer in GiB; keep it well above the system-level cache
    #[arg(long, default_value_t = 2.0)]
    gib: f64,
    /// Grid sizes in threads; the kernels use grid-stride loops
    #[arg(long, value_delimiter = ',', default_values_t = [16384, 65536, 262144, 1048576])]
    threads: Vec<usize>,
    /// Timed runs per configuration; the fastest one is reported
    #[arg(long, default_value = "6")]
    repeats: NonZeroUsize,
    /// Emit structured JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Serialize)]
struct Measurement {
    operation: &'static str,
    threads: usize,
    bandwidth_gbs: f64,
    gpu_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
struct BandwidthReport {
    device: String,
    buffer_mib: usize,
    read_peak_gbs: f64,
    copy_peak_gbs: f64,
    measurements: Vec<Measurement>,
}

impl BandwidthArgs {
    pub fn run(&self) -> Result<(), Error> {
        let (bytes, count) = validate_probe_shape(self.gib, &self.threads)?;
        let gpu = Gpu::new()?;
        let pipelines = gpu.pipelines(include_str!("bandwidth.metal"), &["read4", "copy4"])?;
        let source = gpu.private_buffer(bytes)?;
        let destination = gpu.private_buffer(bytes)?;
        let sink = gpu.private_buffer(self.threads.iter().max().copied().unwrap_or(1) * 4)?;
        let device_name = gpu.name();
        let buffer_mib = bytes >> 20;

        if !self.json {
            println!("device: {device_name}, buffer: {buffer_mib} MiB");
        }

        let mut measurements = Vec::with_capacity(self.threads.len() * 2);
        let mut read_peak_gbs = 0.0f64;
        let mut copy_peak_gbs = 0.0f64;

        for (name, pipeline, output, moved) in
            [("read", &pipelines[0], &sink, bytes), ("copy", &pipelines[1], &destination, 2 * bytes)]
        {
            let mut peak = 0.0f64;
            for &threads in &self.threads {
                let seconds = gpu.fastest_seconds(self.repeats, |encoder| {
                    encoder.set_compute_pipeline_state(pipeline);
                    encoder.set_buffer(Some(&*source), 0, 0);
                    encoder.set_buffer(Some(&**output), 0, 1);
                    encoder.set_bytes(NonNull::from(&count).cast(), size_of::<u32>(), 2);
                    encoder.dispatch_threads(MTLSize::new(threads, 1, 1), MTLSize::new(THREADGROUP_WIDTH, 1, 1));
                })?;
                let bandwidth_gbs = moved as f64 / seconds / 1e9;
                let gpu_ms = seconds * 1e3;
                peak = peak.max(bandwidth_gbs);
                measurements.push(Measurement {
                    operation: name,
                    threads,
                    bandwidth_gbs,
                    gpu_ms,
                });
                if !self.json {
                    println!("{name} threads={threads:>8}: {bandwidth_gbs:7.1} GB/s ({gpu_ms:.2} ms)");
                }
            }
            if name == "read" {
                read_peak_gbs = peak;
            } else {
                copy_peak_gbs = peak;
            }
            if !self.json {
                println!("{name} peak: {peak:.1} GB/s");
            }
        }

        if self.json {
            let report = BandwidthReport {
                device: device_name,
                buffer_mib,
                read_peak_gbs,
                copy_peak_gbs,
                measurements,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Ok(())
    }
}

fn validate_probe_shape(
    gib: f64,
    threads: &[usize],
) -> Result<(usize, u32), Error> {
    if !gib.is_finite() || gib <= 0.0 {
        return Err(Error::Shape(format!("{gib} GiB must be a positive finite size")));
    }
    let bytes = (gib * (1u64 << 30) as f64) as usize / 16 * 16;
    let count = u32::try_from(bytes / 16)
        .ok()
        .filter(|&count| count > 0)
        .ok_or_else(|| Error::Shape(format!("{gib} GiB does not fit a 32-bit element count")))?;
    if threads.is_empty() || threads.iter().any(|&count| count == 0 || !count.is_multiple_of(THREADGROUP_WIDTH)) {
        return Err(Error::Shape(format!("thread counts must be positive multiples of {THREADGROUP_WIDTH}")));
    }
    Ok((bytes, count))
}

struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
}

impl Gpu {
    fn new() -> Result<Self, Error> {
        let device = <dyn MTLDevice>::system_default().ok_or(Error::NoDevice)?;
        let queue = device.new_command_queue().ok_or(Error::Allocation("command queue"))?;
        Ok(Self {
            device,
            queue,
        })
    }

    fn name(&self) -> String {
        self.device.name()
    }

    fn pipelines(
        &self,
        source: &str,
        functions: &[&str],
    ) -> Result<Vec<Retained<ProtocolObject<dyn MTLComputePipelineState>>>, Error> {
        let library = self.device.new_library_with_source(source, None)?;
        functions
            .iter()
            .map(|&name| {
                let function =
                    library.new_function_with_name(name).ok_or_else(|| Error::MissingFunction(name.to_owned()))?;
                Ok(self.device.new_compute_pipeline_state_with_function(&function)?)
            })
            .collect()
    }

    fn private_buffer(
        &self,
        length: usize,
    ) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, Error> {
        self.device.new_buffer(length, MTLResourceOptions::STORAGE_MODE_PRIVATE).ok_or(Error::Allocation("buffer"))
    }

    fn timed(
        &self,
        encode: impl Fn(&ProtocolObject<dyn MTLComputeCommandEncoder>),
    ) -> Result<f64, Error> {
        let command_buffer = self.queue.command_buffer().ok_or(Error::Allocation("command buffer"))?;
        let encoder = command_buffer.compute_command_encoder().ok_or(Error::Allocation("compute encoder"))?;
        encode(&encoder);
        encoder.end_encoding();
        command_buffer.commit();
        command_buffer.wait_until_completed();
        if let Some(error) = command_buffer.error() {
            return Err(Error::CommandBuffer(error));
        }
        Ok(command_buffer.gpu_end_time() - command_buffer.gpu_start_time())
    }

    fn fastest_seconds(
        &self,
        repeats: NonZeroUsize,
        encode: impl Fn(&ProtocolObject<dyn MTLComputeCommandEncoder>),
    ) -> Result<f64, Error> {
        let mut fastest = f64::INFINITY;
        for _ in 0..repeats.get() {
            fastest = fastest.min(self.timed(&encode)?);
        }
        Ok(fastest)
    }
}

#[cfg(test)]
mod tests {
    use crate::bandwidth::validate_probe_shape;

    #[test]
    fn validates_shape_inputs() {
        let (bytes, count) = validate_probe_shape(1.0, &[1024, 16384]).expect("valid 1 GiB shape");
        assert_eq!(bytes, 1usize << 30);
        assert_eq!(count, 1u32 << 26);
        assert!(validate_probe_shape(0.0, &[1024]).is_err());
        assert!(validate_probe_shape(-1.0, &[1024]).is_err());
        assert!(validate_probe_shape(f64::NAN, &[1024]).is_err());
        assert!(validate_probe_shape(1.0, &[512]).is_err());
        assert!(validate_probe_shape(1.0, &[]).is_err());
    }
}
