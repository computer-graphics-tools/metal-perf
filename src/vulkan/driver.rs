use std::{cmp::Reverse, ffi::CStr};

use ash::{Entry, Instance, vk};

use crate::vulkan::Error;

/// The loaded driver. It must outlive everything made from it.
pub struct Driver {
    pub entry: Entry,
    pub instance: Instance,
}

pub struct PhysicalGpu {
    pub raw: vk::PhysicalDevice,
    pub properties: vk::PhysicalDeviceProperties,
    pub name: String,
    /// A queue family that computes.
    pub family: u32,
    extensions: Vec<vk::ExtensionProperties>,
}

impl PhysicalGpu {
    pub fn has(
        &self,
        name: &CStr,
    ) -> bool {
        self.extensions.iter().any(|extension| extension.extension_name_as_c_str() == Ok(name))
    }
}

impl Driver {
    /// Turns on `extensions` of the instance, which the driver must have.
    pub fn load(extensions: &[&CStr]) -> Result<Self, Error> {
        let names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
        let application = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        // SAFETY: Nothing else in this process unloads the driver, and the structures outlive the call.
        unsafe {
            let entry = Entry::load()?;
            let info = vk::InstanceCreateInfo::default().application_info(&application).enabled_extension_names(&names);
            let instance = entry.create_instance(&info, None)?;
            Ok(Self {
                entry,
                instance,
            })
        }
    }

    /// The first GPU of the fastest kind in this machine.
    pub fn fastest_gpu(&self) -> Result<PhysicalGpu, Error> {
        let rank = |kind| match kind {
            vk::PhysicalDeviceType::DISCRETE_GPU => 3,
            vk::PhysicalDeviceType::INTEGRATED_GPU => 2,
            vk::PhysicalDeviceType::VIRTUAL_GPU => 1,
            _ => 0,
        };
        // SAFETY: All handles come from this instance.
        unsafe {
            let (raw, properties) = self
                .instance
                .enumerate_physical_devices()?
                .into_iter()
                .map(|raw| (raw, self.instance.get_physical_device_properties(raw)))
                .filter(|(_, base)| rank(base.device_type) > 0 && base.api_version >= vk::API_VERSION_1_3)
                .min_by_key(|(_, base)| Reverse(rank(base.device_type)))
                .ok_or(Error::NoGpu)?;
            let family = self
                .instance
                .get_physical_device_queue_family_properties(raw)
                .iter()
                .zip(0u32..)
                .find(|(family, _)| family.queue_flags.contains(vk::QueueFlags::COMPUTE))
                .ok_or(Error::NoGpu)?
                .1;
            Ok(PhysicalGpu {
                raw,
                name: properties
                    .device_name_as_c_str()
                    .map_or_else(|_| "unknown".to_owned(), |name| name.to_string_lossy().into_owned()),
                properties,
                family,
                extensions: self.instance.enumerate_device_extension_properties(raw)?,
            })
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        // SAFETY: The owner destroys its devices first.
        unsafe { self.instance.destroy_instance(None) };
    }
}
