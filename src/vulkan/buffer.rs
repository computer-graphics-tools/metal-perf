use ash::{Device, vk};

use crate::vulkan::Error;

pub struct Buffer<'a> {
    device: &'a Device,
    memory: vk::DeviceMemory,
    pub raw: vk::Buffer,
    pub address: u64,
}

impl<'a> Buffer<'a> {
    /// A storage buffer with an address, for `usage` as well. `memory_types` are those of the device's GPU.
    pub fn new(
        device: &'a Device,
        memory_types: &[vk::MemoryType],
        bytes: u64,
        usage: vk::BufferUsageFlags,
        properties: vk::MemoryPropertyFlags,
    ) -> Result<Self, Error> {
        let info = vk::BufferCreateInfo::default()
            .size(bytes)
            .usage(vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | usage);
        // SAFETY: The device is alive, and `info` holds no pointers.
        let raw = unsafe { device.create_buffer(&info, None)? };
        let mut buffer = Self {
            device,
            memory: vk::DeviceMemory::null(),
            raw,
            address: 0,
        };
        // SAFETY: `raw` belongs to this device.
        let needs = unsafe { device.get_buffer_memory_requirements(raw) };
        let index = memory_types
            .iter()
            .zip(0u32..)
            .find(|(kind, index)| needs.memory_type_bits >> index & 1 == 1 && kind.property_flags.contains(properties))
            .ok_or(Error::NoMemoryType)?
            .1;
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(needs.size)
            .memory_type_index(index)
            .push_next(&mut flags);
        // SAFETY: The memory has the size and type that the buffer asks for and is bound to it once.
        unsafe {
            buffer.memory = device.allocate_memory(&info, None)?;
            device.bind_buffer_memory(raw, buffer.memory, 0)?;
            buffer.address = device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(raw));
        }
        Ok(buffer)
    }

    /// The first word of a buffer that the CPU can see.
    pub fn take_word(&self) -> Result<u32, Error> {
        // SAFETY: Callers create the buffer with visible, coherent memory, and no command is running.
        unsafe {
            let word: *mut u32 =
                self.device.map_memory(self.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?.cast();
            let value = word.replace(0);
            self.device.unmap_memory(self.memory);
            Ok(value)
        }
    }
}

impl Drop for Buffer<'_> {
    fn drop(&mut self) {
        // SAFETY: Callers wait for their commands, so nothing uses the buffer. Null memory is allowed.
        unsafe {
            self.device.destroy_buffer(self.raw, None);
            self.device.free_memory(self.memory, None);
        }
    }
}
