use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr,
};

use crate::counters::{CounterValue, Error, nvidia::libraries::Libraries};

/// The bytes of each structure up to its last field, which NVIDIA's functions ask for.
const REQUEST_BYTES: usize = 12;
const RAW_REQUEST_BYTES: usize = 21;
const UNIT_BYTES: usize = 5;
/// What to calculate from each kind of counter, in the order of `NVPW_MetricType`: counts, ratios and throughputs.
const ENDINGS: [&str; 3] = ["sum", "ratio", "avg.pct_of_peak_sustained_elapsed"];
/// `NVPA_ACTIVITY_KIND_PROFILER`
const PROFILER: u32 = 1;

/// Which formulas turn the GPU's raw counts into counters. NVIDIA has more of them for CUDA than for Vulkan, and some only
/// for Vulkan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Formulas {
    Cuda,
    Vulkan,
}

/// `NVPW_MetricEvalRequest`: a counter with its ending.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct Request {
    index: usize,
    kind: u8,
    rollup: u8,
    ending: u16,
}

/// `NVPW_RawCounterRequest`
#[repr(C)]
struct RawRequest {
    reserved: *mut c_void,
    name: *const c_char,
    domain: u32,
    keeps_instances: u8,
}

/// `NVPW_DimUnitFactor`
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct UnitFactor {
    unit: u32,
    exponent: i8,
}

parameters!(CudaScratchSize { chip: *const c_char, availability: *const u64, bytes: usize });
parameters!(CudaInitialize {
    scratch: *mut u64,
    bytes: usize,
    chip: *const c_char,
    availability: *const u64,
    data: *const u64,
    data_bytes: usize,
    evaluator: *mut c_void
});
parameters!(CudaBuilder { chip: *const c_char, availability: *const u64, builder: *mut c_void });
parameters!(VulkanScratchSize { chip: *const c_char, bytes: usize, cached: usize });
parameters!(VulkanInitialize {
    scratch: *mut u64,
    bytes: usize,
    chip: *const c_char,
    data: *const u64,
    data_bytes: usize,
    evaluator: *mut c_void,
    cached: usize,
    availability: *const u64,
    availability_bytes: usize
});
parameters!(Builder { builder: *mut c_void, chip: *const c_char });
parameters!(Names { evaluator: *mut c_void, kind: u8, names: *const c_char, begins: *const usize, count: usize });
parameters!(Convert { evaluator: *mut c_void, name: *const c_char, request: *mut Request, bytes: usize });
parameters!(Dependencies {
    evaluator: *mut c_void,
    requests: *const Request,
    count: usize,
    bytes: usize,
    stride: usize,
    names: *mut *const c_char,
    name_count: usize,
    optional: *mut *const c_char,
    optional_count: usize
});
parameters!(Units {
    evaluator: *mut c_void,
    request: *const Request,
    bytes: usize,
    factors: *mut UnitFactor,
    count: usize,
    factor_bytes: usize
});
parameters!(UnitName { evaluator: *mut c_void, unit: u32, singular: *const c_char, plural: *const c_char });
parameters!(CreateConfig { chip: *const c_char, activity: u32, config: *mut c_void });
parameters!(ConfigAvailability { config: *mut c_void, availability: *const u64 });
parameters!(Domains { config: *mut c_void, count: usize, domains: *mut u32 });
parameters!(AddRaw { target: *mut c_void, bytes: usize, count: usize, requests: *const RawRequest });
parameters!(Schedulable {
    config: *mut c_void,
    bytes: usize,
    count: usize,
    requests: *const RawRequest,
    refuses_passes: u8,
    is_schedulable: u8
});
parameters!(Object { object: *mut c_void });
parameters!(Image { object: *mut c_void, allocated: usize, buffer: *mut u64, bytes: usize });
parameters!(Attributes { evaluator: *mut c_void, data: *const u64, bytes: usize });
parameters!(Evaluate {
    evaluator: *mut c_void,
    requests: *const Request,
    count: usize,
    bytes: usize,
    stride: usize,
    data: *const u64,
    data_bytes: usize,
    range: usize,
    reserved_flag: u8,
    values: *mut f64
});

/// Bytes at the alignment that NVIDIA's functions need.
pub struct Bytes {
    pub words: Vec<u64>,
    pub len: usize,
}

impl Bytes {
    pub fn new(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(size_of::<u64>())],
            len,
        }
    }
}

/// How the GPU must be set up for some counters.
pub struct Plan {
    pub config: Bytes,
    /// The beginning of the data that the passes fill.
    pub prefix: Bytes,
}

/// Knows what counters are made of and calculates them.
pub struct Evaluator<'a> {
    libraries: &'a Libraries,
    pub formulas: Formulas,
    chip: &'a CStr,
    availability: &'a Bytes,
    evaluator: *mut c_void,
    /// The evaluator lives in it.
    _scratch: Bytes,
    /// What `plan` found countable.
    pub names: Vec<CString>,
    requests: Vec<Request>,
}

impl<'a> Evaluator<'a> {
    /// `availability` tells what the queue can count.
    pub fn new(
        libraries: &'a Libraries,
        formulas: Formulas,
        chip: &'a CStr,
        availability: &'a Bytes,
    ) -> Result<Self, Error> {
        let (scratch, evaluator) = match formulas {
            Formulas::Cuda => {
                let mut size = CudaScratchSize::new();
                size.chip = chip.as_ptr();
                libraries.call("NVPW_CUDA_MetricsEvaluator_CalculateScratchBufferSize", &mut size)?;
                let mut scratch = Bytes::new(size.bytes);
                let mut initialize = CudaInitialize::new();
                initialize.scratch = scratch.words.as_mut_ptr();
                initialize.bytes = scratch.len;
                initialize.chip = chip.as_ptr();
                libraries.call("NVPW_CUDA_MetricsEvaluator_Initialize", &mut initialize)?;
                (scratch, initialize.evaluator)
            },
            Formulas::Vulkan => {
                let mut size = VulkanScratchSize::new();
                size.chip = chip.as_ptr();
                libraries.call("NVPW_VK_MetricsEvaluator_CalculateScratchBufferSize", &mut size)?;
                let mut scratch = Bytes::new(size.bytes);
                let mut initialize = VulkanInitialize::new();
                initialize.scratch = scratch.words.as_mut_ptr();
                initialize.bytes = scratch.len;
                initialize.chip = chip.as_ptr();
                initialize.availability = availability.words.as_ptr();
                initialize.availability_bytes = availability.len;
                libraries.call("NVPW_VK_MetricsEvaluator_Initialize", &mut initialize)?;
                (scratch, initialize.evaluator)
            },
        };
        Ok(Self {
            libraries,
            formulas,
            chip,
            availability,
            evaluator,
            _scratch: scratch,
            names: Vec::new(),
            requests: Vec::new(),
        })
    }

    fn request(
        &self,
        name: &CStr,
    ) -> Result<Request, Error> {
        let mut request = Request::default();
        let mut convert = Convert::new();
        convert.evaluator = self.evaluator;
        convert.name = name.as_ptr();
        convert.request = &raw mut request;
        convert.bytes = REQUEST_BYTES;
        self.libraries.call("NVPW_MetricsEvaluator_ConvertMetricNameToMetricEvalRequest", &mut convert)?;
        Ok(request)
    }

    /// Whether these formulas have the counter.
    pub fn knows(
        &self,
        name: &CStr,
    ) -> bool {
        self.request(name).is_ok()
    }

    /// Every counter of these formulas, with an ending.
    pub fn all_names(&self) -> Result<Vec<CString>, Error> {
        let mut all = Vec::new();
        for (kind, ending) in (0..).zip(ENDINGS) {
            let mut names = Names::new();
            names.evaluator = self.evaluator;
            names.kind = kind;
            self.libraries.call("NVPW_MetricsEvaluator_GetMetricNames", &mut names)?;
            for index in 0..names.count {
                // SAFETY: The evaluator returned `count` offsets of strings that live as long as it does.
                let name = unsafe { CStr::from_ptr(names.names.add(*names.begins.add(index))) };
                let name = name.to_string_lossy();
                // Those with a point count the same as others, but only in one group of the hardware's counters.
                if !name.contains('.') {
                    all.push(CString::new(format!("{name}.{ending}"))?);
                }
            }
        }
        Ok(all)
    }

    /// The raw counts that a counter is made of. The names belong to the evaluator.
    fn raw_requests(
        &self,
        request: &Request,
    ) -> Result<Vec<RawRequest>, Error> {
        let mut dependencies = Dependencies::new();
        dependencies.evaluator = self.evaluator;
        dependencies.requests = request;
        dependencies.count = 1;
        dependencies.bytes = REQUEST_BYTES;
        dependencies.stride = size_of::<Request>();
        self.libraries.call("NVPW_MetricsEvaluator_GetMetricRawDependencies", &mut dependencies)?;
        let mut names = vec![ptr::null(); dependencies.name_count];
        let mut optional = vec![ptr::null(); dependencies.optional_count];
        dependencies.names = names.as_mut_ptr();
        dependencies.optional = optional.as_mut_ptr();
        self.libraries.call("NVPW_MetricsEvaluator_GetMetricRawDependencies", &mut dependencies)?;
        Ok(names
            .into_iter()
            .map(|name| RawRequest {
                reserved: ptr::null_mut(),
                name,
                domain: 0,
                keeps_instances: 0,
            })
            .collect())
    }

    /// Finds out how to count `names` and returns those that this queue cannot count as well.
    pub fn plan(
        &mut self,
        names: Vec<CString>,
    ) -> Result<(Plan, Vec<CString>), Error> {
        let mut create = CreateConfig::new();
        create.chip = self.chip.as_ptr();
        create.activity = PROFILER;
        self.libraries.call("NVPW_VK_RawCounterConfig_Create", &mut create)?;
        let config = create.config;
        let mut availability = ConfigAvailability::new();
        availability.config = config;
        availability.availability = self.availability.words.as_ptr();
        self.libraries.call("NVPW_RawCounterConfig_SetCounterAvailability", &mut availability)?;
        let mut domains = Domains::new();
        domains.config = config;
        self.libraries.call("NVPW_RawCounterConfig_GetAllAvailableRawCounterDomains", &mut domains)?;
        let mut all = vec![0; domains.count];
        domains.domains = all.as_mut_ptr();
        self.libraries.call("NVPW_RawCounterConfig_GetAllAvailableRawCounterDomains", &mut domains)?;
        let builder = self.builder()?;

        self.libraries.call("NVPW_RawCounterConfig_BeginPassGroup", &mut domains)?;
        let mut uncounted = Vec::new();
        for name in names {
            let request = self.request(&name)?;
            let raw = self.raw_requests(&request)?;
            let mut schedulable = Schedulable::new();
            schedulable.config = config;
            schedulable.bytes = RAW_REQUEST_BYTES;
            schedulable.count = raw.len();
            schedulable.requests = raw.as_ptr();
            self.libraries.call("NVPW_RawCounterConfig_AreRawCountersSchedulable", &mut schedulable)?;
            if schedulable.is_schedulable == 0 {
                uncounted.push(name);
                continue;
            }
            let mut add = AddRaw::new();
            add.bytes = RAW_REQUEST_BYTES;
            add.count = raw.len();
            add.requests = raw.as_ptr();
            add.target = config;
            self.libraries.call("NVPW_RawCounterConfig_AddRawCounters", &mut add)?;
            add.target = builder;
            self.libraries.call("NVPW_CounterDataBuilder_AddRawCounters", &mut add)?;
            self.names.push(name);
            self.requests.push(request);
        }
        self.libraries.call("NVPW_RawCounterConfig_EndPassGroup", &mut domains)?;
        let mut object = Object::new();
        object.object = config;
        self.libraries.call("NVPW_RawCounterConfig_GenerateConfigImage", &mut object)?;
        let plan = Plan {
            config: self.image("NVPW_RawCounterConfig_GetConfigImage", config)?,
            prefix: self.image("NVPW_CounterDataBuilder_GetCounterDataPrefix", builder)?,
        };
        self.libraries.call("NVPW_RawCounterConfig_Destroy", &mut object)?;
        object.object = builder;
        self.libraries.call("NVPW_CounterDataBuilder_Destroy", &mut object)?;
        Ok((plan, uncounted))
    }

    fn builder(&self) -> Result<*mut c_void, Error> {
        match self.formulas {
            Formulas::Cuda => {
                let mut create = CudaBuilder::new();
                create.chip = self.chip.as_ptr();
                self.libraries.call("NVPW_CUDA_CounterDataBuilder_Create", &mut create)?;
                Ok(create.builder)
            },
            Formulas::Vulkan => {
                let mut create = Builder::new();
                create.chip = self.chip.as_ptr();
                self.libraries.call("NVPW_CounterDataBuilder_Create", &mut create)?;
                Ok(create.builder)
            },
        }
    }

    fn image(
        &self,
        function: &'static str,
        object: *mut c_void,
    ) -> Result<Bytes, Error> {
        let mut image = Image::new();
        image.object = object;
        self.libraries.call(function, &mut image)?;
        let mut bytes = Bytes::new(image.bytes);
        image.allocated = bytes.len;
        image.buffer = bytes.words.as_mut_ptr();
        self.libraries.call(function, &mut image)?;
        Ok(bytes)
    }

    /// The planned counters from what the passes collected.
    pub fn evaluate(
        &self,
        data: &Bytes,
    ) -> Result<Vec<CounterValue>, Error> {
        let mut attributes = Attributes::new();
        attributes.evaluator = self.evaluator;
        attributes.data = data.words.as_ptr();
        attributes.bytes = data.len;
        self.libraries.call("NVPW_MetricsEvaluator_SetDeviceAttributes", &mut attributes)?;
        let mut values = vec![0.0; self.requests.len()];
        let mut evaluate = Evaluate::new();
        evaluate.evaluator = self.evaluator;
        evaluate.requests = self.requests.as_ptr();
        evaluate.count = self.requests.len();
        evaluate.bytes = REQUEST_BYTES;
        evaluate.stride = size_of::<Request>();
        evaluate.data = data.words.as_ptr();
        evaluate.data_bytes = data.len;
        evaluate.values = values.as_mut_ptr();
        self.libraries.call("NVPW_MetricsEvaluator_EvaluateToGpuValues", &mut evaluate)?;
        self.names
            .iter()
            .zip(&self.requests)
            .zip(values)
            .map(|((name, request), value)| {
                Ok(CounterValue {
                    name: name.to_string_lossy().into_owned(),
                    unit: self.unit(request)?,
                    value,
                })
            })
            .collect()
    }

    /// The unit of a counter, such as `bytes` or `bytes/seconds`.
    fn unit(
        &self,
        request: &Request,
    ) -> Result<String, Error> {
        let mut units = Units::new();
        units.evaluator = self.evaluator;
        units.request = request;
        units.bytes = REQUEST_BYTES;
        units.factor_bytes = UNIT_BYTES;
        self.libraries.call("NVPW_MetricsEvaluator_GetMetricDimUnits", &mut units)?;
        let mut factors = vec![UnitFactor::default(); units.count];
        units.factors = factors.as_mut_ptr();
        self.libraries.call("NVPW_MetricsEvaluator_GetMetricDimUnits", &mut units)?;
        let mut parts = [Vec::new(), Vec::new()];
        for factor in factors {
            let mut name = UnitName::new();
            name.evaluator = self.evaluator;
            name.unit = factor.unit;
            self.libraries.call("NVPW_MetricsEvaluator_DimUnitToString", &mut name)?;
            // SAFETY: The evaluator returned a string that lives as long as it does.
            let text = unsafe { CStr::from_ptr(name.plural) }.to_string_lossy().into_owned();
            let part = &mut parts[usize::from(factor.exponent < 0)];
            part.extend(vec![text; usize::from(factor.exponent.unsigned_abs())]);
        }
        let [above, below] = parts.map(|part| part.join("*"));
        Ok(if below.is_empty() {
            above
        } else {
            format!("{above}/{below}")
        })
    }
}

impl Drop for Evaluator<'_> {
    fn drop(&mut self) {
        let mut object = Object::new();
        object.object = self.evaluator;
        // Nothing is left to do about an error here.
        let _ = self.libraries.call("NVPW_MetricsEvaluator_Destroy", &mut object);
    }
}
