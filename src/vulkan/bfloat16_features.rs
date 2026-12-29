use std::{
    ffi::{CStr, c_void},
    marker::PhantomData,
    ptr,
};

use ash::vk;

/// `VkPhysicalDeviceBfloat16FeaturesKHR`, which `ash` 0.38 doesn't have.
#[repr(C)]
pub struct Bfloat16Features<'a> {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub bfloat16_type: vk::Bool32,
    pub dot_product: vk::Bool32,
    pub cooperative_matrix: vk::Bool32,
    marker: PhantomData<&'a ()>,
}

impl Bfloat16Features<'_> {
    pub const EXTENSION: &CStr = c"VK_KHR_shader_bfloat16";
    pub const COMPONENT_TYPE: vk::ComponentTypeKHR = vk::ComponentTypeKHR::from_raw(1_000_141_000);

    pub const fn new(cooperative_matrix: bool) -> Self {
        Self {
            s_type: <Self as vk::TaggedStructure>::STRUCTURE_TYPE,
            p_next: ptr::null_mut(),
            bfloat16_type: cooperative_matrix as vk::Bool32,
            dot_product: vk::FALSE,
            cooperative_matrix: cooperative_matrix as vk::Bool32,
            marker: PhantomData,
        }
    }
}

// SAFETY: The layout and the type tag match the Vulkan registry.
unsafe impl vk::TaggedStructure for Bfloat16Features<'_> {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_141_000);
}

// SAFETY: The registry lists this structure as an extension of both.
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Bfloat16Features<'_> {}
// SAFETY: As above.
unsafe impl vk::ExtendsDeviceCreateInfo for Bfloat16Features<'_> {}
