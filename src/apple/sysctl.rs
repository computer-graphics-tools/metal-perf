use std::ffi::{CStr, c_char, c_void};

unsafe extern "C" {
    fn sysctlbyname(
        name: *const c_char,
        old: *mut c_void,
        old_size: *mut usize,
        new: *const c_void,
        new_size: usize,
    ) -> i32;
}

pub fn text(name: &CStr) -> Option<String> {
    let bytes = bytes(name)?;
    Some(CStr::from_bytes_until_nul(&bytes).ok()?.to_string_lossy().trim().to_owned())
}

pub fn integer(name: &CStr) -> Option<u64> {
    let bytes = bytes(name)?;
    if let Ok(wide) = <[u8; 8]>::try_from(bytes.as_slice()) {
        return Some(u64::from_ne_bytes(wide));
    }
    <[u8; 4]>::try_from(bytes.as_slice()).ok().map(|narrow| u32::from_ne_bytes(narrow).into())
}

pub fn bytes(name: &CStr) -> Option<Vec<u8>> {
    let mut size = 0;
    // SAFETY: A null buffer asks only for the size.
    let status = unsafe { sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &raw mut size, std::ptr::null(), 0) };
    if status != 0 {
        return None;
    }
    let mut value = vec![0u8; size];
    // SAFETY: `value` holds `size` writable bytes.
    let status = unsafe { sysctlbyname(name.as_ptr(), value.as_mut_ptr().cast(), &raw mut size, std::ptr::null(), 0) };
    value.truncate(size);
    (status == 0).then_some(value)
}
