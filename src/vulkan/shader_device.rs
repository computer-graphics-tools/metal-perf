use std::ffi::CStr;

use ash::{Device, ext, khr, vk};

use crate::vulkan::{Bfloat16Features, Driver, Error, PhysicalGpu};

/// A device with every shader feature turned on that the GPU has and this crate knows.
pub struct ShaderDevice {
    pub raw: Device,
    pub gpu: PhysicalGpu,
    /// Last, because the device has to go first.
    pub driver: Driver,
}

impl ShaderDevice {
    /// `gpu` is one of `driver` and must have the `extensions`, which are turned on too.
    pub fn new(
        driver: Driver,
        gpu: PhysicalGpu,
        extensions: &[&CStr],
    ) -> Result<Self, Error> {
        let mut v11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut executable = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
        let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let mut bfloat16 = Bfloat16Features::new(false);
        let mut atomic_float = vk::PhysicalDeviceShaderAtomicFloatFeaturesEXT::default();
        let mut names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
        let mut features =
            vk::PhysicalDeviceFeatures2::default().push_next(&mut v11).push_next(&mut v12).push_next(&mut v13);
        if gpu.has(khr::pipeline_executable_properties::NAME) {
            names.push(khr::pipeline_executable_properties::NAME.as_ptr());
            features = features.push_next(&mut executable);
        }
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
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(gpu.family).queue_priorities(&[1.0])];
        // SAFETY: The structures outlive the calls, the GPU comes from this instance, and it has the extensions.
        let raw = unsafe {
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
            raw,
            gpu,
            driver,
        })
    }
}

impl Drop for ShaderDevice {
    fn drop(&mut self) {
        // SAFETY: Everything made from the device borrows it and is gone.
        unsafe { self.raw.destroy_device(None) };
    }
}
