//! Sensors that NVML leaves out, from the interface that monitoring programs use. NVIDIA does not document these calls.

use std::{ffi::c_void, mem, ptr};

use libloading::Library;

use crate::telemetry::{Error, Sensor};

const INITIALIZE: u32 = 0x0150_E828;
const ENUMERATE: u32 = 0xE5AC_921F;
const THERMAL_SENSORS: u32 = 0x65FE_3AAD;
const CORE_VOLTAGE: u32 = 0x465F_9BCF;

const MOST_GPUS: usize = 64;
const THERMAL_WORDS: usize = 42;
const FIRST_TEMPERATURE: usize = 10;
const VOLTAGE_WORDS: usize = 19;
const VOLTAGE: usize = 10;
/// Which sensor is which on the RTX 40 series.
const TEMPERATURES: [(&str, usize); 2] = [("temperature hot spot", 1), ("temperature memory junction", 7)];

type Read = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;

/// Structures start with their size and version.
fn versioned<const WORDS: usize>(version: u32) -> [u32; WORDS] {
    let mut words = [0; WORDS];
    words[0] = size_of_val(&words) as u32 | version << 16;
    words
}

/// The sensors of the first GPU that this driver still offers.
pub fn sensors() -> Result<Vec<Sensor>, Error> {
    let mut sensors = Vec::new();
    // SAFETY: The functions behind these numbers have the given signatures and structure sizes, and refuse a structure
    // whose version they do not know.
    unsafe {
        let library = Library::new("nvapi64.dll")?;
        let query = library.get::<unsafe extern "C" fn(u32) -> *const c_void>(b"nvapi_QueryInterface")?;
        let functions = [INITIALIZE, ENUMERATE, THERMAL_SENSORS, CORE_VOLTAGE].map(|number| query(number));
        if functions.iter().any(|function| function.is_null()) {
            return Ok(sensors);
        }
        let initialize: unsafe extern "C" fn() -> i32 = mem::transmute(functions[0]);
        let enumerate: unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32 = mem::transmute(functions[1]);
        let thermal: Read = mem::transmute(functions[2]);
        let voltage: Read = mem::transmute(functions[3]);
        let mut gpus = [ptr::null_mut(); MOST_GPUS];
        let mut count = 0;
        if initialize() != 0 || enumerate(gpus.as_mut_ptr(), &raw mut count) != 0 || count == 0 {
            return Ok(sensors);
        }
        for (name, index) in TEMPERATURES {
            let mut words = versioned::<THERMAL_WORDS>(2);
            words[1] = 1 << index;
            if thermal(gpus[0], words.as_mut_ptr()) == 0 {
                sensors.push(Sensor {
                    name: name.to_owned(),
                    value: f64::from(words[FIRST_TEMPERATURE + index] as i32) / 256.0,
                    unit: "°C",
                });
            }
        }
        let mut words = versioned::<VOLTAGE_WORDS>(1);
        if voltage(gpus[0], words.as_mut_ptr()) == 0 {
            sensors.push(Sensor {
                name: "voltage core".to_owned(),
                value: f64::from(words[VOLTAGE]) / 1e6,
                unit: "V",
            });
        }
    }
    Ok(sensors)
}
