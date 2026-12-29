use std::{
    ffi::{CStr, CString, c_char, c_void},
    mem,
    path::Path,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use ash::vk::{self, Handle};
use serde::Serialize;

use crate::{
    counters::{
        Error, PushValue,
        nvidia::{
            evaluator::{Bytes, Evaluator, Formulas, Plan},
            libraries::Libraries,
            workload::Workload,
        },
    },
    shader::ShaderRequest,
    vulkan::{Driver, ShaderDevice},
};

const NVIDIA: u32 = 0x10DE;
/// The name of the counted range around the kernel.
const RANGE: &CStr = c"kernel";
const RANGE_NAME_BYTES: usize = 64;
/// How long the thread that serves the GPU waits before it looks whether it is still needed.
const SERVICE_MILLISECONDS: u32 = 100;
const END_MILLISECONDS: u32 = 5_000;
const DECODE_INTERVAL: Duration = Duration::from_micros(200);

/// One run of a Vulkan kernel.
#[derive(Debug, Clone)]
pub struct KernelRun {
    pub shader: ShaderRequest,
    pub groups: [u32; 3],
    /// Push constants, each aligned to its own size.
    pub push: Vec<PushValue>,
    /// Size of every buffer that the kernel binds or gets as a push constant. They are zeros before each pass.
    pub buffer_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CounterValue {
    pub name: String,
    pub unit: String,
    pub value: f64,
}

#[derive(Debug, Serialize)]
pub struct KernelCounters {
    pub gpu: String,
    /// How often the kernel ran to count everything.
    pub passes: usize,
    pub counters: Vec<CounterValue>,
    /// Counters that NVIDIA's tools can only read around CUDA kernels, because they add instructions to them.
    pub uncounted: Vec<String>,
}

/// `NVPW_VK_Profiler_CounterDataImageOptions`
#[repr(C)]
struct VulkanDataOptions {
    size: usize,
    prefix: *const u64,
    prefix_bytes: usize,
    ranges: u32,
    nodes: u32,
    name_bytes: u32,
}

/// `CUpti_Profiler_CounterDataImageOptions`
#[repr(C)]
struct CuptiDataOptions {
    size: usize,
    reserved: *mut c_void,
    prefix: *const u64,
    prefix_bytes: usize,
    ranges: u32,
    nodes: u32,
    name_bytes: u32,
}

parameters!(InitializeLibrary {});
parameters!(InstanceExtensions { names: *const *const c_char, count: usize, api: u32, is_official: u8 });
parameters!(LoadDriver {
    instance: u64
});
parameters!(DeviceExtensions {
    names: *const *const c_char,
    count: usize,
    api: u32,
    is_official: u8,
    instance: u64,
    physical: u64,
    instance_functions: *mut c_void
});
parameters!(DeviceIndex {
    physical: u64,
    sli: usize,
    index: usize,
    instance: u64,
    device: u64,
    instance_functions: *mut c_void,
    device_functions: *mut c_void
});
parameters!(DeviceNames { index: usize, device: *const c_char, chip: *const c_char });
parameters!(Availability {
    instance: u64,
    physical: u64,
    device: u64,
    queue: u64,
    instance_functions: *mut c_void,
    device_functions: *mut c_void,
    bytes: usize,
    image: *mut u64
});
parameters!(DataSize { options_bytes: usize, options: *const c_void, bytes: usize });
parameters!(DataInitialize { options_bytes: usize, options: *const c_void, bytes: usize, image: *mut u64 });
parameters!(ScratchSize { bytes: usize, image: *mut u64, scratch_bytes: usize });
parameters!(ScratchInitialize { bytes: usize, image: *mut u64, scratch_bytes: usize, scratch: *mut u64 });
parameters!(TraceSize {
    ranges: usize,
    name_bytes: usize,
    bytes: usize
});
parameters!(BeginSession {
    device: u64,
    queue: u64,
    buffers: usize,
    buffer_bytes: usize,
    ranges: usize,
    launches: usize,
    instance: u64,
    physical: u64,
    instance_functions: *mut c_void,
    device_functions: *mut c_void
});
parameters!(EndSession {
    queue: u64,
    milliseconds: u32,
    is_expired: u8
});
parameters!(Service {
    queue: u64,
    operations: u32,
    milliseconds: u32,
    is_expired: u8
});
parameters!(SetConfig {
    queue: u64,
    config: *const u64,
    bytes: usize,
    first_level: u16,
    levels: u16,
    pass: usize,
    target_level: u16
});
parameters!(Queue {
    queue: u64
});
parameters!(EndPass {
    queue: u64,
    pass: usize,
    target_level: u16,
    is_complete: u8
});
parameters!(PushRange { commands: u64, name: *const c_char, name_bytes: usize });
parameters!(PopRange {
    commands: u64
});
parameters!(Decode {
    queue: u64,
    bytes: usize,
    image: *mut u64,
    scratch_bytes: usize,
    scratch: *mut u64,
    dropped_ranges: usize,
    dropped_bytes: usize,
    has_decoded_pass: u8,
    has_decoded_all: u8,
    config: *const u64,
    pass: usize
});

/// The functions that make the block for the collected counts: size, start, size of the scratch memory, its start.
const VULKAN_DATA: [&str; 4] = [
    "NVPW_VK_Profiler_CounterDataImage_CalculateSize",
    "NVPW_VK_Profiler_CounterDataImage_Initialize",
    "NVPW_VK_Profiler_CounterDataImage_CalculateScratchBufferSize",
    "NVPW_VK_Profiler_CounterDataImage_InitializeScratchBuffer",
];
const CUPTI_DATA: [&str; 4] = [
    "cuptiProfilerCounterDataImageCalculateSize",
    "cuptiProfilerCounterDataImageInitialize",
    "cuptiProfilerCounterDataImageCalculateScratchBufferSize",
    "cuptiProfilerCounterDataImageInitializeScratchBuffer",
];

/// Counts around kernels on one queue.
struct Profiler<'a> {
    libraries: &'a Libraries,
    device: &'a ShaderDevice,
    queue: vk::Queue,
    /// The lookup functions of the driver.
    instance_functions: *mut c_void,
    device_functions: *mut c_void,
    chip: CString,
    availability: Bytes,
}

/// # Safety
///
/// `names` must be `count` strings.
unsafe fn strings<'a>(
    names: *const *const c_char,
    count: usize,
) -> Vec<&'a CStr> {
    // SAFETY: The caller promises it.
    (0..count).map(|index| unsafe { CStr::from_ptr(*names.add(index)) }).collect()
}

/// Turns on what NVIDIA's profiler needs.
fn device(libraries: &Libraries) -> Result<ShaderDevice, Error> {
    let mut wanted = InstanceExtensions::new();
    wanted.api = vk::API_VERSION_1_3;
    libraries.call("NVPW_VK_Profiler_GetRequiredInstanceExtensions", &mut wanted)?;
    // SAFETY: The library returned this many names, which live as long as it.
    let driver = Driver::load(&unsafe { strings(wanted.names, wanted.count) })?;
    let gpu = driver.fastest_gpu()?;
    if gpu.properties.vendor_id != NVIDIA {
        return Err(Error::NotNvidia(gpu.name));
    }
    let mut load = LoadDriver::new();
    load.instance = driver.instance.handle().as_raw();
    libraries.call("NVPW_VK_LoadDriver", &mut load)?;
    let mut wanted = DeviceExtensions::new();
    wanted.api = vk::API_VERSION_1_3;
    wanted.instance = driver.instance.handle().as_raw();
    wanted.physical = gpu.raw.as_raw();
    wanted.instance_functions = driver.entry.static_fn().get_instance_proc_addr as *mut c_void;
    libraries.call("NVPW_VK_Profiler_GetRequiredDeviceExtensions", &mut wanted)?;
    // SAFETY: As above.
    let extensions = unsafe { strings(wanted.names, wanted.count) };
    Ok(ShaderDevice::new(driver, gpu, &extensions)?)
}

impl<'a> Profiler<'a> {
    fn new(
        libraries: &'a Libraries,
        device: &'a ShaderDevice,
    ) -> Result<Self, Error> {
        let instance_functions = device.driver.entry.static_fn().get_instance_proc_addr as *mut c_void;
        let device_functions = device.driver.instance.fp_v1_0().get_device_proc_addr as *mut c_void;
        // SAFETY: The device was made with one queue of this family.
        let queue = unsafe { device.raw.get_device_queue(device.gpu.family, 0) };
        let mut index = DeviceIndex::new();
        index.physical = device.gpu.raw.as_raw();
        index.instance = device.driver.instance.handle().as_raw();
        index.device = device.raw.handle().as_raw();
        index.instance_functions = instance_functions;
        index.device_functions = device_functions;
        libraries.call("NVPW_VK_Device_GetDeviceIndex", &mut index)?;
        let mut names = DeviceNames::new();
        names.index = index.index;
        libraries.call("NVPW_Device_GetNames", &mut names)?;
        let mut size = Availability::new();
        size.instance = index.instance;
        size.physical = index.physical;
        size.device = index.device;
        size.queue = queue.as_raw();
        size.instance_functions = instance_functions;
        size.device_functions = device_functions;
        libraries.call("NVPW_VK_Profiler_Queue_GetCounterAvailability", &mut size)?;
        let mut availability = Bytes::new(size.bytes);
        size.image = availability.words.as_mut_ptr();
        libraries.call("NVPW_VK_Profiler_Queue_GetCounterAvailability", &mut size)?;
        Ok(Self {
            libraries,
            device,
            queue,
            instance_functions,
            device_functions,
            // SAFETY: The library returned a string.
            chip: unsafe { CStr::from_ptr(names.chip) }.to_owned(),
            availability,
        })
    }

    /// Room for the counts of one range, and scratch memory to decode them.
    fn data(
        &self,
        formulas: Formulas,
        prefix: &Bytes,
    ) -> Result<[Bytes; 2], Error> {
        let vulkan = VulkanDataOptions {
            size: mem::offset_of!(VulkanDataOptions, name_bytes) + size_of::<u32>(),
            prefix: prefix.words.as_ptr(),
            prefix_bytes: prefix.len,
            ranges: 1,
            nodes: 2,
            name_bytes: RANGE_NAME_BYTES as u32,
        };
        let cupti = CuptiDataOptions {
            size: mem::offset_of!(CuptiDataOptions, name_bytes) + size_of::<u32>(),
            reserved: ptr::null_mut(),
            prefix: vulkan.prefix,
            prefix_bytes: vulkan.prefix_bytes,
            ranges: vulkan.ranges,
            nodes: vulkan.nodes,
            name_bytes: vulkan.name_bytes,
        };
        let (functions, options_bytes, options) = match formulas {
            Formulas::Vulkan => (VULKAN_DATA, vulkan.size, (&raw const vulkan).cast()),
            Formulas::Cuda => (CUPTI_DATA, cupti.size, (&raw const cupti).cast()),
        };
        let mut size = DataSize::new();
        size.options_bytes = options_bytes;
        size.options = options;
        self.libraries.call(functions[0], &mut size)?;
        let mut data = Bytes::new(size.bytes);
        let mut initialize = DataInitialize::new();
        initialize.options_bytes = options_bytes;
        initialize.options = options;
        initialize.bytes = data.len;
        initialize.image = data.words.as_mut_ptr();
        self.libraries.call(functions[1], &mut initialize)?;
        let mut size = ScratchSize::new();
        size.bytes = data.len;
        size.image = data.words.as_mut_ptr();
        self.libraries.call(functions[2], &mut size)?;
        let mut scratch = Bytes::new(size.scratch_bytes);
        let mut initialize = ScratchInitialize::new();
        initialize.bytes = data.len;
        initialize.image = data.words.as_mut_ptr();
        initialize.scratch_bytes = scratch.len;
        initialize.scratch = scratch.words.as_mut_ptr();
        self.libraries.call(functions[3], &mut initialize)?;
        Ok([data, scratch])
    }

    /// Repeats the kernel until everything in the plan is counted. Returns the counts and the number of passes.
    fn collect(
        &self,
        formulas: Formulas,
        plan: &Plan,
        workload: &Workload,
    ) -> Result<(Bytes, usize), Error> {
        let [mut data, mut scratch] = self.data(formulas, &plan.prefix)?;
        let mut trace = TraceSize::new();
        trace.ranges = 1;
        trace.name_bytes = RANGE_NAME_BYTES;
        self.libraries.call("NVPW_VK_Profiler_CalcTraceBufferSize", &mut trace)?;
        let queue = self.queue.as_raw();
        let mut begin = BeginSession::new();
        begin.device = self.device.raw.handle().as_raw();
        begin.queue = queue;
        begin.buffers = 1;
        begin.buffer_bytes = trace.bytes;
        begin.ranges = 1;
        begin.launches = 1;
        begin.instance = self.device.driver.instance.handle().as_raw();
        begin.physical = self.device.gpu.raw.as_raw();
        begin.instance_functions = self.instance_functions;
        begin.device_functions = self.device_functions;
        self.libraries.call("NVPW_VK_Profiler_Queue_BeginSession", &mut begin)?;
        let is_over = AtomicBool::new(false);
        let libraries = self.libraries;
        thread::scope(|scope| {
            // The GPU asks the CPU to do parts of the setup, and submissions wait until a thread has done them.
            let service = scope.spawn(|| {
                while !is_over.load(Ordering::Relaxed) {
                    let mut service = Service::new();
                    service.queue = queue;
                    service.milliseconds = SERVICE_MILLISECONDS;
                    let served = libraries.call("NVPW_VK_Queue_ServicePendingGpuOperations", &mut service);
                    // The session may end right before the call.
                    if !is_over.load(Ordering::Relaxed) {
                        served?;
                    }
                }
                Ok(())
            });
            let passes = self.repeat(plan, workload, &mut data, &mut scratch);
            is_over.store(true, Ordering::Relaxed);
            let mut end = EndSession::new();
            end.queue = queue;
            end.milliseconds = END_MILLISECONDS;
            let ended = libraries.call("NVPW_VK_Profiler_Queue_EndSession", &mut end);
            let served = service.join().expect("the service thread does not panic");
            let passes = passes?;
            ended?;
            served.map(|()| passes)
        })
        .map(|passes| (data, passes))
    }

    fn repeat(
        &self,
        plan: &Plan,
        workload: &Workload,
        data: &mut Bytes,
        scratch: &mut Bytes,
    ) -> Result<usize, Error> {
        let mut config = SetConfig::new();
        config.queue = self.queue.as_raw();
        config.config = plan.config.words.as_ptr();
        config.bytes = plan.config.len;
        config.first_level = 1;
        config.levels = 1;
        config.target_level = 1;
        self.libraries.call("NVPW_VK_Profiler_Queue_SetConfig", &mut config)?;
        for passes in 1.. {
            workload.reset()?;
            let commands = workload.begin()?;
            let mut push = PushRange::new();
            push.commands = commands.as_raw();
            push.name = RANGE.as_ptr();
            push.name_bytes = RANGE.count_bytes();
            self.libraries.call("NVPW_VK_Profiler_CommandBuffer_PushRange", &mut push)?;
            workload.dispatch(commands);
            let mut pop = PopRange::new();
            pop.commands = commands.as_raw();
            self.libraries.call("NVPW_VK_Profiler_CommandBuffer_PopRange", &mut pop)?;
            let mut begin = Queue::new();
            begin.queue = self.queue.as_raw();
            self.libraries.call("NVPW_VK_Profiler_Queue_BeginPass", &mut begin)?;
            workload.submit(commands)?;
            let mut end = EndPass::new();
            end.queue = self.queue.as_raw();
            self.libraries.call("NVPW_VK_Profiler_Queue_EndPass", &mut end)?;
            if self.decode(data, scratch)? {
                return Ok(passes);
            }
        }
        unreachable!("NVIDIA's library ends the passes")
    }

    /// Waits for the counts of the last pass. Returns whether it was the last one needed.
    fn decode(
        &self,
        data: &mut Bytes,
        scratch: &mut Bytes,
    ) -> Result<bool, Error> {
        loop {
            let mut decode = Decode::new();
            decode.queue = self.queue.as_raw();
            decode.bytes = data.len;
            decode.image = data.words.as_mut_ptr();
            decode.scratch_bytes = scratch.len;
            decode.scratch = scratch.words.as_mut_ptr();
            self.libraries.call("NVPW_VK_Profiler_Queue_DecodeCounters", &mut decode)?;
            if decode.dropped_ranges + decode.dropped_bytes != 0 {
                return Err(Error::Dropped);
            }
            if decode.has_decoded_pass != 0 {
                return Ok(decode.has_decoded_all != 0);
            }
            thread::sleep(DECODE_INTERVAL);
        }
    }
}

/// Runs a Vulkan kernel as often as the GPU needs to count `names` around it, or every counter if `names` is empty.
/// `cupti` is the folder with CUPTI if it is not the CUDA toolkit's own.
pub fn profile(
    run: &KernelRun,
    names: &[String],
    cupti: Option<&Path>,
) -> Result<KernelCounters, Error> {
    let libraries = Libraries::load(cupti)?;
    libraries.call("NVPW_InitializeHost", &mut InitializeLibrary::new())?;
    libraries.call("NVPW_InitializeTarget", &mut InitializeLibrary::new())?;
    let device = device(&libraries)?;
    let profiler = Profiler::new(&libraries, &device)?;
    let workload = Workload::new(&device, profiler.queue, run)?;
    let evaluator = |formulas| Evaluator::new(&libraries, formulas, &profiler.chip, &profiler.availability);
    let [mut cuda, mut vulkan] = [evaluator(Formulas::Cuda)?, evaluator(Formulas::Vulkan)?];
    let mut wanted = if names.is_empty() {
        let mut all = cuda.all_names()?;
        all.extend(vulkan.all_names()?);
        all.sort_unstable();
        all.dedup();
        all
    } else {
        names.iter().map(|name| CString::new(name.as_str())).collect::<Result<_, _>>()?
    };
    if let Some(name) = wanted.iter().find(|name| !cuda.knows(name) && !vulkan.knows(name)) {
        return Err(Error::UnknownCounter(name.to_string_lossy().into_owned()));
    }
    // CUDA's formulas know most counters, so the rest needs a second round.
    let for_cuda = wanted.extract_if(.., |name| cuda.knows(name)).collect();
    let mut result = KernelCounters {
        gpu: device.gpu.name.clone(),
        passes: 0,
        counters: Vec::new(),
        uncounted: Vec::new(),
    };
    for (evaluator, names) in [(&mut cuda, for_cuda), (&mut vulkan, wanted)] {
        let (plan, uncounted) = evaluator.plan(names)?;
        result.uncounted.extend(uncounted.iter().map(|name| name.to_string_lossy().into_owned()));
        if evaluator.names.is_empty() {
            continue;
        }
        let (data, passes) = profiler.collect(evaluator.formulas, &plan, &workload)?;
        result.passes += passes;
        result.counters.extend(evaluator.evaluate(&data)?);
    }
    result.counters.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(result)
}
