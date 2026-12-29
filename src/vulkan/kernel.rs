use std::ffi::CString;

use ash::vk;

use crate::{
    shader::Error,
    vulkan::{ShaderDevice, module::Module},
};

/// A compute pipeline made from a module, with everything that its bindings need.
pub struct Kernel<'a> {
    device: &'a ShaderDevice,
    pub sets: Vec<vk::DescriptorSetLayout>,
    pub layout: vk::PipelineLayout,
    pub pipeline: vk::Pipeline,
}

impl<'a> Kernel<'a> {
    pub fn new(
        device: &'a ShaderDevice,
        module: &Module,
        function: &str,
        flags: vk::PipelineCreateFlags,
        cache: vk::PipelineCache,
    ) -> Result<Self, Error> {
        let bindings = module.bindings()?;
        let sets = bindings.iter().map(|binding| binding.set + 1).max().unwrap_or(0);
        let mut data = Vec::new();
        let mut entries = Vec::new();
        for (id, value) in &module.specialized {
            entries.push(
                vk::SpecializationMapEntry::default().constant_id(*id).offset(data.len() as u32).size(value.len()),
            );
            data.extend(value);
        }
        let specialization = vk::SpecializationInfo::default().map_entries(&entries).data(&data);
        let name = CString::new(function).map_err(|_| Error::MissingFunction(function.to_owned()))?;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(device.gpu.properties.limits.max_push_constants_size)];
        let mut kernel = Self {
            device,
            sets: Vec::new(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
        };
        // SAFETY: The structures outlive the calls. What was made goes away with `kernel` if a call fails, and the shader
        // module as soon as the pipeline exists.
        unsafe {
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
                kernel.sets.push(device.raw.create_descriptor_set_layout(&info, None)?);
            }
            let info = vk::PipelineLayoutCreateInfo::default().set_layouts(&kernel.sets).push_constant_ranges(&push);
            kernel.layout = device.raw.create_pipeline_layout(&info, None)?;
            let info = vk::ShaderModuleCreateInfo::default().code(&module.words);
            let shader = device.raw.create_shader_module(&info, None)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(shader)
                .name(&name)
                .specialization_info(&specialization);
            let info = [vk::ComputePipelineCreateInfo::default().flags(flags).stage(stage).layout(kernel.layout)];
            let created = device.raw.create_compute_pipelines(cache, &info, None);
            device.raw.destroy_shader_module(shader, None);
            kernel.pipeline = created.map_err(|(_, error)| error)?[0];
        }
        Ok(kernel)
    }
}

impl Drop for Kernel<'_> {
    fn drop(&mut self) {
        // SAFETY: Callers wait for their commands, so nothing uses these. Null handles are allowed.
        unsafe {
            self.device.raw.destroy_pipeline(self.pipeline, None);
            self.device.raw.destroy_pipeline_layout(self.layout, None);
            for &set in &self.sets {
                self.device.raw.destroy_descriptor_set_layout(set, None);
            }
        }
    }
}
