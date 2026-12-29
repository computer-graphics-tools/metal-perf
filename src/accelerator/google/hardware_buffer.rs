use std::{
    ffi::{c_int, c_void},
    ptr::{null, null_mut},
    slice,
};

use crate::accelerator::{Error, google::tpu::check};

const FORMAT_BYTES: u32 = 0x21;
const USED_BY_CPU: u64 = 0x33;
const USED_AS_DATA: u64 = 1 << 24;

#[repr(C)]
struct Description {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    reserved: [u32; 3],
}

#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_allocate(
        description: *const Description,
        buffer: *mut *mut c_void,
    ) -> c_int;
    fn AHardwareBuffer_release(buffer: *mut c_void);
    fn AHardwareBuffer_lock(
        buffer: *mut c_void,
        usage: u64,
        fence: c_int,
        area: *const c_void,
        address: *mut *mut u8,
    ) -> c_int;
    fn AHardwareBuffer_unlock(
        buffer: *mut c_void,
        fence: *mut c_int,
    ) -> c_int;
}

/// Memory that the processor and the accelerator share. The driver takes no other kind that a program can allocate.
pub struct HardwareBuffer {
    pub buffer: *mut c_void,
    bytes: usize,
}

impl HardwareBuffer {
    pub fn new(bytes: usize) -> Result<Self, Error> {
        let description = Description {
            width: bytes as u32,
            height: 1,
            layers: 1,
            format: FORMAT_BYTES,
            usage: USED_BY_CPU | USED_AS_DATA,
            stride: 0,
            reserved: [0; 3],
        };
        let mut buffer = null_mut();
        // SAFETY: both pointers are valid for the call.
        check("allocating a buffer", unsafe { AHardwareBuffer_allocate(&description, &mut buffer) })?;
        Ok(Self {
            buffer,
            bytes,
        })
    }

    /// Lets `access` read or write the bytes while the accelerator does not.
    pub fn map<T>(
        &self,
        access: impl FnOnce(&mut [u8]) -> T,
    ) -> Result<T, Error> {
        let mut address = null_mut();
        // SAFETY: the buffer has `bytes` bytes, and nobody else uses them between lock and unlock.
        unsafe {
            check("mapping a buffer", AHardwareBuffer_lock(self.buffer, USED_BY_CPU, -1, null(), &mut address))?;
            let result = access(slice::from_raw_parts_mut(address, self.bytes));
            check("unmapping a buffer", AHardwareBuffer_unlock(self.buffer, null_mut()))?;
            Ok(result)
        }
    }
}

impl Drop for HardwareBuffer {
    fn drop(&mut self) {
        // SAFETY: this value owns the only reference.
        unsafe { AHardwareBuffer_release(self.buffer) };
    }
}
