use ash::vk;

use crate::{
    counters::{Error, KernelRun, PushValue},
    vulkan::{Buffer, Kernel, Module, ShaderDevice},
};

/// A kernel with everything that it needs to run as often as the counters ask for.
pub struct Workload<'a> {
    device: &'a ShaderDevice,
    kernel: Kernel<'a>,
    buffers: Vec<Buffer<'a>>,
    descriptors: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    push: Vec<u8>,
    groups: [u32; 3],
    pool: vk::CommandPool,
    fence: vk::Fence,
    queue: vk::Queue,
}

impl<'a> Workload<'a> {
    pub fn new(
        device: &'a ShaderDevice,
        queue: vk::Queue,
        run: &KernelRun,
    ) -> Result<Self, Error> {
        let limits = &device.gpu.properties.limits;
        if run
            .groups
            .iter()
            .zip(limits.max_compute_work_group_count)
            .any(|(&groups, most)| groups == 0 || groups > most)
        {
            return Err(Error::Groups(limits.max_compute_work_group_count));
        }
        let (module, function) = Module::load(&run.shader)?;
        let kernel =
            Kernel::new(device, &module, &function, vk::PipelineCreateFlags::empty(), vk::PipelineCache::null())?;
        let mut workload = Self {
            device,
            kernel,
            buffers: Vec::new(),
            descriptors: vk::DescriptorPool::null(),
            sets: Vec::new(),
            push: Vec::new(),
            groups: run.groups,
            pool: vk::CommandPool::null(),
            fence: vk::Fence::null(),
            queue,
        };
        workload.bind(&module, run.buffer_bytes)?;
        for value in &run.push {
            let bytes = match value {
                PushValue::Buffer => workload.add_buffer(run.buffer_bytes)?.address.to_ne_bytes().to_vec(),
                PushValue::Value(value) => value.to_bytes(),
            };
            workload.push.resize(workload.push.len().next_multiple_of(bytes.len()), 0);
            workload.push.extend(bytes);
        }
        // Vulkan takes push constants in whole words.
        workload.push.resize(workload.push.len().next_multiple_of(size_of::<u32>()), 0);
        if workload.push.len() > limits.max_push_constants_size as usize {
            return Err(Error::PushSize(limits.max_push_constants_size));
        }
        let info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(device.gpu.family)
            .flags(vk::CommandPoolCreateFlags::TRANSIENT);
        // SAFETY: The device is alive, and the structures hold no pointers.
        unsafe {
            workload.pool = device.raw.create_command_pool(&info, None)?;
            workload.fence = device.raw.create_fence(&vk::FenceCreateInfo::default(), None)?;
        }
        Ok(workload)
    }

    fn add_buffer(
        &mut self,
        bytes: u64,
    ) -> Result<&Buffer<'a>, Error> {
        // SAFETY: The GPU comes from this instance.
        let memory = unsafe { self.device.driver.instance.get_physical_device_memory_properties(self.device.gpu.raw) };
        self.buffers.push(Buffer::new(
            &self.device.raw,
            memory.memory_types_as_slice(),
            bytes,
            vk::BufferUsageFlags::UNIFORM_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?);
        Ok(&self.buffers[self.buffers.len() - 1])
    }

    /// Gives every binding of the kernel a buffer of its own.
    fn bind(
        &mut self,
        module: &Module,
        bytes: u64,
    ) -> Result<(), Error> {
        let bindings = module.bindings()?;
        if bindings.is_empty() {
            return Ok(());
        }
        let sizes: Vec<_> = bindings
            .iter()
            .map(|binding| vk::DescriptorPoolSize::default().ty(binding.kind).descriptor_count(binding.count))
            .collect();
        let info = vk::DescriptorPoolCreateInfo::default().max_sets(self.kernel.sets.len() as u32).pool_sizes(&sizes);
        // SAFETY: The structures outlive the calls, and the pool has room for all sets.
        unsafe {
            self.descriptors = self.device.raw.create_descriptor_pool(&info, None)?;
            let info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(self.descriptors)
                .set_layouts(&self.kernel.sets);
            self.sets = self.device.raw.allocate_descriptor_sets(&info)?;
        }
        for binding in bindings {
            let most = match binding.kind {
                vk::DescriptorType::STORAGE_BUFFER => self.device.gpu.properties.limits.max_storage_buffer_range,
                vk::DescriptorType::UNIFORM_BUFFER => self.device.gpu.properties.limits.max_uniform_buffer_range,
                _ => {
                    return Err(Error::Binding {
                        set: binding.set,
                        binding: binding.binding,
                    });
                },
            };
            let bytes = bytes.min(u64::from(most));
            let mut buffers = Vec::new();
            for _ in 0..binding.count {
                buffers.push(vk::DescriptorBufferInfo::default().buffer(self.add_buffer(bytes)?.raw).range(bytes));
            }
            let write = vk::WriteDescriptorSet::default()
                .dst_set(self.sets[binding.set as usize])
                .dst_binding(binding.binding)
                .descriptor_type(binding.kind)
                .buffer_info(&buffers);
            // SAFETY: No command uses the set yet, and the buffers live as long as it.
            unsafe { self.device.raw.update_descriptor_sets(&[write], &[]) };
        }
        Ok(())
    }

    /// Fills the buffers with zeros, so that every pass does the same work.
    pub fn reset(&self) -> Result<(), Error> {
        let commands = self.begin()?;
        for buffer in &self.buffers {
            // SAFETY: The command buffer is being recorded, and the buffer can be a target.
            unsafe { self.device.raw.cmd_fill_buffer(commands, buffer.raw, 0, vk::WHOLE_SIZE, 0) };
        }
        self.submit(commands)
    }

    pub fn dispatch(
        &self,
        commands: vk::CommandBuffer,
    ) {
        let device = &self.device.raw;
        let layout = self.kernel.layout;
        let [x, y, z] = self.groups;
        // SAFETY: The command buffer is being recorded, and the pipeline, sets and push constants belong together.
        unsafe {
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, self.kernel.pipeline);
            if !self.sets.is_empty() {
                device.cmd_bind_descriptor_sets(commands, vk::PipelineBindPoint::COMPUTE, layout, 0, &self.sets, &[]);
            }
            if !self.push.is_empty() {
                device.cmd_push_constants(commands, layout, vk::ShaderStageFlags::COMPUTE, 0, &self.push);
            }
            device.cmd_dispatch(commands, x, y, z);
        }
    }

    /// Starts the only command buffer.
    pub fn begin(&self) -> Result<vk::CommandBuffer, Error> {
        // SAFETY: `submit` waited for the commands before, so the pool can be reset.
        unsafe {
            self.device.raw.reset_command_pool(self.pool, vk::CommandPoolResetFlags::RELEASE_RESOURCES)?;
            let info = vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1);
            let commands = self.device.raw.allocate_command_buffers(&info)?[0];
            let info = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            self.device.raw.begin_command_buffer(commands, &info)?;
            Ok(commands)
        }
    }

    /// Runs what `begin` started and waits for it.
    pub fn submit(
        &self,
        commands: vk::CommandBuffer,
    ) -> Result<(), Error> {
        let commands = [commands];
        // SAFETY: The commands come from `begin`, and everything they use lives as long as `self`.
        unsafe {
            self.device.raw.end_command_buffer(commands[0])?;
            self.device.raw.reset_fences(&[self.fence])?;
            let info = [vk::SubmitInfo::default().command_buffers(&commands)];
            self.device.raw.queue_submit(self.queue, &info, self.fence)?;
            self.device.raw.wait_for_fences(&[self.fence], true, u64::MAX)?;
            self.device.raw.free_command_buffers(self.pool, &commands);
        }
        Ok(())
    }
}

impl Drop for Workload<'_> {
    fn drop(&mut self) {
        // SAFETY: `submit` waits for its commands. Null handles are allowed.
        unsafe {
            self.device.raw.destroy_fence(self.fence, None);
            self.device.raw.destroy_command_pool(self.pool, None);
            self.device.raw.destroy_descriptor_pool(self.descriptors, None);
        }
    }
}
