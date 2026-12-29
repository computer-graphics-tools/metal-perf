use std::time::Instant;

use ash::{Device, khr, vk};

use crate::{
    roofline::vulkan::{error::Error, pipeline::Pipeline},
    vulkan::{Bfloat16Features, Driver},
};

/// The push constants of every kernel.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Push {
    pub source: u64,
    pub result: u64,
    pub rounds: u32,
    /// Always 1, which the compiler cannot know.
    pub one: u32,
}

/// A product of `size[0]` rows by `size[1]` columns over `size[2]` inputs that the matrix units compute in one subgroup.
pub struct MatrixShape {
    pub size: [u32; 3],
    pub inputs: vk::ComponentTypeKHR,
    pub sums: vk::ComponentTypeKHR,
}

/// The fastest kind of GPU in this machine and a queue, for timing small probes.
pub struct Gpu {
    _driver: Driver,
    memory: vk::PhysicalDeviceMemoryProperties,
    pool: vk::CommandPool,
    queue: vk::Queue,
    fence: vk::Fence,
    pub device: Device,
    pub layout: vk::PipelineLayout,
    pub name: String,
    pub subgroup_size: u32,
    pub largest_buffer: u64,
    pub most_groups: u32,
    pub matrix_shapes: Vec<MatrixShape>,
}

impl Gpu {
    pub fn new() -> Result<Self, Error> {
        let driver = Driver::load(&[])?;
        let physical = driver.fastest_gpu()?;
        let instance = &driver.instance;
        // SAFETY: Every structure below outlives the call that reads it, and all handles come from this instance.
        unsafe {
            let has_matrix = physical.has(khr::cooperative_matrix::NAME);
            let has_bfloat16 = has_matrix && physical.has(Bfloat16Features::EXTENSION);

            let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
            let mut bfloat16 = Bfloat16Features::new(false);
            let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
            let mut supported = vk::PhysicalDeviceFeatures2::default().push_next(&mut v12);
            if has_matrix {
                supported = supported.push_next(&mut matrix);
            }
            if has_bfloat16 {
                supported = supported.push_next(&mut bfloat16);
            }
            instance.get_physical_device_features2(physical.raw, &mut supported);
            if v12.shader_float16 == vk::FALSE {
                return Err(Error::NoFloat16);
            }
            let has_matrix = matrix.cooperative_matrix & v12.shader_int8 == vk::TRUE;
            let has_bfloat16 = has_matrix && bfloat16.cooperative_matrix == vk::TRUE;

            let mut properties11 = vk::PhysicalDeviceVulkan11Properties::default();
            let mut properties13 = vk::PhysicalDeviceVulkan13Properties::default();
            instance.get_physical_device_properties2(
                physical.raw,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut properties11).push_next(&mut properties13),
            );
            let mut matrix_shapes = Vec::new();
            if has_matrix {
                let api = khr::cooperative_matrix::Instance::new(&driver.entry, instance);
                for shape in api.get_physical_device_cooperative_matrix_properties(physical.raw)? {
                    if shape.scope == vk::ScopeKHR::SUBGROUP
                        && shape.a_type == shape.b_type
                        && shape.c_type == shape.result_type
                        && shape.saturating_accumulation == vk::FALSE
                        && (has_bfloat16 || shape.a_type != Bfloat16Features::COMPONENT_TYPE)
                    {
                        matrix_shapes.push(MatrixShape {
                            size: [shape.m_size, shape.n_size, shape.k_size],
                            inputs: shape.a_type,
                            sums: shape.c_type,
                        });
                    }
                }
            }

            let mut v12 = vk::PhysicalDeviceVulkan12Features::default()
                .buffer_device_address(true)
                .shader_float16(true)
                .shader_int8(has_matrix)
                .vulkan_memory_model(has_matrix);
            let mut v13 = vk::PhysicalDeviceVulkan13Features::default()
                .synchronization2(true)
                .maintenance4(true)
                .subgroup_size_control(has_matrix)
                .compute_full_subgroups(has_matrix);
            let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default().cooperative_matrix(true);
            let mut bfloat16 = Bfloat16Features::new(true);
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(physical.family)
                .queue_priorities(&priorities)];
            let mut names = Vec::new();
            let mut info =
                vk::DeviceCreateInfo::default().queue_create_infos(&queues).push_next(&mut v12).push_next(&mut v13);
            if has_matrix {
                names.push(khr::cooperative_matrix::NAME.as_ptr());
                info = info.push_next(&mut matrix);
            }
            if has_bfloat16 {
                names.push(Bfloat16Features::EXTENSION.as_ptr());
                info = info.push_next(&mut bfloat16);
            }
            let device = instance.create_device(physical.raw, &info.enabled_extension_names(&names), None)?;
            let push = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(size_of::<Push>() as u32)];
            let mut gpu = Self {
                memory: instance.get_physical_device_memory_properties(physical.raw),
                pool: vk::CommandPool::null(),
                queue: device.get_device_queue(physical.family, 0),
                fence: vk::Fence::null(),
                layout: vk::PipelineLayout::null(),
                name: physical.name,
                subgroup_size: properties11.subgroup_size,
                largest_buffer: properties11.max_memory_allocation_size.min(properties13.max_buffer_size),
                most_groups: physical.properties.limits.max_compute_work_group_count[0],
                matrix_shapes,
                device,
                _driver: driver,
            };
            gpu.pool = gpu.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(physical.family)
                    .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                None,
            )?;
            gpu.fence = gpu.device.create_fence(&vk::FenceCreateInfo::default(), None)?;
            gpu.layout = gpu
                .device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push), None)?;
            Ok(gpu)
        }
    }

    pub fn memory_types(&self) -> &[vk::MemoryType] {
        self.memory.memory_types_as_slice()
    }

    /// Seconds for `passes` runs of `groups` groups, each after the one before, from submission to completion.
    pub fn timed(
        &self,
        pipeline: &Pipeline,
        push: Push,
        groups: u32,
        passes: u32,
    ) -> Result<f64, Error> {
        let mut bytes = [0u8; size_of::<Push>()];
        bytes[..8].copy_from_slice(&push.source.to_ne_bytes());
        bytes[8..16].copy_from_slice(&push.result.to_ne_bytes());
        bytes[16..20].copy_from_slice(&push.rounds.to_ne_bytes());
        bytes[20..].copy_from_slice(&push.one.to_ne_bytes());
        let barrier = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE)];
        // SAFETY: The commands finish before this returns, so the pool can be reset. `push` holds addresses of live
        // buffers that cover all groups.
        unsafe {
            self.device.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())?;
            let allocation = vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1);
            let commands = self.device.allocate_command_buffers(&allocation)?;
            let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device.begin_command_buffer(commands[0], &begin)?;
            self.device.cmd_bind_pipeline(commands[0], vk::PipelineBindPoint::COMPUTE, pipeline.raw);
            self.device.cmd_push_constants(commands[0], self.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            for _ in 0..passes {
                self.device.cmd_dispatch(commands[0], groups, 1, 1);
                self.device
                    .cmd_pipeline_barrier2(commands[0], &vk::DependencyInfo::default().memory_barriers(&barrier));
            }
            let to_host = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)];
            self.device.cmd_pipeline_barrier2(commands[0], &vk::DependencyInfo::default().memory_barriers(&to_host));
            self.device.end_command_buffer(commands[0])?;
            self.device.reset_fences(&[self.fence])?;
            let start = Instant::now();
            let submit = [vk::SubmitInfo::default().command_buffers(&commands)];
            self.device.queue_submit(self.queue, &submit, self.fence)?;
            self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            let seconds = start.elapsed().as_secs_f64();
            self.device.free_command_buffers(self.pool, &commands);
            Ok(seconds)
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: Buffers and pipelines borrow the GPU, so they are gone, and `timed` waited for its commands.
        unsafe {
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}
