use std::{
    ffi::{c_char, c_void},
    mem::transmute,
};

use serde::{Deserialize, Serialize};

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

/// `NSProcessInfo.thermalState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
    Unknown,
}

impl ThermalState {
    pub fn read() -> Self {
        // SAFETY: Both selectors exist on `NSProcessInfo`, take no arguments and return an object and an `NSInteger`.
        let state = unsafe {
            let send_object: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void =
                transmute(objc_msgSend as *const c_void);
            let send_integer: unsafe extern "C" fn(*const c_void, *const c_void) -> isize =
                transmute(objc_msgSend as *const c_void);
            let info = send_object(objc_getClass(c"NSProcessInfo".as_ptr()), sel_registerName(c"processInfo".as_ptr()));
            if info.is_null() {
                return Self::Unknown;
            }
            send_integer(info, sel_registerName(c"thermalState".as_ptr()))
        };
        match state {
            0 => Self::Nominal,
            1 => Self::Fair,
            2 => Self::Serious,
            3 => Self::Critical,
            _ => Self::Unknown,
        }
    }
}
