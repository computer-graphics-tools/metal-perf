use std::ffi::{c_int, c_void};

use libloading::Library;

use crate::telemetry::Sensor;

/// Qualcomm's library for programs that use the Hexagon processor.
const LIBRARY: &str = "libcdsprpc.so";
const GET_DSP_INFO: u32 = 2;
/// The Hexagon that runs neural networks.
const COMPUTE_DOMAIN: u32 = 3;
const VECTOR_UNITS: u32 = 3;
const FAST_MEMORY_BYTES: u32 = 4;
const ARCHITECTURE: u32 = 6;

/// `remote_dsp_capability`
#[repr(C)]
struct Capability {
    domain: u32,
    attribute: u32,
    value: u32,
}

/// What a Snapdragon's Hexagon processor has. Empty on other chips.
pub fn capabilities() -> Vec<Sensor> {
    // SAFETY: The library is part of the system.
    let Ok(library) = (unsafe { Library::new(LIBRARY) }) else {
        return Vec::new();
    };
    let get = |attribute| {
        let mut capability = Capability {
            domain: COMPUTE_DOMAIN,
            attribute,
            value: 0,
        };
        // SAFETY: The function has this signature, and the structure belongs to this request.
        let status = unsafe {
            let control =
                library.get::<unsafe extern "C" fn(u32, *mut c_void, u32) -> c_int>(b"remote_handle_control").ok()?;
            control(GET_DSP_INFO, (&raw mut capability).cast(), size_of::<Capability>() as u32)
        };
        (status == 0).then_some(capability.value)
    };
    let two_digits = |version: u32| (version >> 4 & 0xF) * 10 + (version & 0xF);
    [
        // The version's last byte reads as decimal digits: 0x85 is V85.
        ("npu hexagon version", get(ARCHITECTURE).map(|version| two_digits(version).into()), ""),
        ("npu vector units", get(VECTOR_UNITS).map(f64::from), ""),
        ("npu fast memory", get(FAST_MEMORY_BYTES).map(|bytes| f64::from(bytes) / 1e6), "MB"),
    ]
    .into_iter()
    .filter_map(|(name, value, unit)| {
        Some(Sensor {
            name: name.to_owned(),
            value: value?,
            unit,
        })
    })
    .collect()
}
