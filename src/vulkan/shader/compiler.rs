use std::{
    borrow::Cow,
    ffi::{CStr, CString},
};

use ash::{Device, ext, khr, vk};

use crate::vulkan::{
    Bfloat16Features, Driver,
    shader::{Error, MachineCode, Program, Spill, Statistic, module::Module},
};

const LOCAL_MEMORY: &str = "Local Memory Size";
const SHARED_MEMORY: &str = "Shared Memory Size";
/// NVIDIA rounds shared memory up to this many bytes.
const SHARED_MEMORY_STEP: u64 = 16;

/// A device with every shader feature turned on that the GPU has and this crate knows.
pub struct Compiler {
    device: Device,
    statistics: khr::pipeline_executable_properties::Device,
    is_nvidia: bool,
    push_constant_bytes: u32,
    pub device_name: String,
    pub driver_name: String,
    /// Last, because the device has to go first.
    _driver: Driver,
}

fn text(name: Result<&CStr, impl Sized>) -> String {
    name.map(|name| name.to_string_lossy()).unwrap_or(Cow::Borrowed("unknown")).into_owned()
}

impl Compiler {
    pub fn new() -> Result<Self, Error> {
        let driver = Driver::load()?;
        let gpu = driver.fastest_gpu()?;
        if !gpu.has(khr::pipeline_executable_properties::NAME) {
            return Err(Error::NoStatistics);
        }
        let mut v11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut executable = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
        let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let mut bfloat16 = Bfloat16Features::new(false);
        let mut atomic_float = vk::PhysicalDeviceShaderAtomicFloatFeaturesEXT::default();
        let mut names = vec![khr::pipeline_executable_properties::NAME.as_ptr()];
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut v11)
            .push_next(&mut v12)
            .push_next(&mut v13)
            .push_next(&mut executable);
        if gpu.has(khr::cooperative_matrix::NAME) {
            names.push(khr::cooperative_matrix::NAME.as_ptr());
            features = features.push_next(&mut matrix);
        }
        if gpu.has(Bfloat16Features::EXTENSION) {
            names.push(Bfloat16Features::EXTENSION.as_ptr());
            features = features.push_next(&mut bfloat16);
        }
        if gpu.has(ext::shader_atomic_float::NAME) {
            names.push(ext::shader_atomic_float::NAME.as_ptr());
            features = features.push_next(&mut atomic_float);
        }
        let mut driver_properties = vk::PhysicalDeviceDriverProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver_properties);
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(gpu.family).queue_priorities(&[1.0])];
        // SAFETY: The structures outlive the calls, the GPU comes from this instance, and it has the extensions.
        let device = unsafe {
            driver.instance.get_physical_device_properties2(gpu.raw, &mut properties);
            driver.instance.get_physical_device_features2(gpu.raw, &mut features);
            // Bounds checks would change the code, and hardly any program asks for them.
            features.features.robust_buffer_access = vk::FALSE;
            let info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&names)
                .push_next(&mut features);
            driver.instance.create_device(gpu.raw, &info, None)?
        };
        Ok(Self {
            statistics: khr::pipeline_executable_properties::Device::new(&driver.instance, &device),
            device,
            is_nvidia: driver_properties.driver_id == vk::DriverId::NVIDIA_PROPRIETARY,
            push_constant_bytes: gpu.properties.limits.max_push_constants_size,
            device_name: gpu.name,
            driver_name: format!(
                "{} {}",
                text(driver_properties.driver_name_as_c_str()),
                text(driver_properties.driver_info_as_c_str())
            ),
            _driver: driver,
        })
    }

    pub fn compile(
        &self,
        module: &Module,
        function: &str,
        constants: &[(u32, Vec<u8>)],
        shared_memory_bytes: Option<u64>,
    ) -> Result<(Vec<Program>, Option<MachineCode>), Error> {
        let bindings = module.bindings()?;
        let sets = bindings.iter().map(|binding| binding.set + 1).max().unwrap_or(0);
        let mut data = Vec::new();
        let mut entries = Vec::new();
        for (id, value) in constants {
            entries.push(
                vk::SpecializationMapEntry::default().constant_id(*id).offset(data.len() as u32).size(value.len()),
            );
            data.extend(value);
        }
        let specialization = vk::SpecializationInfo::default().map_entries(&entries).data(&data);
        let name = CString::new(function).map_err(|_| Error::MissingFunction(function.to_owned()))?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(self.push_constant_bytes)];
        // SAFETY: The structures outlive the calls. The objects go away with the device if a call fails, and the
        // process soon after.
        unsafe {
            let mut layouts = Vec::new();
            for set in 0..sets {
                let bindings: Vec<_> = bindings
                    .iter()
                    .filter(|binding| binding.set == set)
                    .map(|binding| {
                        vk::DescriptorSetLayoutBinding::default()
                            .binding(binding.binding)
                            .descriptor_type(binding.kind)
                            .descriptor_count(binding.count)
                            .stage_flags(vk::ShaderStageFlags::COMPUTE)
                    })
                    .collect();
                let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
                layouts.push(self.device.create_descriptor_set_layout(&info, None)?);
            }
            let info = vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts).push_constant_ranges(&push);
            let layout = self.device.create_pipeline_layout(&info, None)?;
            let info = vk::ShaderModuleCreateInfo::default().code(&module.words);
            let shader = self.device.create_shader_module(&info, None)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(shader)
                .name(&name)
                .specialization_info(&specialization);
            let info = [vk::ComputePipelineCreateInfo::default()
                .flags(vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR)
                .stage(stage)
                .layout(layout)];
            let cache = self.device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None)?;
            let created = self.device.create_compute_pipelines(cache, &info, None);
            let pipeline = created.map_err(|(_, error)| error)?[0];
            let programs = self.programs(pipeline, shared_memory_bytes);
            let entries = self.device.get_pipeline_cache_data(cache);
            self.device.destroy_pipeline_cache(cache, None);
            self.device.destroy_pipeline(pipeline, None);
            self.device.destroy_shader_module(shader, None);
            self.device.destroy_pipeline_layout(layout, None);
            for layout in layouts {
                self.device.destroy_descriptor_set_layout(layout, None);
            }
            let machine_code = if self.is_nvidia {
                MachineCode::read(&entries?, &self.device_name)?
            } else {
                None
            };
            Ok((programs?, machine_code))
        }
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

impl Drop for Compiler {
    fn drop(&mut self) {
        // SAFETY: `compile` destroys everything it makes, unless a call fails.
        unsafe { self.device.destroy_device(None) };
    }
}
