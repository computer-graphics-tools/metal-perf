use std::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    ptr::NonNull,
    slice,
};

use crate::telemetry::Error;

pub type CfTypeRef = *const c_void;
pub type CfStringRef = *const c_void;
pub type CfArrayRef = *const c_void;
pub type CfDictionaryRef = *const c_void;
pub type CfMutableDictionaryRef = *mut c_void;
pub type CfNumberRef = *const c_void;
pub type CfDataRef = *const c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
const K_CF_PROPERTY_LIST_IMMUTABLE: usize = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CfTypeRef);
    fn CFGetTypeID(cf: CfTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> CfStringRef;
    fn CFStringGetCStringPtr(
        string: CfStringRef,
        encoding: u32,
    ) -> *const c_char;
    fn CFStringGetCString(
        string: CfStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFStringGetLength(string: CfStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(
        length: isize,
        encoding: u32,
    ) -> isize;
    fn CFDictionaryGetValue(
        dict: CfDictionaryRef,
        key: CfTypeRef,
    ) -> CfTypeRef;
    fn CFDictionaryGetCount(dict: CfDictionaryRef) -> isize;
    fn CFDictionaryGetKeysAndValues(
        dict: CfDictionaryRef,
        keys: *mut CfTypeRef,
        values: *mut CfTypeRef,
    );
    fn CFArrayGetCount(array: CfArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(
        array: CfArrayRef,
        index: isize,
    ) -> CfTypeRef;
    fn CFNumberGetValue(
        number: CfNumberRef,
        the_type: isize,
        value_ptr: *mut c_void,
    ) -> u8;
    fn CFDataCreateWithBytesNoCopy(
        alloc: *const c_void,
        bytes: *const u8,
        length: isize,
        bytes_deallocator: *const c_void,
    ) -> CfDataRef;
    fn CFDataGetBytePtr(the_data: CfDataRef) -> *const u8;
    fn CFDataGetLength(the_data: CfDataRef) -> isize;
    fn CFPropertyListCreateWithData(
        alloc: *const c_void,
        data: CfDataRef,
        options: usize,
        format: *mut usize,
        error: *mut CfTypeRef,
    ) -> CfTypeRef;
    fn CFCopyDescription(cf: CfTypeRef) -> CfStringRef;
    static kCFAllocatorNull: *const c_void;
}

pub struct CfOwned<T> {
    ptr: NonNull<c_void>,
    marker: PhantomData<T>,
}

impl<T> CfOwned<T> {
    pub fn from_raw(ptr: *const c_void) -> Option<Self> {
        NonNull::new(ptr.cast_mut()).map(|ptr| Self {
            ptr,
            marker: PhantomData,
        })
    }

    pub fn as_ptr(&self) -> *const c_void {
        self.ptr.as_ptr().cast_const()
    }

    pub fn as_mut_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr()
    }
}

impl<T> Drop for CfOwned<T> {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` is an owned CoreFoundation object awaiting release.
        unsafe { CFRelease(self.ptr.as_ptr().cast_const()) };
    }
}

pub fn cf_string(text: &str) -> Result<CfOwned<u8>, Error> {
    let bytes = text.as_bytes();
    let len = isize::try_from(bytes.len()).map_err(|_| Error::CoreFoundation("string length overflow"))?;
    // SAFETY: `bytes` is valid UTF-8 for `len` bytes.
    let ptr = unsafe { CFStringCreateWithBytes(std::ptr::null(), bytes.as_ptr(), len, K_CF_STRING_ENCODING_UTF8, 0) };
    CfOwned::from_raw(ptr).ok_or(Error::CoreFoundation("CFStringCreateWithBytes returned null"))
}

pub fn cf_string_to_string(ptr: CfStringRef) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller passes a valid CFTypeRef; verify runtime type is CFString.
    unsafe {
        if CFGetTypeID(ptr) != CFStringGetTypeID() {
            return None;
        }
        let fast = CFStringGetCStringPtr(ptr, K_CF_STRING_ENCODING_UTF8);
        if !fast.is_null() {
            return CStr::from_ptr(fast).to_str().ok().map(str::to_owned);
        }
        let utf16_len = CFStringGetLength(ptr);
        let max_bytes = CFStringGetMaximumSizeForEncoding(utf16_len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 0 {
            return Some(String::new());
        }
        let mut buf = vec![0u8; max_bytes as usize];
        if CFStringGetCString(ptr, buf.as_mut_ptr().cast::<c_char>(), max_bytes, K_CF_STRING_ENCODING_UTF8) != 0 {
            let cstr = CStr::from_ptr(buf.as_ptr().cast::<c_char>());
            return cstr.to_str().ok().map(str::to_owned);
        }
    }
    None
}

pub fn cf_describe(ptr: CfTypeRef) -> String {
    if ptr.is_null() {
        return "null".to_owned();
    }
    // SAFETY: `ptr` is a valid CFTypeRef.
    let desc = unsafe { CFCopyDescription(ptr) };
    CfOwned::<u8>::from_raw(desc)
        .and_then(|owned| cf_string_to_string(owned.as_ptr()))
        .unwrap_or_else(|| "unknown CoreFoundation error".to_owned())
}

pub fn cf_dict_get(
    dict: CfDictionaryRef,
    key: &str,
) -> Option<CfTypeRef> {
    if dict.is_null() {
        return None;
    }
    // SAFETY: Verify `dict` is a CFDictionary before lookup.
    unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return None;
        }
        let key_cf = cf_string(key).ok()?;
        let val = CFDictionaryGetValue(dict, key_cf.as_ptr());
        if val.is_null() {
            None
        } else {
            Some(val)
        }
    }
}

pub fn cf_dict_entries(dict: CfDictionaryRef) -> Vec<(String, CfTypeRef)> {
    if dict.is_null() {
        return Vec::new();
    }
    // SAFETY: Verify `dict` is a CFDictionary and allocate exact-sized buffers.
    unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return Vec::new();
        }
        let count = CFDictionaryGetCount(dict);
        if count <= 0 {
            return Vec::new();
        }
        let len = count as usize;
        let mut keys = vec![std::ptr::null(); len];
        let mut values = vec![std::ptr::null(); len];
        CFDictionaryGetKeysAndValues(dict, keys.as_mut_ptr(), values.as_mut_ptr());
        keys.into_iter().zip(values).filter_map(|(k, v)| cf_string_to_string(k).map(|name| (name, v))).collect()
    }
}

pub fn cf_array_len(array: CfArrayRef) -> usize {
    if array.is_null() {
        return 0;
    }
    // SAFETY: Verify `array` is a CFArray before reading count.
    unsafe {
        if CFGetTypeID(array) != CFArrayGetTypeID() {
            return 0;
        }
        usize::try_from(CFArrayGetCount(array)).unwrap_or(0)
    }
}

pub fn cf_array_get(
    array: CfArrayRef,
    index: usize,
) -> Option<CfTypeRef> {
    if index >= cf_array_len(array) {
        return None;
    }
    let idx = isize::try_from(index).ok()?;
    // SAFETY: `index` was bounds-checked against `CFArrayGetCount`.
    let val = unsafe { CFArrayGetValueAtIndex(array, idx) };
    if val.is_null() {
        None
    } else {
        Some(val)
    }
}

pub fn cf_number_i64(ptr: CfNumberRef) -> Option<i64> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Verify runtime type is CFNumber before reading sint64.
    unsafe {
        if CFGetTypeID(ptr) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        if CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, (&raw mut out).cast::<c_void>()) != 0 {
            Some(out)
        } else {
            let mut out_f64: f64 = 0.0;
            (CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, (&raw mut out_f64).cast::<c_void>()) != 0)
                .then_some(out_f64 as i64)
        }
    }
}

pub fn cf_data_bytes(ptr: CfDataRef) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Verify `ptr` is CFData before slicing its backing bytes.
    unsafe {
        if CFGetTypeID(ptr) != CFDataGetTypeID() {
            return None;
        }
        let len = CFDataGetLength(ptr);
        if len <= 0 {
            return Some(Vec::new());
        }
        let bytes = CFDataGetBytePtr(ptr);
        if bytes.is_null() {
            return None;
        }
        Some(slice::from_raw_parts(bytes, len as usize).to_vec())
    }
}

pub fn cf_read_plist_bytes(bytes: &[u8]) -> Result<CfOwned<u8>, Error> {
    let len = isize::try_from(bytes.len()).map_err(|_| Error::CoreFoundation("plist exceeds isize"))?;
    // SAFETY: `kCFAllocatorNull` leaves ownership of `bytes` on the Rust caller during synchronous parsing.
    let data = unsafe { CFDataCreateWithBytesNoCopy(std::ptr::null(), bytes.as_ptr(), len, kCFAllocatorNull) };
    let data_owned = CfOwned::<u8>::from_raw(data).ok_or(Error::CoreFoundation("CFDataCreateWithBytesNoCopy null"))?;
    let mut err: CfTypeRef = std::ptr::null();
    let mut fmt: usize = 0;
    // SAFETY: Parses XML or binary plist synchronously without modifying input bytes.
    let plist = unsafe {
        CFPropertyListCreateWithData(
            std::ptr::null(),
            data_owned.as_ptr(),
            K_CF_PROPERTY_LIST_IMMUTABLE,
            &raw mut fmt,
            &raw mut err,
        )
    };
    let err_owned = CfOwned::<u8>::from_raw(err);
    CfOwned::from_raw(plist).ok_or_else(|| {
        Error::RawCounter(
            err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "failed to parse property list".to_owned()),
        )
    })
}
