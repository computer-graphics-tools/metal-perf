use std::{
    ffi::{c_int, c_ulong, c_void},
    fs::{self, File},
    io,
    os::fd::AsRawFd,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use crate::counters::{CounterReading, CounterRun, Error, KnownCounter};

const DEVICE: &str = "/dev/kgsl-3d0";
/// Whether programs may read the counters. The shell may change it, and the system's own counter service does.
const SWITCH: &str = "/sys/class/kgsl/kgsl-3d0/perfcounter";
const IOC_TYPE: c_ulong = 0x09;
const IOC_WRITE: c_ulong = 1;
const IOC_READ_WRITE: c_ulong = 3;
const COUNTER_GET: c_ulong = 0x38;
const COUNTER_PUT: c_ulong = 0x39;
const COUNTER_READ: c_ulong = 0x3B;

/// `kgsl_perfcounter_get`
#[repr(C)]
#[derive(Default)]
struct GetCounter {
    group: u32,
    countable: u32,
    offset: u32,
    offset_high: u32,
    padding: u32,
}

/// `kgsl_perfcounter_put`
#[repr(C)]
struct PutCounter {
    group: u32,
    countable: u32,
    padding: [u32; 2],
}

/// `kgsl_perfcounter_read_group`
#[repr(C)]
#[derive(Clone, Copy)]
struct CounterValue {
    group: u32,
    countable: u32,
    value: u64,
}

/// `kgsl_perfcounter_read`
#[repr(C)]
struct ReadCounters {
    values: *mut CounterValue,
    count: u32,
    padding: [u32; 2],
}

unsafe extern "C" {
    fn ioctl(
        file: c_int,
        request: c_int,
        ...
    ) -> c_int;
}

/// Counters that the kernel driver reserved for this process.
struct Reserved {
    device: File,
    /// The switch's setting before, to put back at the end.
    switch: String,
    values: Vec<CounterValue>,
}

impl Reserved {
    fn new(counters: &[KnownCounter]) -> Result<Self, Error> {
        let device = File::options().read(true).write(true).open(DEVICE).map_err(|source| Error::Kernel {
            operation: "access to the GPU",
            source,
        })?;
        let refused = |source| Error::Kernel {
            operation: "to switch the counters on",
            source,
        };
        let switch = fs::read_to_string(SWITCH).map_err(refused)?;
        fs::write(SWITCH, "1").map_err(refused)?;
        let mut reserved = Self {
            device,
            switch,
            values: Vec::new(),
        };
        for counter in counters {
            let mut get = GetCounter {
                group: counter.group_id,
                countable: counter.id,
                ..GetCounter::default()
            };
            reserved.call(IOC_READ_WRITE, COUNTER_GET, &mut get).map_err(|source| match source.kind() {
                io::ErrorKind::ResourceBusy => Error::NoFreeCounter {
                    name: counter.name,
                    group: counter.group,
                },
                _ => Error::Kernel {
                    operation: "a hardware counter",
                    source,
                },
            })?;
            reserved.values.push(CounterValue {
                group: counter.group_id,
                countable: counter.id,
                value: 0,
            });
        }
        Ok(reserved)
    }

    fn call<T>(
        &self,
        direction: c_ulong,
        number: c_ulong,
        argument: &mut T,
    ) -> io::Result<()> {
        let request = direction << 30 | (size_of::<T>() as c_ulong) << 16 | IOC_TYPE << 8 | number;
        // SAFETY: `T` is the structure that the kernel's interface defines for this request.
        let result = unsafe { ioctl(self.device.as_raw_fd(), request as c_int, (&raw mut *argument).cast::<c_void>()) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The values since each counter was reserved.
    fn read(&mut self) -> Result<Vec<u64>, Error> {
        let mut read = ReadCounters {
            values: self.values.as_mut_ptr(),
            count: self.values.len() as u32,
            padding: [0; 2],
        };
        self.call(IOC_READ_WRITE, COUNTER_READ, &mut read).map_err(|source| Error::Kernel {
            operation: "to read the counters",
            source,
        })?;
        Ok(self.values.iter().map(|value| value.value).collect())
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        for value in &self.values {
            // The kernel also frees the counters when the process ends, so an error changes nothing.
            let _ = self.call(
                IOC_WRITE,
                COUNTER_PUT,
                &mut PutCounter {
                    group: value.group,
                    countable: value.countable,
                    padding: [0; 2],
                },
            );
        }
        // The command already ran, so there is nobody left to tell.
        let _ = fs::write(SWITCH, &self.switch);
    }
}

pub fn run(
    counters: &[KnownCounter],
    interval: Duration,
    command: &mut Command,
) -> Result<CounterRun, Error> {
    let mut reserved = Reserved::new(counters)?;
    let mut readings: Vec<_> = counters.iter().map(|counter| CounterReading::new(counter.name, counter.unit)).collect();
    let mut last = reserved.read()?;
    let start = Instant::now();
    let mut child = command.spawn().map_err(Error::Command)?;
    loop {
        thread::sleep(interval);
        let status = child.try_wait().map_err(Error::Command)?;
        let values = reserved.read()?;
        for ((reading, value), last) in readings.iter_mut().zip(&values).zip(&last) {
            reading.add(value.wrapping_sub(*last) as f64);
        }
        last = values;
        if let Some(status) = status {
            return Ok(CounterRun {
                status,
                runs: 1,
                sampled: start.elapsed(),
                counters: readings,
            });
        }
    }
}
