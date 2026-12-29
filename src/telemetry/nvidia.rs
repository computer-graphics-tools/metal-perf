use std::{
    ffi::{CStr, c_char, c_void},
    ptr, thread,
    time::{Duration, Instant},
};

use libloading::Library;

#[cfg(windows)]
use crate::telemetry::nvapi;
use crate::telemetry::{Error, Sensor, Telemetry};

#[cfg(windows)]
const NVML: &str = "nvml.dll";
#[cfg(not(windows))]
const NVML: &str = "libnvidia-ml.so.1";
const NAME_BYTES: u32 = 96;

/// Clocks by NVML's number for them.
const CLOCKS: [(&str, u32); 4] = [("clock graphics", 0), ("clock shader", 1), ("clock memory", 2), ("clock video", 3)];
/// Counted since the driver started.
const ENERGY_MJ: u32 = 83;
/// Numbered fields in milliwatts.
const POWERS: [(&str, u32); 3] = [("power now", 186), ("power over 1 s", 185), ("power limit", 190)];
const GPU_TEMPERATURE: u32 = 308;
const PCIE_DIRECTIONS: [(&str, u32); 2] = [("pcie sent", 0), ("pcie received", 1)];
const SLOWDOWNS: [(&str, u64); 8] = [
    ("clocks are set lower by a user or program", 0x2),
    ("the power limit is reached", 0x4),
    ("the hardware slowed down for heat or power", 0x8),
    ("another GPU of the sync boost group is slower", 0x10),
    ("the GPU is hot", 0x20),
    ("the GPU is too hot", 0x40),
    ("the power supply asked for less load", 0x80),
    ("the display settings limit the clocks", 0x100),
];

type Device = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

/// `nvmlFieldValue_t`
#[repr(C)]
#[derive(Default)]
struct FieldValue {
    field: u32,
    scope: u32,
    timestamp: i64,
    latency_us: i64,
    kind: u32,
    status: u32,
    value: u64,
}

struct Nvml {
    library: Library,
    device: Device,
}

impl Nvml {
    fn open() -> Result<Self, Error> {
        // SAFETY: The library is part of the driver, and both functions have the declared signatures.
        unsafe {
            let library = Library::new(NVML)?;
            let status = library.get::<unsafe extern "C" fn() -> i32>(b"nvmlInit_v2")?();
            check("nvmlInit_v2", status)?;
            let mut device = ptr::null_mut();
            let status = library
                .get::<unsafe extern "C" fn(u32, *mut Device) -> i32>(b"nvmlDeviceGetHandleByIndex_v2")?(
                0,
                &raw mut device,
            );
            check("nvmlDeviceGetHandleByIndex_v2", status)?;
            Ok(Self {
                library,
                device,
            })
        }
    }

    /// One value that `function` writes behind the device, or `None` when this GPU does not have it.
    fn get<T: Default>(
        &self,
        function: &str,
    ) -> Option<T> {
        let mut value = T::default();
        // SAFETY: Callers name functions that take the device and a pointer to `T`.
        let status = unsafe {
            self.library.get::<unsafe extern "C" fn(Device, *mut T) -> i32>(function.as_bytes()).ok()?(
                self.device,
                &raw mut value,
            )
        };
        (status == 0).then_some(value)
    }

    /// Like `get` for functions that also take the `kind` of value.
    fn get_kind(
        &self,
        function: &str,
        kind: u32,
    ) -> Option<u32> {
        let mut value = 0;
        // SAFETY: Callers name functions that take the device, a number and a pointer to a number.
        let status = unsafe {
            self.library.get::<unsafe extern "C" fn(Device, u32, *mut u32) -> i32>(function.as_bytes()).ok()?(
                self.device,
                kind,
                &raw mut value,
            )
        };
        (status == 0).then_some(value)
    }

    fn field(
        &self,
        field: u32,
    ) -> Option<f64> {
        let mut value = FieldValue {
            field,
            ..FieldValue::default()
        };
        // SAFETY: The function fills as many values as it is told, here one.
        let status = unsafe {
            self.library
                .get::<unsafe extern "C" fn(Device, i32, *mut FieldValue) -> i32>(b"nvmlDeviceGetFieldValues")
                .ok()?(self.device, 1, &raw mut value)
        };
        if status != 0 || value.status != 0 {
            return None;
        }
        match value.kind {
            0 => Some(f64::from_bits(value.value)),
            1 | 2 => Some(f64::from(value.value as u32)),
            3 => Some(value.value as f64),
            _ => None,
        }
    }

    fn name(&self) -> Option<String> {
        let mut name = vec![0; NAME_BYTES as usize];
        // SAFETY: The buffer has the length that the function is told, and it ends with a zero.
        unsafe {
            let status = self
                .library
                .get::<unsafe extern "C" fn(Device, *mut c_char, u32) -> i32>(b"nvmlDeviceGetName")
                .ok()?(self.device, name.as_mut_ptr(), NAME_BYTES);
            (status == 0).then(|| CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned())
        }
    }
}

fn check(
    call: &'static str,
    status: i32,
) -> Result<(), Error> {
    if status == 0 {
        Ok(())
    } else {
        Err(Error::Nvml {
            call,
            status,
        })
    }
}

/// Reads the first GPU's sensors once and its energy meter over `window`.
pub fn sample(window: Duration) -> Result<Telemetry, Error> {
    let nvml = Nvml::open()?;
    let start = Instant::now();
    let energy = nvml.field(ENERGY_MJ);
    thread::sleep(window);
    let mean_power = energy
        .zip(nvml.field(ENERGY_MJ))
        .map(|(start_mj, end_mj)| (end_mj - start_mj) / 1000.0 / start.elapsed().as_secs_f64());

    let mut sensors = Vec::new();
    let mut add = |name: &str, value: Option<f64>, unit| {
        sensors.extend(value.map(|value| Sensor {
            name: name.to_owned(),
            value,
            unit,
        }));
    };
    for (name, clock) in CLOCKS {
        add(name, nvml.get_kind("nvmlDeviceGetClockInfo", clock).map(f64::from), "MHz");
    }
    let utilization = nvml.get::<Utilization>("nvmlDeviceGetUtilizationRates");
    add("busy gpu", utilization.as_ref().map(|busy| busy.gpu.into()), "%");
    add("busy memory", utilization.map(|busy| busy.memory.into()), "%");
    add("power mean", mean_power, "W");
    for (name, field) in POWERS {
        add(name, nvml.field(field).map(|milliwatts| milliwatts / 1000.0), "W");
    }
    add("temperature gpu", nvml.field(GPU_TEMPERATURE), "°C");
    add("fan", nvml.get::<u32>("nvmlDeviceGetFanSpeed").map(f64::from), "%");
    let memory = nvml.get::<Memory>("nvmlDeviceGetMemoryInfo");
    add("memory used", memory.as_ref().map(|memory| memory.used as f64 / 1e9), "GB");
    add("memory size", memory.map(|memory| memory.total as f64 / 1e9), "GB");
    for (name, direction) in PCIE_DIRECTIONS {
        let kilobytes = nvml.get_kind("nvmlDeviceGetPcieThroughput", direction);
        add(name, kilobytes.map(|kilobytes| f64::from(kilobytes) / 1e6), "GB/s");
    }
    #[cfg(windows)]
    sensors.extend(nvapi::sensors()?);

    let reasons = nvml.get::<u64>("nvmlDeviceGetCurrentClocksEventReasons").unwrap_or(0);
    Ok(Telemetry {
        device: nvml.name().unwrap_or_else(|| "NVIDIA GPU".to_owned()),
        sensors,
        slowdowns: SLOWDOWNS.iter().filter(|(_, bit)| reasons & bit != 0).map(|(text, _)| (*text).to_owned()).collect(),
    })
}
