use std::{borrow::Cow, ffi::CStr};

use ash::{khr, vk};

use crate::vulkan::{
    Driver, Kernel, Module, ShaderDevice,
    shader::{Error, MachineCode, Program, Spill, Statistic},
};

const LOCAL_MEMORY: &str = "Local Memory Size";
const SHARED_MEMORY: &str = "Shared Memory Size";
/// NVIDIA rounds shared memory up to this many bytes.
const SHARED_MEMORY_STEP: u64 = 16;

pub struct Compiler {
    statistics: khr::pipeline_executable_properties::Device,
    is_nvidia: bool,
    pub driver_name: String,
    pub device: ShaderDevice,
}

fn text(name: Result<&CStr, impl Sized>) -> String {
    name.map(|name| name.to_string_lossy()).unwrap_or(Cow::Borrowed("unknown")).into_owned()
}

impl Compiler {
    pub fn new() -> Result<Self, Error> {
        let driver = Driver::load(&[])?;
        let gpu = driver.fastest_gpu()?;
        if !gpu.has(khr::pipeline_executable_properties::NAME) {
            return Err(Error::NoStatistics);
        }
        let mut driver_properties = vk::PhysicalDeviceDriverProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver_properties);
        // SAFETY: The structures outlive the call, and the GPU comes from this instance.
        unsafe { driver.instance.get_physical_device_properties2(gpu.raw, &mut properties) };
        let device = ShaderDevice::new(driver, gpu, &[])?;
        Ok(Self {
            statistics: khr::pipeline_executable_properties::Device::new(&device.driver.instance, &device.raw),
            is_nvidia: driver_properties.driver_id == vk::DriverId::NVIDIA_PROPRIETARY,
            driver_name: format!(
                "{} {}",
                text(driver_properties.driver_name_as_c_str()),
                text(driver_properties.driver_info_as_c_str())
            ),
            device,
        })
    }

    pub fn compile(
        &self,
        module: &Module,
        function: &str,
    ) -> Result<(Vec<Program>, Option<MachineCode>), Error> {
        let device = &self.device.raw;
        // SAFETY: The device exists.
        let cache = unsafe { device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }?;
        let kernel =
            Kernel::new(&self.device, module, function, vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR, cache);
        // SAFETY: The cache comes from this device, and pipelines do not need the cache that they were made with.
        let entries = unsafe {
            let entries = device.get_pipeline_cache_data(cache);
            device.destroy_pipeline_cache(cache, None);
            entries
        };
        let programs = self.programs(kernel?.pipeline, module.shared_memory_bytes())?;
        let machine_code = if self.is_nvidia {
            MachineCode::read(&entries?, &self.device.gpu.name)?
        } else {
            None
        };
        Ok((programs, machine_code))
    }

    fn programs(
        &self,
        pipeline: vk::Pipeline,
        shared_memory_bytes: Option<u64>,
    ) -> Result<Vec<Program>, Error> {
        // SAFETY: The pipeline is alive and was made with its statistics.
        let executables = unsafe {
            self.statistics.get_pipeline_executable_properties(&vk::PipelineInfoKHR::default().pipeline(pipeline))?
        };
        let mut programs = Vec::new();
        for (index, executable) in (0..).zip(&executables) {
            let info = vk::PipelineExecutableInfoKHR::default().pipeline(pipeline).executable_index(index);
            // SAFETY: As above, and the index is one of the executables.
            let statistics = unsafe { self.statistics.get_pipeline_executable_statistics(&info)? };
            let statistics: Vec<_> = statistics.iter().map(|statistic| self.statistic(statistic)).collect();
            let value =
                |name| statistics.iter().find(|statistic| statistic.name == name).map(|found| found.value as u64);
            let spill = self.is_nvidia.then(|| {
                Some(Spill {
                    local_bytes_per_thread: value(LOCAL_MEMORY)?,
                    shared_bytes_per_group: value(SHARED_MEMORY)?
                        .saturating_sub(shared_memory_bytes?.next_multiple_of(SHARED_MEMORY_STEP)),
                })
            });
            programs.push(Program {
                name: text(executable.name_as_c_str()),
                subgroup_size: executable.subgroup_size,
                spill: spill.flatten(),
                statistics,
            });
        }
        Ok(programs)
    }

    fn statistic(
        &self,
        statistic: &vk::PipelineExecutableStatisticKHR,
    ) -> Statistic {
        let name = text(statistic.name_as_c_str());
        // SAFETY: The format tells which field the driver wrote.
        let value = unsafe {
            match statistic.format {
                vk::PipelineExecutableStatisticFormatKHR::BOOL32 => f64::from(statistic.value.b32),
                vk::PipelineExecutableStatisticFormatKHR::INT64 => statistic.value.i64 as f64,
                vk::PipelineExecutableStatisticFormatKHR::FLOAT64 => statistic.value.f64,
                // NVIDIA's driver puts another number into the upper half of this one.
                _ if self.is_nvidia && name == LOCAL_MEMORY => f64::from(statistic.value.u64 as u32),
                _ => statistic.value.u64 as f64,
            }
        };
        Statistic {
            name,
            description: text(statistic.description_as_c_str()),
            value,
        }
    }
}
