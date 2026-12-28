use std::num::NonZeroUsize;

use metal::prelude::{
    MTLBuffer, MTLCommandBuffer, MTLCommandBufferExt, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLDevice, MTLDeviceExt, MTLLibraryExt, MTLResourceOptions, ProtocolObject, Retained,
};

use crate::bandwidth::Error;

/// GPU time to spend on a probe: clocks need tens of milliseconds to rise, but a much longer load heats the chip and
/// lowers them again.
const SHORTEST_BUSY_SECONDS: f64 = 0.3;

/// The default device and a queue, for timing small probes.
pub struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
}

impl Gpu {
    pub fn new() -> Result<Self, Error> {
        let device = <dyn MTLDevice>::system_default().ok_or(Error::NoDevice)?;
        let queue = device.new_command_queue().ok_or(Error::Allocation("command queue"))?;
        Ok(Self {
            device,
            queue,
        })
    }

    pub fn name(&self) -> String {
        self.device.name()
    }

    pub fn pipelines(
        &self,
        source: &str,
        functions: &[&str],
    ) -> Result<Vec<Retained<ProtocolObject<dyn MTLComputePipelineState>>>, Error> {
        let library = self.device.new_library_with_source(source, None)?;
        functions
            .iter()
            .map(|&name| {
                let function = library.new_function(name).ok_or_else(|| Error::MissingFunction(name.to_owned()))?;
                Ok(self.device.new_compute_pipeline_state_with_function(&function)?)
            })
            .collect()
    }

    pub fn private_buffer(
        &self,
        length: usize,
    ) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, Error> {
        self.device.new_buffer(length, MTLResourceOptions::STORAGE_MODE_PRIVATE).ok_or(Error::Allocation("buffer"))
    }

    pub fn timed(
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
        let (begin, end) =
            command_buffer.gpu_start_time().zip(command_buffer.gpu_end_time()).ok_or(Error::MissingTimestamps)?;
        Ok(end - begin)
    }

    /// The fastest of at least `repeats` runs.
    pub fn fastest_seconds(
        &self,
        repeats: NonZeroUsize,
        encode: impl Fn(&ProtocolObject<dyn MTLComputeCommandEncoder>),
    ) -> Result<f64, Error> {
        let mut fastest = f64::INFINITY;
        let mut busy = 0.0;
        let mut runs = 0;
        while runs < repeats.get() || busy < SHORTEST_BUSY_SECONDS {
            let seconds = self.timed(&encode)?;
            fastest = fastest.min(seconds);
            busy += seconds;
            runs += 1;
        }
        Ok(fastest)
    }
}
