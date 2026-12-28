use ash::vk;

use crate::roofline::vulkan::{error::Error, gpu::Gpu};

pub struct Pipeline<'a> {
    gpu: &'a Gpu,
    pub raw: vk::Pipeline,
}

impl<'a> Pipeline<'a> {
    /// `constants` get the ids 0, 1, 2 and so on. A kernel with constants needs full subgroups.
    pub fn new(
        gpu: &'a Gpu,
        spirv: &[u8],
        constants: &[u32],
    ) -> Result<Self, Error> {
        let words: Vec<u32> = spirv.as_chunks().0.iter().map(|&word| u32::from_le_bytes(word)).collect();
        let entries: Vec<_> = (0..constants.len() as u32)
            .map(|id| vk::SpecializationMapEntry::default().constant_id(id).offset(id * 4).size(size_of::<u32>()))
            .collect();
        let data: Vec<u8> = constants.iter().flat_map(|constant| constant.to_ne_bytes()).collect();
        let specialization = vk::SpecializationInfo::default().map_entries(&entries).data(&data);
        let mut subgroups =
            vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(gpu.subgroup_size);
        // SAFETY: The words are one of this crate's validated kernels. The module outlives the pipeline's creation.
        unsafe {
            let module = gpu.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)?;
            let mut stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(c"main")
                .specialization_info(&specialization);
            if !constants.is_empty() {
                stage =
                    stage.flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS).push_next(&mut subgroups);
            }
            let info = [vk::ComputePipelineCreateInfo::default().stage(stage).layout(gpu.layout)];
            let created = gpu.device.create_compute_pipelines(vk::PipelineCache::null(), &info, None);
            gpu.device.destroy_shader_module(module, None);
            Ok(Self {
                gpu,
                raw: created.map_err(|(_, error)| error)?[0],
            })
        }
    }
}

impl Drop for Pipeline<'_> {
    fn drop(&mut self) {
        // SAFETY: `Gpu::timed` waits for its commands, so nothing uses the pipeline.
        unsafe { self.gpu.device.destroy_pipeline(self.raw, None) };
    }
}
