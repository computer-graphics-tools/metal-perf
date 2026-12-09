use std::{
    ffi::{CStr, CString, c_char, c_void},
    mem::transmute,
    os::raw::c_int,
    time::Duration,
};

use serde::Serialize;

use crate::telemetry::{
    Error,
    cf::{
        CfArrayRef, CfDictionaryRef, CfMutableDictionaryRef, CfOwned, CfStringRef, CfTypeRef, cf_array_get,
        cf_array_len, cf_data_bytes, cf_describe, cf_dict_entries, cf_dict_get, cf_number_i64, cf_string,
        cf_string_to_string,
    },
    smc::SmcSnapshot,
};

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;
const FORMAT_SIMPLE: u8 = 1;
const FORMAT_STATE: u8 = 2;
const ERROR_SINT64: i64 = i64::MIN;
const ERROR_RESIDENCY: u64 = 0x8000_0000_0000_0000;

type FnCopyChannelsInGroup = unsafe extern "C" fn(CfStringRef, CfStringRef, u64, u64, u64) -> CfMutableDictionaryRef;
type FnMergeChannels = unsafe extern "C" fn(CfMutableDictionaryRef, CfDictionaryRef, *mut CfTypeRef) -> c_int;
type FnCreateSubscription = unsafe extern "C" fn(
    *mut c_void,
    CfMutableDictionaryRef,
    *mut CfMutableDictionaryRef,
    u64,
    *mut CfTypeRef,
) -> *const c_void;
type FnCreateSamples = unsafe extern "C" fn(*const c_void, CfMutableDictionaryRef, *mut CfTypeRef) -> CfDictionaryRef;
type FnCreateSamplesDelta = unsafe extern "C" fn(CfDictionaryRef, CfDictionaryRef, *mut CfTypeRef) -> CfDictionaryRef;
type FnChannelGetString = unsafe extern "C" fn(CfDictionaryRef) -> CfStringRef;
type FnChannelGetFormat = unsafe extern "C" fn(CfDictionaryRef) -> u8;
type FnSimpleGetInteger = unsafe extern "C" fn(CfDictionaryRef, *mut i64) -> i64;
type FnStateGetCount = unsafe extern "C" fn(CfDictionaryRef) -> i32;
type FnStateGetName = unsafe extern "C" fn(CfDictionaryRef, u32) -> CfStringRef;
type FnStateGetResidency = unsafe extern "C" fn(CfDictionaryRef, u32) -> u64;
type FnStateGetDutyCycle = unsafe extern "C" fn(CfDictionaryRef, u32) -> f64;

unsafe extern "C" {
    fn dlopen(
        filename: *const c_char,
        flags: c_int,
    ) -> *mut c_void;
    fn dlsym(
        handle: *mut c_void,
        symbol: *const c_char,
    ) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CfMutableDictionaryRef;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: CfDictionaryRef,
        existing: *mut u32,
    ) -> c_int;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CfStringRef,
        allocator: *const c_void,
        options: u32,
    ) -> CfTypeRef;
    fn IORegistryEntryGetName(
        entry: u32,
        name: *mut c_char,
    ) -> c_int;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

#[derive(Debug, Clone, Serialize)]
pub struct EnergyChannel {
    pub channel: String,
    pub subgroup: Option<String>,
    pub raw_value: i64,
    pub unit: String,
    pub energy_mj: f64,
    pub power_w: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PStateSample {
    pub state: String,
    pub duty_pct: f64,
    pub residency: u64,
    pub mhz: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IoAcceleratorStats {
    pub device_utilization_pct: Option<u64>,
    pub in_use_system_memory_bytes: Option<u64>,
    pub alloc_system_memory_bytes: Option<u64>,
    pub renderer_utilization_pct: Option<u64>,
    pub tiler_utilization_pct: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryDelta {
    pub duration_ms: f64,
    pub thermal_state: String,
    pub ioaccel: IoAcceleratorStats,
    pub gpu_active_pct: Option<f64>,
    pub gpu_freq_mhz: Option<f64>,
    pub gpu_energy_mj: Option<f64>,
    pub gpu_power_w: Option<f64>,
    pub afr_freq_mhz: Option<f64>,
    pub pwrctrl_state: Option<String>,
    pub cltm_throttled: bool,
    pub pmu_throttle_reason: Option<String>,
    pub ppm_budget_pct: Option<f64>,
    pub dram_read_gbs: Option<f64>,
    pub dram_write_gbs: Option<f64>,
    pub dram_total_gbs: Option<f64>,
    pub dram_peak_bucket_gbs: Option<f64>,
    pub fabric_total_gbs: Option<f64>,
    pub agx_mem_latency_cycles: Option<f64>,
    pub gpu_temp_c: Option<f64>,
    pub dram_temp_c: Option<f64>,
    pub cpu_temp_c: Option<f64>,
    pub ane_temp_c: Option<f64>,
    pub fan_rpm: Vec<f64>,
    pub system_power_w: Option<f64>,
    pub soc_power_w: Option<f64>,
    pub pcpu_power_w: Option<f64>,
    pub mcpu_power_w: Option<f64>,
    pub dc_in_power_w: Option<f64>,
    pub p_states: Vec<PStateSample>,
    pub energy_channels: Vec<EnergyChannel>,
}

impl TelemetryDelta {
    pub fn with_smc(
        mut self,
        smc: SmcSnapshot,
    ) -> Self {
        self.gpu_temp_c = smc.gpu_temp_c;
        self.dram_temp_c = smc.dram_temp_c;
        self.cpu_temp_c = smc.cpu_temp_c;
        self.ane_temp_c = smc.ane_temp_c;
        self.fan_rpm = smc.fan_rpm;
        self.system_power_w = smc.system_power_w;
        self.soc_power_w = smc.soc_power_w;
        self.pcpu_power_w = smc.pcpu_power_w;
        self.mcpu_power_w = smc.mcpu_power_w;
        self.dc_in_power_w = smc.dc_in_power_w;
        self
    }
}

pub fn is_gpu_idle(telemetry: &TelemetryDelta) -> bool {
    if telemetry.dram_total_gbs.is_some_and(|bw| bw > 18.0) {
        return false;
    }
    let classic_idle = telemetry.ioaccel.device_utilization_pct.is_some_and(|u| u <= 25)
        && telemetry.gpu_active_pct.is_none_or(|a| a <= 25.0);
    if classic_idle {
        return true;
    }
    let Some(power_w) = telemetry.gpu_power_w else {
        return false;
    };
    let Some(freq_mhz) = telemetry.gpu_freq_mhz else {
        return false;
    };
    let peak_mhz = telemetry.p_states.iter().filter_map(|s| s.mhz).fold(0.0f64, f64::max);
    let scaled_active = if peak_mhz > 0.0 {
        telemetry.gpu_active_pct.unwrap_or(0.0) * (freq_mhz / peak_mhz)
    } else {
        return false;
    };
    power_w <= 1.25 && freq_mhz <= 500.0 && scaled_active <= 14.0
}

pub fn is_ready(
    telemetry: &TelemetryDelta,
    max_gpu_temp: Option<f64>,
) -> bool {
    telemetry.thermal_state == "Nominal"
        && is_gpu_idle(telemetry)
        && !telemetry.cltm_throttled
        && max_gpu_temp.is_none_or(|cap| telemetry.gpu_temp_c.is_none_or(|g| g <= cap))
}

#[derive(Debug, Clone)]
pub struct StateEntry {
    pub name: String,
    pub residency: u64,
    pub duty_pct: Option<f64>,
}

struct IoReportApi {
    copy_channels_in_group: FnCopyChannelsInGroup,
    merge_channels: FnMergeChannels,
    create_subscription: FnCreateSubscription,
    create_samples: FnCreateSamples,
    create_samples_delta: FnCreateSamplesDelta,
    channel_get_group: FnChannelGetString,
    channel_get_subgroup: FnChannelGetString,
    channel_get_name: FnChannelGetString,
    channel_get_unit_label: FnChannelGetString,
    channel_get_format: FnChannelGetFormat,
    simple_get_integer_value: FnSimpleGetInteger,
    state_get_count: FnStateGetCount,
    state_get_name_for_index: FnStateGetName,
    state_get_residency: FnStateGetResidency,
    state_get_duty_cycle: FnStateGetDutyCycle,
}

impl IoReportApi {
    fn load() -> Result<Self, Error> {
        let path = c"/usr/lib/libIOReport.dylib";
        // SAFETY: Opening a standard system dylib with lazy local symbol resolution.
        let handle = unsafe { dlopen(path.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
        if handle.is_null() {
            // SAFETY: `dlerror` returns a thread-local C error string after failed `dlopen`.
            let err_ptr = unsafe { dlerror() };
            let reason = if err_ptr.is_null() {
                "unknown dlopen failure".to_owned()
            } else {
                // SAFETY: `dlerror` is NUL-terminated.
                unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy().into_owned()
            };
            return Err(Error::Dlopen {
                path: "/usr/lib/libIOReport.dylib".into(),
                reason,
            });
        }

        // SAFETY: Signatures match `/usr/lib/libIOReport.dylib` ABI including 5-arg `IOReportCopyChannelsInGroup`.
        unsafe {
            Ok(Self {
                copy_channels_in_group: load_sym(handle, "IOReportCopyChannelsInGroup")?,
                merge_channels: load_sym(handle, "IOReportMergeChannels")?,
                create_subscription: load_sym(handle, "IOReportCreateSubscription")?,
                create_samples: load_sym(handle, "IOReportCreateSamples")?,
                create_samples_delta: load_sym(handle, "IOReportCreateSamplesDelta")?,
                channel_get_group: load_sym(handle, "IOReportChannelGetGroup")?,
                channel_get_subgroup: load_sym(handle, "IOReportChannelGetSubGroup")?,
                channel_get_name: load_sym(handle, "IOReportChannelGetChannelName")?,
                channel_get_unit_label: load_sym(handle, "IOReportChannelGetUnitLabel")?,
                channel_get_format: load_sym(handle, "IOReportChannelGetFormat")?,
                simple_get_integer_value: load_sym(handle, "IOReportSimpleGetIntegerValue")?,
                state_get_count: load_sym(handle, "IOReportStateGetCount")?,
                state_get_name_for_index: load_sym(handle, "IOReportStateGetNameForIndex")?,
                state_get_residency: load_sym(handle, "IOReportStateGetResidency")?,
                state_get_duty_cycle: load_sym(handle, "IOReportStateGetDutyCycle")?,
            })
        }
    }
}

pub struct IoReportSampler {
    api: IoReportApi,
    subscription: CfOwned<u8>,
    channels: CfOwned<u8>,
    gpu_dvfs_mhz: Vec<f64>,
    afr_dvfs_mhz: Vec<f64>,
}

pub struct SampleSnapshot(CfOwned<u8>);

impl IoReportSampler {
    pub fn open() -> Result<Self, Error> {
        let api = IoReportApi::load()?;
        let mut combined: Option<CfOwned<u8>> = None;
        for group in ["Energy Model", "GPU Stats", "PMP0"] {
            let group_cf = cf_string(group)?;
            // SAFETY: 5-argument `IOReportCopyChannelsInGroup(group, subgroup, 0, 0, 0)` ABI.
            let dict = unsafe { (api.copy_channels_in_group)(group_cf.as_ptr(), std::ptr::null(), 0, 0, 0) };
            let Some(dict_owned) = CfOwned::<u8>::from_raw(dict.cast_const()) else {
                continue;
            };
            let has_channels =
                cf_dict_get(dict_owned.as_ptr(), "IOReportChannels").is_some_and(|arr| cf_array_len(arr) > 0);
            if !has_channels {
                continue;
            }
            match &combined {
                None => combined = Some(dict_owned),
                Some(base) => {
                    let mut merge_err: CfTypeRef = std::ptr::null();
                    // SAFETY: Both channel dictionaries are valid owned CF dictionaries.
                    let rc =
                        unsafe { (api.merge_channels)(base.as_mut_ptr(), dict_owned.as_ptr(), &raw mut merge_err) };
                    let merge_err_owned = CfOwned::<u8>::from_raw(merge_err);
                    if rc != 0 {
                        return Err(Error::IoReport {
                            call: "IOReportMergeChannels",
                            detail: merge_err_owned
                                .as_ref()
                                .map(|e| cf_describe(e.as_ptr()))
                                .unwrap_or_else(|| format!("status {rc}")),
                        });
                    }
                },
            }
        }
        let channels = combined.ok_or_else(|| Error::IoReport {
            call: "IOReportCopyChannelsInGroup",
            detail: "none of Energy Model, GPU Stats, or PMP0 returned any channels".to_owned(),
        })?;

        let mut sub_channels: CfMutableDictionaryRef = std::ptr::null_mut();
        let mut sub_err: CfTypeRef = std::ptr::null();
        // SAFETY: `channels` and output pointers satisfy `IOReportCreateSubscription` contract.
        let sub_raw = unsafe {
            (api.create_subscription)(
                std::ptr::null_mut(),
                channels.as_mut_ptr(),
                &raw mut sub_channels,
                0,
                &raw mut sub_err,
            )
        };
        let sub_err_owned = CfOwned::<u8>::from_raw(sub_err);
        let subscription = CfOwned::<u8>::from_raw(sub_raw).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSubscription",
            detail: sub_err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null subscription".to_owned()),
        })?;
        let subscribed_channels =
            CfOwned::<u8>::from_raw(sub_channels.cast_const()).ok_or_else(|| Error::IoReport {
                call: "IOReportCreateSubscription",
                detail: "returned null subscribed channels dictionary".to_owned(),
            })?;

        Ok(Self {
            api,
            subscription,
            channels: subscribed_channels,
            gpu_dvfs_mhz: query_pmgr_voltage_states("voltage-states9"),
            afr_dvfs_mhz: query_pmgr_voltage_states("voltage-states31"),
        })
    }

    pub fn sample(&self) -> Result<SampleSnapshot, Error> {
        let mut err: CfTypeRef = std::ptr::null();
        // SAFETY: Subscription and subscribed channels remain valid for `self`'s lifetime.
        let sample =
            unsafe { (self.api.create_samples)(self.subscription.as_ptr(), self.channels.as_mut_ptr(), &raw mut err) };
        let err_owned = CfOwned::<u8>::from_raw(err);
        let owned = CfOwned::<u8>::from_raw(sample).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSamples",
            detail: err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null samples".to_owned()),
        })?;
        Ok(SampleSnapshot(owned))
    }

    pub fn delta(
        &self,
        before: &SampleSnapshot,
        after: &SampleSnapshot,
        elapsed: Duration,
    ) -> Result<TelemetryDelta, Error> {
        let mut err: CfTypeRef = std::ptr::null();
        // SAFETY: Both sample snapshots were produced by `IOReportCreateSamples`.
        let delta_raw = unsafe { (self.api.create_samples_delta)(before.0.as_ptr(), after.0.as_ptr(), &raw mut err) };
        let err_owned = CfOwned::<u8>::from_raw(err);
        let delta_owned = CfOwned::<u8>::from_raw(delta_raw).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSamplesDelta",
            detail: err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null delta".to_owned()),
        })?;

        let duration_ms = elapsed.as_secs_f64() * 1e3;
        let elapsed_s = elapsed.as_secs_f64().max(1e-6);

        let mut energy_channels = Vec::new();
        let mut p_states = Vec::new();
        let mut afr_states = Vec::new();
        let mut pwrctrl_state = None;
        let mut cltm_throttled = false;
        let mut pmu_throttle_reason = None;
        let mut ppm_budget_pct = None;
        let mut dram_read_gbs = None;
        let mut dram_write_gbs = None;
        let mut dram_total_gbs = None;
        let mut dram_peak_bucket_gbs = None;
        let mut fabric_total_gbs = None;
        let mut agx_mem_latency_cycles = None;

        if let Some(array) = cf_dict_get(delta_owned.as_ptr(), "IOReportChannels") {
            let count = cf_array_len(array as CfArrayRef);
            for index in 0..count {
                let Some(channel_ptr) = cf_array_get(array as CfArrayRef, index) else {
                    continue;
                };
                // SAFETY: Each item in `"IOReportChannels"` is an IOReport channel CFDictionaryRef.
                let group = unsafe { cf_string_to_string((self.api.channel_get_group)(channel_ptr)) };
                // SAFETY: Valid channel dictionary.
                let subgroup = unsafe { cf_string_to_string((self.api.channel_get_subgroup)(channel_ptr)) };
                // SAFETY: Valid channel dictionary.
                let name = unsafe { cf_string_to_string((self.api.channel_get_name)(channel_ptr)) }
                    .unwrap_or_else(|| format!("channel_{index}"));
                // SAFETY: Valid channel dictionary.
                let unit =
                    unsafe { cf_string_to_string((self.api.channel_get_unit_label)(channel_ptr)) }.unwrap_or_default();
                // SAFETY: Valid channel dictionary.
                let format = unsafe { (self.api.channel_get_format)(channel_ptr) };

                match (group.as_deref(), subgroup.as_deref(), name.as_str(), format) {
                    (Some("Energy Model"), _, "GPU Energy", FORMAT_SIMPLE) => {
                        let mut dummy_unit = 0i64;
                        // SAFETY: Channel verified to have Simple format.
                        let raw = unsafe { (self.api.simple_get_integer_value)(channel_ptr, &raw mut dummy_unit) };
                        if raw != ERROR_SINT64 {
                            let energy_mj = scale_to_mj(raw, &unit);
                            let power_w = (energy_mj * 1e-3) / elapsed_s;
                            energy_channels.push(EnergyChannel {
                                channel: name,
                                subgroup,
                                raw_value: raw,
                                unit,
                                energy_mj,
                                power_w,
                            });
                        }
                    },
                    (Some("GPU Stats"), _, "GPUPH", FORMAT_STATE) => {
                        p_states = to_p_states(&self.read_channel_states(channel_ptr), &self.gpu_dvfs_mhz);
                    },
                    (Some("GPU Stats"), _, "AFRSTATE", FORMAT_STATE) => {
                        afr_states = to_p_states(&self.read_channel_states(channel_ptr), &self.afr_dvfs_mhz);
                    },
                    (Some("GPU Stats"), _, "PWRCTRL", FORMAT_STATE) => {
                        pwrctrl_state = highest_duty_state(&self.read_channel_states(channel_ptr));
                    },
                    (Some("GPU Stats"), _, "GPU_CLTM", FORMAT_STATE) => {
                        cltm_throttled = is_cltm_throttled(&self.read_channel_states(channel_ptr));
                    },
                    (Some("GPU Stats"), _, "PMU_RC", FORMAT_STATE) => {
                        pmu_throttle_reason = summarize_pmu_throttle(&self.read_channel_states(channel_ptr));
                    },
                    (Some("GPU Stats"), _, "GPU_PPM", FORMAT_STATE) => {
                        ppm_budget_pct = summarize_ppm_budget(&self.read_channel_states(channel_ptr));
                    },
                    (Some("PMP0"), Some("DCS BW"), "AMCC RD", FORMAT_STATE) => {
                        dram_read_gbs = summarize_bw_buckets(&self.read_channel_states(channel_ptr)).0;
                    },
                    (Some("PMP0"), Some("DCS BW"), "AMCC WR", FORMAT_STATE) => {
                        dram_write_gbs = summarize_bw_buckets(&self.read_channel_states(channel_ptr)).0;
                    },
                    (Some("PMP0"), Some("DCS BW"), "AMCC RD+WR", FORMAT_STATE) => {
                        let (mean, peak) = summarize_bw_buckets(&self.read_channel_states(channel_ptr));
                        dram_total_gbs = mean;
                        dram_peak_bucket_gbs = peak;
                    },
                    (Some("PMP0"), Some("AFR BW"), "AMCC RD+WR", FORMAT_STATE) => {
                        fabric_total_gbs = summarize_bw_buckets(&self.read_channel_states(channel_ptr)).0;
                    },
                    (Some("PMP0"), Some("AGX"), "Mem Latency", FORMAT_STATE) => {
                        agx_mem_latency_cycles = summarize_mem_latency(&self.read_channel_states(channel_ptr));
                    },
                    _ => {},
                }
            }
        }

        let (gpu_active_pct, gpu_freq_mhz) = summarize_p_states(&p_states);
        let (_, afr_freq_mhz) = summarize_p_states(&afr_states);
        let gpu_energy_mj = energy_channels.iter().find(|ch| ch.channel == "GPU Energy").map(|ch| ch.energy_mj);
        let gpu_power_w = gpu_energy_mj.map(|mj| (mj * 1e-3) / elapsed_s);

        Ok(TelemetryDelta {
            duration_ms,
            thermal_state: query_thermal_state(),
            ioaccel: query_ioaccel_stats()?,
            gpu_active_pct,
            gpu_freq_mhz,
            gpu_energy_mj,
            gpu_power_w,
            afr_freq_mhz,
            pwrctrl_state,
            cltm_throttled,
            pmu_throttle_reason,
            ppm_budget_pct,
            dram_read_gbs,
            dram_write_gbs,
            dram_total_gbs,
            dram_peak_bucket_gbs,
            fabric_total_gbs,
            agx_mem_latency_cycles,
            gpu_temp_c: None,
            dram_temp_c: None,
            cpu_temp_c: None,
            ane_temp_c: None,
            fan_rpm: Vec::new(),
            system_power_w: None,
            soc_power_w: None,
            pcpu_power_w: None,
            mcpu_power_w: None,
            dc_in_power_w: None,
            p_states,
            energy_channels,
        })
    }

    fn read_channel_states(
        &self,
        channel_ptr: CfDictionaryRef,
    ) -> Vec<StateEntry> {
        // SAFETY: Caller verified `channel_ptr` has `FORMAT_STATE`.
        let state_count = unsafe { (self.api.state_get_count)(channel_ptr) };
        if state_count <= 0 {
            return Vec::new();
        }
        let mut entries = Vec::with_capacity(state_count as usize);
        for state_idx in 0..(state_count as u32) {
            // SAFETY: `state_idx < state_count`.
            let name = unsafe { cf_string_to_string((self.api.state_get_name_for_index)(channel_ptr, state_idx)) }
                .unwrap_or_else(|| format!("P{state_idx}"));
            // SAFETY: `state_idx < state_count`.
            let residency = unsafe { (self.api.state_get_residency)(channel_ptr, state_idx) };
            if residency == ERROR_RESIDENCY {
                continue;
            }
            // SAFETY: Duty cycle returns fraction in `0.0..=1.0`, or NaN when residency sum is 0.
            let duty = unsafe { (self.api.state_get_duty_cycle)(channel_ptr, state_idx) };
            let duty_pct = (!duty.is_nan()).then_some((duty * 100.0).clamp(0.0, 100.0));
            entries.push(StateEntry {
                name,
                residency,
                duty_pct,
            });
        }
        entries
    }
}

pub fn query_ioaccel_stats() -> Result<IoAcceleratorStats, Error> {
    // SAFETY: `IOServiceMatching` consumes a NUL-terminated service class name.
    let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
    if matching.is_null() {
        return Err(Error::IoKit {
            query: "IOServiceMatching(IOAccelerator)",
            status: -1,
        });
    }
    let mut iterator = 0u32;
    // SAFETY: `IOServiceGetMatchingServices` takes ownership of `matching`.
    let status = unsafe { IOServiceGetMatchingServices(0, matching.cast_const(), &raw mut iterator) };
    if status != 0 {
        return Err(Error::IoKit {
            query: "IOServiceGetMatchingServices",
            status,
        });
    }

    let perf_key = cf_string("PerformanceStatistics")?;
    let mut stats = IoAcceleratorStats {
        device_utilization_pct: None,
        in_use_system_memory_bytes: None,
        alloc_system_memory_bytes: None,
        renderer_utilization_pct: None,
        tiler_utilization_pct: None,
    };

    // SAFETY: Iterate IOKit registry objects cleanly and release each object handle.
    unsafe {
        loop {
            let service = IOIteratorNext(iterator);
            if service == 0 {
                break;
            }
            let prop_raw = IORegistryEntryCreateCFProperty(service, perf_key.as_ptr(), std::ptr::null(), 0);
            IOObjectRelease(service);
            let Some(prop_owned) = CfOwned::<u8>::from_raw(prop_raw) else {
                continue;
            };
            let entries = cf_dict_entries(prop_owned.as_ptr());
            if entries.is_empty() {
                continue;
            }
            for (k, v) in entries {
                let Some(val) = cf_number_i64(v).and_then(|n| u64::try_from(n).ok()) else {
                    continue;
                };
                match k.as_str() {
                    "Device Utilization %" => stats.device_utilization_pct = Some(val),
                    "In use system memory" => stats.in_use_system_memory_bytes = Some(val),
                    "Alloc system memory" => stats.alloc_system_memory_bytes = Some(val),
                    "Renderer Utilization %" => stats.renderer_utilization_pct = Some(val),
                    "Tiler Utilization %" => stats.tiler_utilization_pct = Some(val),
                    _ => {},
                }
            }
            if stats.device_utilization_pct.is_some() {
                break;
            }
        }
        IOObjectRelease(iterator);
    }

    Ok(stats)
}

pub fn query_pmgr_voltage_states(key: &str) -> Vec<f64> {
    // SAFETY: Locate `AppleARMIODevice` named `"pmgr"` and parse `(freq_hz: u32, mv: u32)` pairs.
    unsafe {
        let matching = IOServiceMatching(c"AppleARMIODevice".as_ptr());
        if matching.is_null() {
            return Vec::new();
        }
        let mut iterator = 0u32;
        if IOServiceGetMatchingServices(0, matching.cast_const(), &raw mut iterator) != 0 {
            return Vec::new();
        }
        let Ok(cf_key) = cf_string(key) else {
            IOObjectRelease(iterator);
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut name_buf = [0 as c_char; 128];
        loop {
            let service = IOIteratorNext(iterator);
            if service == 0 {
                break;
            }
            let got_name = IORegistryEntryGetName(service, name_buf.as_mut_ptr()) == 0;
            let is_pmgr = got_name && CStr::from_ptr(name_buf.as_ptr()).to_str() == Ok("pmgr");
            if is_pmgr {
                let raw = IORegistryEntryCreateCFProperty(service, cf_key.as_ptr(), std::ptr::null(), 0);
                if let Some(owned) = CfOwned::<u8>::from_raw(raw)
                    && let Some(bytes) = cf_data_bytes(owned.as_ptr())
                {
                    out = decode_voltage_states_mhz(&bytes);
                }
            }
            IOObjectRelease(service);
            if !out.is_empty() {
                break;
            }
        }
        IOObjectRelease(iterator);
        out
    }
}

pub fn decode_voltage_states_mhz(bytes: &[u8]) -> Vec<f64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64 / 1e6)
        .collect()
}

pub fn resolve_state_mhz(
    state: &str,
    dvfs_mhz: &[f64],
) -> Option<f64> {
    if let Some(explicit) = parse_state_mhz(state) {
        return Some(explicit);
    }
    let upper = state.to_ascii_uppercase();
    if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
        return None;
    }
    let rest = upper.strip_prefix('P')?;
    let index = rest.parse::<usize>().ok()?;
    let slot = if dvfs_mhz.first().copied() == Some(0.0) {
        index
    } else {
        index.checked_sub(1)?
    };
    dvfs_mhz.get(slot).copied().filter(|&mhz| mhz > 0.0)
}

pub fn query_thermal_state() -> String {
    // SAFETY: Query `[NSProcessInfo processInfo].thermalState` through ObjC runtime C ABI.
    unsafe {
        let cls = objc_getClass(c"NSProcessInfo".as_ptr());
        if cls.is_null() {
            return "Unknown".to_owned();
        }
        let sel_process_info = sel_registerName(c"processInfo".as_ptr());
        let sel_thermal_state = sel_registerName(c"thermalState".as_ptr());
        let send_obj: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void =
            transmute(objc_msgSend as *const c_void);
        let send_isize: unsafe extern "C" fn(*const c_void, *const c_void) -> isize =
            transmute(objc_msgSend as *const c_void);
        let info = send_obj(cls, sel_process_info);
        if info.is_null() {
            return "Unknown".to_owned();
        }
        match send_isize(info, sel_thermal_state) {
            0 => "Nominal",
            1 => "Fair",
            2 => "Serious",
            3 => "Critical",
            _ => "Unknown",
        }
        .to_owned()
    }
}

unsafe fn load_sym<T: Copy>(
    handle: *mut c_void,
    name: &'static str,
) -> Result<T, Error> {
    let cname = CString::new(name)?;
    // SAFETY: Caller provides a valid `dlopen` handle and symbol name.
    let ptr = unsafe { dlsym(handle, cname.as_ptr()) };
    if ptr.is_null() {
        return Err(Error::MissingSymbol {
            library: "libIOReport.dylib",
            symbol: name,
        });
    }
    // SAFETY: Caller supplies the exact `extern "C"` function pointer type `T`.
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

pub fn scale_to_mj(
    raw: i64,
    unit: &str,
) -> f64 {
    let v = raw as f64;
    match unit.trim() {
        "nJ" => v * 1e-6,
        "uJ" => v * 1e-3,
        "mJ" | "" => v,
        "J" => v * 1e3,
        _ => v,
    }
}

pub fn parse_state_mhz(state: &str) -> Option<f64> {
    let upper = state.to_ascii_uppercase();
    if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
        return None;
    }
    let idx = upper.find("MHZ")?;
    let digits_end = upper[..idx].trim_end();
    let start = digits_end.rfind(|ch: char| !ch.is_ascii_digit() && ch != '.').map(|pos| pos + 1).unwrap_or(0);
    digits_end[start..].parse::<f64>().ok()
}

pub fn summarize_p_states(states: &[PStateSample]) -> (Option<f64>, Option<f64>) {
    if states.is_empty() {
        return (None, None);
    }
    let mut idle_pct = 0.0;
    let mut active_pct = 0.0;
    let mut weighted_mhz_sum = 0.0;
    let mut weighted_duty_sum = 0.0;
    for s in states {
        let upper = s.state.to_ascii_uppercase();
        if matches!(upper.as_str(), "OFF" | "IDLE" | "DOWN") {
            idle_pct += s.duty_pct;
        } else {
            active_pct += s.duty_pct;
            if let Some(mhz) = s.mhz {
                weighted_mhz_sum += mhz * s.duty_pct;
                weighted_duty_sum += s.duty_pct;
            }
        }
    }
    let computed_active = if active_pct > 0.0 {
        active_pct
    } else {
        (100.0 - idle_pct).clamp(0.0, 100.0)
    };
    let mean_mhz = (weighted_duty_sum > 0.0).then_some(weighted_mhz_sum / weighted_duty_sum);
    (Some(computed_active), mean_mhz)
}

fn to_p_states(
    entries: &[StateEntry],
    dvfs_mhz: &[f64],
) -> Vec<PStateSample> {
    entries
        .iter()
        .filter_map(|entry| {
            let duty_pct = entry.duty_pct?;
            Some(PStateSample {
                state: entry.name.clone(),
                duty_pct,
                residency: entry.residency,
                mhz: resolve_state_mhz(&entry.name, dvfs_mhz),
            })
        })
        .collect()
}

fn highest_duty_state(entries: &[StateEntry]) -> Option<String> {
    entries
        .iter()
        .filter_map(|entry| entry.duty_pct.filter(|&duty| duty > 0.0).map(|duty| (duty, &entry.name)))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name.clone())
}

pub fn is_cltm_throttled(entries: &[StateEntry]) -> bool {
    entries
        .iter()
        .any(|entry| !matches!(entry.name.trim(), "OFF" | "NO_CLTM") && entry.duty_pct.is_some_and(|duty| duty > 1.0))
}

pub fn summarize_pmu_throttle(entries: &[StateEntry]) -> Option<String> {
    entries
        .iter()
        .filter(|entry| entry.name.trim() != "NONE")
        .filter_map(|entry| entry.duty_pct.filter(|&duty| duty > 1.0).map(|duty| (duty, &entry.name)))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name.clone())
}

pub fn summarize_ppm_budget(entries: &[StateEntry]) -> Option<f64> {
    let mut weighted_sum = 0.0;
    let mut total_duty = 0.0;
    for entry in entries {
        let Some(duty) = entry.duty_pct else {
            continue;
        };
        let Some(midpoint) = parse_ppm_bucket_midpoint(&entry.name) else {
            continue;
        };
        weighted_sum += midpoint * duty;
        total_duty += duty;
    }
    (total_duty > 0.0).then_some(weighted_sum / total_duty)
}

fn parse_ppm_bucket_midpoint(name: &str) -> Option<f64> {
    let trimmed = name.trim().strip_suffix('%')?;
    if let Some((lo, hi)) = trimmed.split_once('-') {
        let lo_val = lo.trim().parse::<f64>().ok()?;
        let hi_val = hi.trim().parse::<f64>().ok()?;
        return Some((lo_val + hi_val) / 2.0);
    }
    trimmed.trim().parse::<f64>().ok()
}

pub fn summarize_bw_buckets(entries: &[StateEntry]) -> (Option<f64>, Option<f64>) {
    let mut total_residency = 0u64;
    let mut weighted_sum = 0.0;
    let mut peak_gbs = 0.0f64;

    for (idx, entry) in entries.iter().enumerate() {
        let Some(upper) = parse_suffix_f64(&entry.name, "GB/s") else {
            continue;
        };
        total_residency += entry.residency;
        // Bucket 0 (`32GB/s`) absorbs idle `[0..32]` time; attribute active bandwidth to bins `i >= 1`.
        if idx >= 1 {
            weighted_sum += (upper - 16.0) * (entry.residency as f64);
            if entry.residency > 0 {
                peak_gbs = peak_gbs.max(upper);
            }
        }
    }

    if total_residency == 0 {
        return (None, None);
    }
    (Some(weighted_sum / total_residency as f64), Some(peak_gbs))
}

pub fn summarize_mem_latency(entries: &[StateEntry]) -> Option<f64> {
    let mut total_residency = 0u64;
    let mut weighted_sum = 0.0;
    for entry in entries {
        let Some(upper) = parse_suffix_f64(&entry.name, "Cyc") else {
            continue;
        };
        total_residency += entry.residency;
        weighted_sum += (upper - 32.0) * (entry.residency as f64);
    }
    (total_residency > 0).then_some(weighted_sum / total_residency as f64)
}

fn parse_suffix_f64(
    text: &str,
    suffix: &str,
) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.len() <= suffix.len() {
        return None;
    }
    let split = trimmed.len() - suffix.len();
    if !trimmed[split..].eq_ignore_ascii_case(suffix) {
        return None;
    }
    trimmed[..split].trim().parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use crate::telemetry::ioreport::{
        IoAcceleratorStats, PStateSample, StateEntry, TelemetryDelta, decode_voltage_states_mhz, is_cltm_throttled,
        is_gpu_idle, is_ready, parse_state_mhz, resolve_state_mhz, scale_to_mj, summarize_bw_buckets,
        summarize_mem_latency, summarize_p_states, summarize_pmu_throttle, summarize_ppm_budget,
    };

    #[test]
    fn decodes_pmgr_voltage_states_for_gpuph_and_afrstate() {
        let mut gp_bytes = Vec::new();
        gp_bytes.extend_from_slice(&0u32.to_le_bytes());
        gp_bytes.extend_from_slice(&125u32.to_le_bytes());
        gp_bytes.extend_from_slice(&338_000_000u32.to_le_bytes());
        gp_bytes.extend_from_slice(&775u32.to_le_bytes());
        gp_bytes.extend_from_slice(&1_620_000_000u32.to_le_bytes());
        gp_bytes.extend_from_slice(&1055u32.to_le_bytes());
        let gp_table = decode_voltage_states_mhz(&gp_bytes);
        assert_eq!(gp_table.len(), 3);
        assert_eq!(resolve_state_mhz("OFF", &gp_table), None);
        assert_eq!(resolve_state_mhz("P0", &gp_table), None);
        assert!((resolve_state_mhz("P1", &gp_table).unwrap_or_default() - 338.0).abs() < 1e-6);
        assert!((resolve_state_mhz("P2", &gp_table).unwrap_or_default() - 1620.0).abs() < 1e-6);

        let mut afr_bytes = Vec::new();
        afr_bytes.extend_from_slice(&338_000_000u32.to_le_bytes());
        afr_bytes.extend_from_slice(&600u32.to_le_bytes());
        afr_bytes.extend_from_slice(&486_000_000u32.to_le_bytes());
        afr_bytes.extend_from_slice(&635u32.to_le_bytes());
        afr_bytes.extend_from_slice(&1_620_000_000u32.to_le_bytes());
        afr_bytes.extend_from_slice(&1045u32.to_le_bytes());
        let afr_table = decode_voltage_states_mhz(&afr_bytes);
        assert_eq!(resolve_state_mhz("OFF", &afr_table), None);
        assert!((resolve_state_mhz("P1", &afr_table).unwrap_or_default() - 338.0).abs() < 1e-6);
        assert!((resolve_state_mhz("P2", &afr_table).unwrap_or_default() - 486.0).abs() < 1e-6);
        assert!((resolve_state_mhz("P3", &afr_table).unwrap_or_default() - 1620.0).abs() < 1e-6);
    }

    #[test]
    fn converts_energy_units_to_millijoules() {
        assert!((scale_to_mj(2_500_000, "nJ") - 2.5).abs() < 1e-9);
        assert!((scale_to_mj(2_500, "uJ") - 2.5).abs() < 1e-9);
        assert!((scale_to_mj(25, "mJ") - 25.0).abs() < 1e-9);
        assert!((scale_to_mj(2, "J") - 2000.0).abs() < 1e-9);
    }

    #[test]
    fn computes_active_residency_and_weighted_mhz() {
        let states = [
            PStateSample {
                state: "OFF".to_owned(),
                duty_pct: 60.0,
                residency: 600,
                mhz: None,
            },
            PStateSample {
                state: "500MHz".to_owned(),
                duty_pct: 10.0,
                residency: 100,
                mhz: parse_state_mhz("500MHz"),
            },
            PStateSample {
                state: "1500MHz".to_owned(),
                duty_pct: 30.0,
                residency: 300,
                mhz: parse_state_mhz("1500MHz"),
            },
        ];
        let (active, freq) = summarize_p_states(&states);
        assert!((active.unwrap_or_default() - 40.0).abs() < 1e-6);
        assert!((freq.unwrap_or_default() - 1250.0).abs() < 1e-6);
    }

    #[test]
    fn computes_pmp0_bw_buckets_and_idle_bin_exclusion() {
        let active_entries = [
            StateEntry {
                name: "  32GB/s".to_owned(),
                residency: 500,
                duty_pct: Some(50.0),
            },
            StateEntry {
                name: "  64GB/s".to_owned(),
                residency: 300,
                duty_pct: Some(30.0),
            },
            StateEntry {
                name: " 576GB/s".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
        ];
        let (mean, peak) = summarize_bw_buckets(&active_entries);
        assert!((mean.unwrap() - 126.4).abs() < 1e-6);
        assert!((peak.unwrap() - 576.0).abs() < 1e-6);

        let idle_only = [
            StateEntry {
                name: "  32GB/s".to_owned(),
                residency: 1000,
                duty_pct: Some(100.0),
            },
            StateEntry {
                name: " 576GB/s".to_owned(),
                residency: 0,
                duty_pct: Some(0.0),
            },
        ];
        let (idle_mean, idle_peak) = summarize_bw_buckets(&idle_only);
        assert_eq!(idle_mean, Some(0.0));
        assert_eq!(idle_peak, Some(0.0));
    }

    #[test]
    fn computes_agx_mem_latency_midpoint_weighted_average() {
        let entries = [
            StateEntry {
                name: "  64Cyc".to_owned(),
                residency: 0,
                duty_pct: Some(0.0),
            },
            StateEntry {
                name: " 128Cyc".to_owned(),
                residency: 100,
                duty_pct: Some(50.0),
            },
            StateEntry {
                name: " 192Cyc".to_owned(),
                residency: 100,
                duty_pct: Some(50.0),
            },
        ];
        let lat = summarize_mem_latency(&entries).unwrap();
        assert!((lat - 128.0).abs() < 1e-6);
    }

    #[test]
    fn detects_cltm_throttling_pmu_rc_and_ppm_budget() {
        let no_cltm = [
            StateEntry {
                name: "NO_CLTM".to_owned(),
                residency: 995,
                duty_pct: Some(99.5),
            },
            StateEntry {
                name: "P3".to_owned(),
                residency: 5,
                duty_pct: Some(0.5),
            },
        ];
        assert!(!is_cltm_throttled(&no_cltm));

        let throttled = [
            StateEntry {
                name: "NO_CLTM".to_owned(),
                residency: 900,
                duty_pct: Some(90.0),
            },
            StateEntry {
                name: "P4".to_owned(),
                residency: 100,
                duty_pct: Some(10.0),
            },
        ];
        assert!(is_cltm_throttled(&throttled));

        let pmu = [
            StateEntry {
                name: "NONE".to_owned(),
                residency: 800,
                duty_pct: Some(80.0),
            },
            StateEntry {
                name: "GPU0_TH".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
        ];
        assert_eq!(summarize_pmu_throttle(&pmu).as_deref(), Some("GPU0_TH"));

        let ppm = [
            StateEntry {
                name: "0-9%".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
            StateEntry {
                name: "90-99%".to_owned(),
                residency: 600,
                duty_pct: Some(60.0),
            },
            StateEntry {
                name: "100%".to_owned(),
                residency: 200,
                duty_pct: Some(20.0),
            },
        ];
        let budget = summarize_ppm_budget(&ppm).unwrap();
        assert!((budget - 77.6).abs() < 1e-6);
    }

    #[test]
    fn distinguishes_promotion_p1_idle_from_compute_load() {
        let p_states = vec![
            PStateSample {
                state: "P1".to_owned(),
                duty_pct: 56.4,
                residency: 3874,
                mhz: Some(338.0),
            },
            PStateSample {
                state: "P13".to_owned(),
                duty_pct: 0.0,
                residency: 0,
                mhz: Some(1620.0),
            },
        ];
        let promotion_idle = TelemetryDelta {
            duration_ms: 300.0,
            thermal_state: "Nominal".to_owned(),
            ioaccel: IoAcceleratorStats {
                device_utilization_pct: Some(45),
                in_use_system_memory_bytes: None,
                alloc_system_memory_bytes: None,
                renderer_utilization_pct: Some(44),
                tiler_utilization_pct: Some(37),
            },
            gpu_active_pct: Some(56.4),
            gpu_freq_mhz: Some(338.0),
            gpu_energy_mj: Some(195.0),
            gpu_power_w: Some(0.65),
            afr_freq_mhz: Some(1620.0),
            pwrctrl_state: Some("PERF".to_owned()),
            cltm_throttled: false,
            pmu_throttle_reason: None,
            ppm_budget_pct: Some(84.5),
            dram_read_gbs: None,
            dram_write_gbs: None,
            dram_total_gbs: None,
            dram_peak_bucket_gbs: None,
            fabric_total_gbs: None,
            agx_mem_latency_cycles: None,
            gpu_temp_c: Some(67.2),
            dram_temp_c: None,
            cpu_temp_c: None,
            ane_temp_c: None,
            fan_rpm: Vec::new(),
            system_power_w: None,
            soc_power_w: None,
            pcpu_power_w: None,
            mcpu_power_w: None,
            dc_in_power_w: None,
            p_states: p_states.clone(),
            energy_channels: Vec::new(),
        };
        assert!(is_gpu_idle(&promotion_idle));
        assert!(is_ready(&promotion_idle, Some(72.0)));
        assert!(!is_ready(&promotion_idle, Some(62.0)));

        let heavy_compositing_or_video = TelemetryDelta {
            gpu_active_pct: Some(75.0),
            gpu_freq_mhz: Some(338.0),
            gpu_power_w: Some(1.8),
            dram_total_gbs: Some(30.0),
            p_states: p_states.clone(),
            ..promotion_idle.clone()
        };
        assert!(!is_gpu_idle(&heavy_compositing_or_video));
        assert!(!is_ready(&heavy_compositing_or_video, Some(72.0)));

        let compute_load = TelemetryDelta {
            ioaccel: IoAcceleratorStats {
                device_utilization_pct: Some(45),
                ..promotion_idle.ioaccel.clone()
            },
            gpu_active_pct: Some(45.0),
            gpu_freq_mhz: Some(1470.0),
            gpu_power_w: Some(25.0),
            p_states,
            ..promotion_idle
        };
        assert!(!is_gpu_idle(&compute_load));
        assert!(!is_ready(&compute_load, Some(72.0)));
    }
}
