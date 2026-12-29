use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    process::Command,
    ptr, slice, thread,
    time::Duration,
};

use crate::counters::{CounterReading, CounterRun, Error, nvidia::libraries::Libraries};

/// How often the GPU's buffer is emptied.
const DRAIN_INTERVAL: Duration = Duration::from_millis(50);
const HARDWARE_BUFFER_BYTES: usize = 512 << 20;
const SAMPLES_PER_DRAIN: u32 = 4096;

/// `CUPTI_PROFILER_TYPE_PM_SAMPLING`
const PM_SAMPLING: i32 = 1;
/// `CUPTI_PM_SAMPLING_TRIGGER_MODE_GPU_TIME_INTERVAL`
const TIME_INTERVAL: i32 = 1;
/// `CUPTI_PM_SAMPLING_DECODE_STOP_REASON_COUNTER_DATA_FULL`
const COUNTER_DATA_FULL: i32 = 1;

parameters!(ChipName { device: usize, name: *const c_char });
parameters!(Availability { device: usize, bytes: usize, image: *mut u8 });
parameters!(HostInitialize {
    kind: i32,
    chip: *const c_char,
    availability: *const u8,
    host: *mut c_void,
    single_pass_set: *const c_char
});
parameters!(HostDeinitialize { host: *mut c_void });
parameters!(AddMetrics { host: *mut c_void, names: *const *const c_char, count: usize });
parameters!(ConfigSize { host: *mut c_void, bytes: usize });
parameters!(ConfigImage { host: *mut c_void, bytes: usize, image: *mut u8 });
parameters!(PassCount { bytes: usize, image: *const u8, passes: usize });
parameters!(Enable { device: usize, sampler: *mut c_void });
parameters!(Sampler { sampler: *mut c_void });
parameters!(SetConfig {
    sampler: *mut c_void,
    bytes: usize,
    image: *const u8,
    hardware_buffer_bytes: usize,
    interval: u64,
    trigger: i32,
    append: i32
});
parameters!(DataSize { sampler: *mut c_void, names: *const *const c_char, count: usize, samples: u32, bytes: usize });
parameters!(DataInitialize { sampler: *mut c_void, bytes: usize, image: *mut u8 });
parameters!(Decode { sampler: *mut c_void, image: *mut u8, bytes: usize, stop_reason: i32, overflow: u8 });
parameters!(DataInfo { image: *const u8, bytes: usize, total: usize, populated: usize, completed: usize });
parameters!(SampleInfo {
    sampler: *mut c_void,
    image: *const u8,
    bytes: usize,
    index: usize,
    start_ns: u64,
    end_ns: u64
});
parameters!(Evaluate {
    host: *mut c_void,
    image: *const u8,
    bytes: usize,
    index: usize,
    names: *const *const c_char,
    count: usize,
    values: *mut f64
});
parameters!(MetricProperties {
    host: *mut c_void,
    name: *const c_char,
    description: *const c_char,
    hardware_unit: *const c_char,
    unit: *const c_char,
    kind: i32,
    scope: i32
});

/// Samples counters of the first GPU. The sampler and the host object end with it.
struct CounterSampler<'a> {
    libraries: &'a Libraries,
    host: *mut c_void,
    sampler: *mut c_void,
    /// CUPTI keeps pointing to it, as to `config`.
    _availability: Vec<u8>,
    config: Vec<u8>,
    names: Vec<CString>,
    data: Vec<u8>,
    readings: Vec<CounterReading>,
    sampled_ns: u64,
}

impl<'a> CounterSampler<'a> {
    /// Fails with [`Error::Passes`] if the GPU cannot count all of them at once.
    fn new(
        libraries: &'a Libraries,
        names: &[String],
    ) -> Result<Self, Error> {
        let mut chip = ChipName::new();
        libraries.call("cuptiDeviceGetChipName", &mut chip)?;
        let mut availability = Availability::new();
        libraries.call("cuptiPmSamplingGetCounterAvailability", &mut availability)?;
        let mut available = vec![0; availability.bytes];
        availability.image = available.as_mut_ptr();
        libraries.call("cuptiPmSamplingGetCounterAvailability", &mut availability)?;

        let mut host = HostInitialize::new();
        host.kind = PM_SAMPLING;
        host.chip = chip.name;
        host.availability = available.as_ptr();
        libraries.call("cuptiProfilerHostInitialize", &mut host)?;
        let mut this = Self {
            libraries,
            host: host.host,
            sampler: ptr::null_mut(),
            _availability: available,
            config: Vec::new(),
            names: names.iter().map(|name| CString::new(name.as_str())).collect::<Result<_, _>>()?,
            data: Vec::new(),
            readings: Vec::new(),
            sampled_ns: 0,
        };
        this.config = this.configure()?;
        this.readings =
            names.iter().map(|name| Ok(CounterReading::new(name, &this.unit(name)?))).collect::<Result<_, Error>>()?;
        Ok(this)
    }

    fn start(
        &mut self,
        interval: Duration,
    ) -> Result<(), Error> {
        let mut enable = Enable::new();
        self.libraries.call("cuptiPmSamplingEnable", &mut enable)?;
        self.sampler = enable.sampler;
        let mut set = SetConfig::new();
        set.sampler = self.sampler;
        set.bytes = self.config.len();
        set.image = self.config.as_ptr();
        set.hardware_buffer_bytes = HARDWARE_BUFFER_BYTES;
        set.interval = interval.as_nanos() as u64;
        set.trigger = TIME_INTERVAL;
        self.libraries.call("cuptiPmSamplingSetConfig", &mut set)?;
        let names = self.name_pointers();
        let mut size = DataSize::new();
        size.sampler = self.sampler;
        size.names = names.as_ptr();
        size.count = names.len();
        size.samples = SAMPLES_PER_DRAIN;
        self.libraries.call("cuptiPmSamplingGetCounterDataSize", &mut size)?;
        self.data = vec![0; size.bytes];
        self.call_sampler("cuptiPmSamplingStart")
    }

    fn name_pointers(&self) -> Vec<*const c_char> {
        self.names.iter().map(|name| name.as_ptr()).collect()
    }

    fn add(
        &self,
        names: &[*const c_char],
    ) -> Result<(), Error> {
        let mut add = AddMetrics::new();
        add.host = self.host;
        add.names = names.as_ptr();
        add.count = names.len();
        self.libraries.call("cuptiProfilerHostConfigAddMetrics", &mut add)
    }

    /// What the GPU must set up to count all of them at once.
    fn configure(&self) -> Result<Vec<u8>, Error> {
        let names = self.name_pointers();
        self.add(&names).map_err(|error| match self.names.as_slice() {
            [name] => Error::UnknownCounter(name.to_string_lossy().into_owned()),
            _ => error,
        })?;
        let mut size = ConfigSize::new();
        size.host = self.host;
        self.libraries.call("cuptiProfilerHostGetConfigImageSize", &mut size)?;
        let mut config = vec![0; size.bytes];
        let mut image = ConfigImage::new();
        image.host = self.host;
        image.bytes = config.len();
        image.image = config.as_mut_ptr();
        self.libraries.call("cuptiProfilerHostGetConfigImage", &mut image)?;
        let mut passes = PassCount::new();
        passes.bytes = config.len();
        passes.image = config.as_ptr();
        self.libraries.call("cuptiProfilerHostGetNumOfPasses", &mut passes)?;
        if passes.passes != 1 {
            return Err(Error::Passes(passes.passes));
        }
        Ok(config)
    }

    /// The unit of the counter before its last calculations, such as `.sum` or `.pct_of_peak_sustained_elapsed`.
    fn unit(
        &self,
        name: &str,
    ) -> Result<String, Error> {
        if name.contains(".pct_of_") {
            return Ok("%".to_owned());
        }
        let base = CString::new(name.split('.').next().unwrap_or(name))?;
        let mut properties = MetricProperties::new();
        properties.host = self.host;
        properties.name = base.as_ptr();
        self.libraries.call("cuptiProfilerHostGetMetricProperties", &mut properties)?;
        if properties.unit.is_null() {
            return Ok(String::new());
        }
        // SAFETY: CUPTI returned a C string that lives as long as the host object.
        Ok(unsafe { CStr::from_ptr(properties.unit) }.to_string_lossy().into_owned())
    }

    fn call_sampler(
        &self,
        name: &'static str,
    ) -> Result<(), Error> {
        let mut parameters = Sampler::new();
        parameters.sampler = self.sampler;
        self.libraries.call(name, &mut parameters)
    }

    /// Moves everything the GPU recorded so far into the readings.
    fn drain(&mut self) -> Result<(), Error> {
        loop {
            let mut initialize = DataInitialize::new();
            initialize.sampler = self.sampler;
            initialize.bytes = self.data.len();
            initialize.image = self.data.as_mut_ptr();
            self.libraries.call("cuptiPmSamplingCounterDataImageInitialize", &mut initialize)?;
            let mut decode = Decode::new();
            decode.sampler = self.sampler;
            decode.image = self.data.as_mut_ptr();
            decode.bytes = self.data.len();
            let decoded = self.libraries.call("cuptiPmSamplingDecodeData", &mut decode);
            if decode.overflow != 0 {
                return Err(Error::Overflow);
            }
            decoded?;
            let mut info = DataInfo::new();
            info.image = self.data.as_ptr();
            info.bytes = self.data.len();
            self.libraries.call("cuptiPmSamplingGetCounterDataInfo", &mut info)?;
            for index in 0..info.completed {
                self.evaluate(index)?;
            }
            if decode.stop_reason != COUNTER_DATA_FULL {
                return Ok(());
            }
        }
    }

    fn evaluate(
        &mut self,
        index: usize,
    ) -> Result<(), Error> {
        let mut info = SampleInfo::new();
        info.sampler = self.sampler;
        info.image = self.data.as_ptr();
        info.bytes = self.data.len();
        info.index = index;
        self.libraries.call("cuptiPmSamplingCounterDataGetSampleInfo", &mut info)?;
        // The first sample covers the time before sampling started.
        if info.start_ns == 0 {
            return Ok(());
        }
        let names = self.name_pointers();
        let mut values = vec![0.0; names.len()];
        let mut evaluate = Evaluate::new();
        evaluate.host = self.host;
        evaluate.image = self.data.as_ptr();
        evaluate.bytes = self.data.len();
        evaluate.index = index;
        evaluate.names = names.as_ptr();
        evaluate.count = names.len();
        evaluate.values = values.as_mut_ptr();
        self.libraries.call("cuptiProfilerHostEvaluateToGpuValues", &mut evaluate)?;
        self.sampled_ns += info.end_ns - info.start_ns;
        for (reading, value) in self.readings.iter_mut().zip(values) {
            reading.add(value);
        }
        Ok(())
    }
}

impl Drop for CounterSampler<'_> {
    fn drop(&mut self) {
        // Nothing is left to do about an error here; the driver frees both when the process ends.
        if !self.sampler.is_null() {
            let _ = self.call_sampler("cuptiPmSamplingDisable");
        }
        let mut host = HostDeinitialize::new();
        host.host = self.host;
        let _ = self.libraries.call("cuptiProfilerHostDeinitialize", &mut host);
    }
}

/// The sampler for the first of `names`, as many as the GPU counts at once.
fn sampler<'a>(
    libraries: &'a Libraries,
    names: &[String],
) -> Result<CounterSampler<'a>, Error> {
    let fits = |count: usize| match CounterSampler::new(libraries, &names[..count]) {
        Err(Error::Passes(_)) => Ok(None),
        sampler => sampler.map(Some),
    };
    match fits(names.len()) {
        Ok(Some(sampler)) => return Ok(sampler),
        Ok(None) => {},
        Err(error) => {
            // CUPTI does not say which name it refused.
            for name in names {
                CounterSampler::new(libraries, slice::from_ref(name))?;
            }
            return Err(error);
        },
    }
    let mut fitting = 1;
    let mut too_many = names.len();
    let mut best = CounterSampler::new(libraries, &names[..1])?;
    while too_many - fitting > 1 {
        let count = fitting.midpoint(too_many);
        if let Some(sampler) = fits(count)? {
            fitting = count;
            best = sampler;
        } else {
            too_many = count;
        }
    }
    Ok(best)
}

pub fn run(
    names: &[String],
    interval: Duration,
    command: &mut Command,
    folder: Option<&Path>,
) -> Result<CounterRun, Error> {
    let libraries = Libraries::load(folder)?;
    let mut readings = Vec::new();
    let mut sampled = Duration::ZERO;
    for runs in 1.. {
        let mut sampler = sampler(&libraries, &names[readings.len()..])?;
        sampler.start(interval)?;
        let mut child = command.spawn().map_err(Error::Command)?;
        let status = loop {
            thread::sleep(DRAIN_INTERVAL);
            if let Some(status) = child.try_wait().map_err(Error::Command)? {
                break status;
            }
            sampler.drain()?;
        };
        sampler.call_sampler("cuptiPmSamplingStop")?;
        sampler.drain()?;
        if sampler.sampled_ns == 0 {
            return Err(Error::NoSamples);
        }
        sampled += Duration::from_nanos(sampler.sampled_ns);
        readings.append(&mut sampler.readings);
        if readings.len() == names.len() || !status.success() {
            return Ok(CounterRun {
                status,
                runs,
                sampled,
                counters: readings,
            });
        }
    }
    unreachable!("every run reads at least one counter")
}
