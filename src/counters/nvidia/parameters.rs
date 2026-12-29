/// Declares a parameter structure of NVIDIA's libraries, which starts with its own size and a reserved pointer.
macro_rules! parameters {
    ($name:ident { $($field:ident: $type:ty),* }) => {
        #[repr(C)]
        struct $name {
            size: usize,
            reserved: *mut std::ffi::c_void,
            $($field: $type),*
        }

        impl $name {
            fn new() -> Self {
                // SAFETY: Every field is a number or a pointer, for which zero is a value.
                let mut parameters: Self = unsafe { std::mem::zeroed() };
                // Up to the end of the last field, without the padding after it.
                let ends = [
                    std::mem::offset_of!(Self, reserved) + size_of::<usize>(),
                    $(std::mem::offset_of!(Self, $field) + size_of::<$type>()),*
                ];
                parameters.size = ends[ends.len() - 1];
                parameters
            }
        }
    };
}
