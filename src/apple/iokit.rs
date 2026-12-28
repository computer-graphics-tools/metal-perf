use std::ffi::{CStr, c_char, c_void};

use crate::apple::cf::{CfDictionaryRef, CfMutableDictionaryRef, CfOwned, CfStringRef, CfTypeRef, cf_string};

const SERVICE_PLANE: &CStr = c"IOService";

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CfMutableDictionaryRef;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: CfDictionaryRef,
        existing: *mut u32,
    ) -> i32;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CfStringRef,
        allocator: *const c_void,
        options: u32,
    ) -> CfTypeRef;
    fn IORegistryEntryGetName(
        entry: u32,
        name: *mut c_char,
    ) -> i32;
    fn IORegistryEntryGetChildIterator(
        entry: u32,
        plane: *const c_char,
        iterator: *mut u32,
    ) -> i32;
}

/// An IORegistry entry, released on drop.
pub struct Service(u32);

impl Service {
    /// Services of `class`, or the IOKit status when the lookup itself fails.
    pub fn matching(class: &CStr) -> Result<Vec<Self>, i32> {
        let mut iterator = 0;
        // SAFETY: `class` is NUL-terminated, and `IOServiceGetMatchingServices` consumes the matching dictionary.
        let status = unsafe {
            IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()).cast_const(), &raw mut iterator)
        };
        if status == 0 {
            Ok(Self::drain(iterator))
        } else {
            Err(status)
        }
    }

    pub fn children(&self) -> Vec<Self> {
        let mut iterator = 0;
        // SAFETY: `self.0` is a live entry and the plane name is NUL-terminated.
        let status = unsafe { IORegistryEntryGetChildIterator(self.0, SERVICE_PLANE.as_ptr(), &raw mut iterator) };
        if status == 0 {
            Self::drain(iterator)
        } else {
            Vec::new()
        }
    }

    pub fn id(&self) -> u32 {
        self.0
    }

    pub fn name(&self) -> Option<String> {
        let mut buffer = [0 as c_char; 128];
        // SAFETY: `io_name_t` is 128 bytes and IOKit writes a NUL-terminated name into it.
        unsafe {
            (IORegistryEntryGetName(self.0, buffer.as_mut_ptr()) == 0)
                .then(|| CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned())
        }
    }

    pub fn property(
        &self,
        key: &str,
    ) -> Option<CfOwned> {
        let key = cf_string(key)?;
        // SAFETY: `self.0` is a live entry; the returned property is owned by the caller.
        CfOwned::from_raw(unsafe { IORegistryEntryCreateCFProperty(self.0, key.as_ptr(), std::ptr::null(), 0) })
    }

    fn drain(iterator: u32) -> Vec<Self> {
        let mut services = Vec::new();
        // SAFETY: `iterator` is a valid iterator owned here; every returned entry is released by `Drop`.
        unsafe {
            loop {
                let entry = IOIteratorNext(iterator);
                if entry == 0 {
                    break;
                }
                services.push(Self(entry));
            }
            IOObjectRelease(iterator);
        }
        services
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: `self.0` holds one reference that is released once.
        unsafe { IOObjectRelease(self.0) };
    }
}
