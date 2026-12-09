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
};

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;
const FORMAT_SIMPLE: u8 = 1;
const FORMAT_STATE: u8 = 2;
const ERROR_SINT64: i64 = i64::MIN;
const ERROR_RESIDENCY: u64 = 0x8000_0000_0000_0000;

type FnCopyChannelsInGroup =
    unsafe extern "C" fn(CfStringRef, CfStringRef, u64, *mut CfTypeRef) -> CfMutableDictionaryRef;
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
    pub dram_energy_mj: Option<f64>,
    pub dram_power_w: Option<f64>,
    pub cpu_energy_mj: Option<f64>,
    pub cpu_power_w: Option<f64>,
    pub ane_energy_mj: Option<f64>,
    pub ane_power_w: Option<f64>,
    pub p_states: Vec<PStateSample>,
    pub energy_channels: Vec<EnergyChannel>,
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
            // SAFETY: `dlerror` returns static/thread-local C error string after failed `dlopen`.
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

        // SAFETY: Signatures match IDA Pro 9.4 decompilation of `/usr/lib/libIOReport.dylib`.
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
}

pub struct SampleSnapshot(CfOwned<u8>);

impl IoReportSampler {
    pub fn open() -> Result<Self, Error> {
        let api = IoReportApi::load()?;
        let mut combined: Option<CfOwned<u8>> = None;
        for group in ["Energy Model", "GPU Stats"] {
            let group_cf = cf_string(group)?;
            let mut err: CfTypeRef = std::ptr::null();
            // SAFETY: At least `group_cf` is non-null per verified IDA check `(a1 | a2) != 0`.
            let dict = unsafe { (api.copy_channels_in_group)(group_cf.as_ptr(), std::ptr::null(), 0, &raw mut err) };
            let _err_guard = CfOwned::<u8>::from_raw(err);
            let Some(dict_owned) = CfOwned::<u8>::from_raw(dict.cast_const()) else {
                continue;
            };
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
            detail: "neither Energy Model nor GPU Stats returned any channels".to_owned(),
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
        let gpu_dvfs_mhz = query_gpu_dvfs_mhz();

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

                match (group.as_deref(), format) {
                    (Some("Energy Model"), FORMAT_SIMPLE) => {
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
                    (Some("GPU Stats"), FORMAT_STATE) if name == "GPUPH" => {
                        // SAFETY: Channel verified to have State format.
                        let state_count = unsafe { (self.api.state_get_count)(channel_ptr) };
                        if state_count > 0 {
                            for state_idx in 0..(state_count as u32) {
                                // SAFETY: `state_idx < state_count`.
                                let state_name = unsafe {
                                    cf_string_to_string((self.api.state_get_name_for_index)(channel_ptr, state_idx))
                                }
                                .unwrap_or_else(|| format!("P{state_idx}"));
                                // SAFETY: `state_idx < state_count`.
                                let residency = unsafe { (self.api.state_get_residency)(channel_ptr, state_idx) };
                                if residency == ERROR_RESIDENCY {
                                    continue;
                                }
                                // SAFETY: Duty cycle returns fraction in `0.0..=1.0`, or NAN on error.
                                let duty = unsafe { (self.api.state_get_duty_cycle)(channel_ptr, state_idx) };
                                if duty.is_nan() {
                                    continue;
                                }
                                let duty_pct = (duty * 100.0).clamp(0.0, 100.0);
                                let mhz = resolve_state_mhz(&state_name, &gpu_dvfs_mhz);
                                p_states.push(PStateSample {
                                    state: state_name,
                                    duty_pct,
                                    residency,
                                    mhz,
                                });
                            }
                        }
                    },
                    _ => {},
                }
            }
        }

        let (gpu_active_pct, gpu_freq_mhz) = summarize_p_states(&p_states);
        // Unprivileged processes receive real `"GPU Energy"` (nJ) while per-cluster PMU/PMP `"Energy Model"`
        // channels (`MCPU*`, `DRAM0`, `ANE0`) read exact 0 unless privileged; only surface non-GPU rails when active.
        let gpu_energy_mj = sum_matching_energy(&energy_channels, |name| {
            name == "GPU Energy" || (name.starts_with("GPU") && !name.contains("SRAM"))
        });
        let non_gpu_active = energy_channels
            .iter()
            .any(|ch| ch.channel != "GPU Energy" && !ch.channel.starts_with("GPU") && ch.raw_value > 0);
        let dram_energy_mj = if non_gpu_active {
            sum_matching_energy(&energy_channels, |name| name.to_ascii_lowercase().starts_with("dram"))
        } else {
            None
        };
        let cpu_energy_mj = if non_gpu_active {
            sum_matching_energy(&energy_channels, |name| {
                let lower = name.to_ascii_lowercase();
                lower == "cpu energy" || lower.contains("ecpu") || lower.contains("pcpu")
            })
        } else {
            None
        };
        let ane_energy_mj = if non_gpu_active {
            sum_matching_energy(&energy_channels, |name| name.to_ascii_lowercase().contains("ane"))
        } else {
            None
        };

        Ok(TelemetryDelta {
            duration_ms,
            thermal_state: query_thermal_state(),
            ioaccel: query_ioaccel_stats()?,
            gpu_active_pct,
            gpu_freq_mhz,
            gpu_energy_mj,
            gpu_power_w: gpu_energy_mj.map(|mj| (mj * 1e-3) / elapsed_s),
            dram_energy_mj,
            dram_power_w: dram_energy_mj.map(|mj| (mj * 1e-3) / elapsed_s),
            cpu_energy_mj,
            cpu_power_w: cpu_energy_mj.map(|mj| (mj * 1e-3) / elapsed_s),
            ane_energy_mj,
            ane_power_w: ane_energy_mj.map(|mj| (mj * 1e-3) / elapsed_s),
            p_states,
            energy_channels,
        })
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

pub fn query_gpu_dvfs_mhz() -> Vec<f64> {
    // SAFETY: Locate `AppleARMIODevice` named `"pmgr"` and parse `voltage-states9` `(freq_hz: u32, mv: u32)` pairs.
    unsafe {
        let matching = IOServiceMatching(c"AppleARMIODevice".as_ptr());
        if matching.is_null() {
            return Vec::new();
        }
        let mut iterator = 0u32;
        if IOServiceGetMatchingServices(0, matching.cast_const(), &raw mut iterator) != 0 {
            return Vec::new();
        }
        let Ok(key) = cf_string("voltage-states9") else {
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
                let raw = IORegistryEntryCreateCFProperty(service, key.as_ptr(), std::ptr::null(), 0);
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
    if let Some(rest) = upper.strip_prefix('P')
        && let Ok(index) = rest.parse::<usize>()
        && let Some(&mhz) = dvfs_mhz.get(index)
        && mhz > 0.0
    {
        return Some(mhz);
    }
    None
}

pub fn query_metal_plugin_name() -> Option<String> {
    // SAFETY: Query `IOAccelerator` `MetalPluginName` string from IORegistry.
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return None;
        }
        let mut iterator = 0u32;
        if IOServiceGetMatchingServices(0, matching.cast_const(), &raw mut iterator) != 0 {
            return None;
        }
        let key = cf_string("MetalPluginName").ok()?;
        let mut out = None;
        loop {
            let service = IOIteratorNext(iterator);
            if service == 0 {
                break;
            }
            let raw = IORegistryEntryCreateCFProperty(service, key.as_ptr(), std::ptr::null(), 0);
            IOObjectRelease(service);
            if let Some(owned) = CfOwned::<u8>::from_raw(raw)
                && let Some(name) = cf_string_to_string(owned.as_ptr())
            {
                out = Some(name);
                break;
            }
        }
        IOObjectRelease(iterator);
        out
    }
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

fn sum_matching_energy<F: Fn(&str) -> bool>(
    channels: &[EnergyChannel],
    predicate: F,
) -> Option<f64> {
    let mut found = false;
    let mut total = 0.0;
    for ch in channels {
        if predicate(&ch.channel) {
            found = true;
            total += ch.energy_mj;
        }
    }
    found.then_some(total)
}

#[cfg(test)]
mod tests {
    use crate::telemetry::ioreport::{
        PStateSample, decode_voltage_states_mhz, parse_state_mhz, resolve_state_mhz, scale_to_mj, summarize_p_states,
    };

    #[test]
    fn decodes_pmgr_voltage_states9_and_resolves_p_states() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&125u32.to_le_bytes());
        bytes.extend_from_slice(&338_000_000u32.to_le_bytes());
        bytes.extend_from_slice(&775u32.to_le_bytes());
        bytes.extend_from_slice(&1_620_000_000u32.to_le_bytes());
        bytes.extend_from_slice(&1055u32.to_le_bytes());
        let table = decode_voltage_states_mhz(&bytes);
        assert_eq!(table.len(), 3);
        assert_eq!(resolve_state_mhz("OFF", &table), None);
        assert!((resolve_state_mhz("P1", &table).unwrap_or_default() - 338.0).abs() < 1e-6);
        assert!((resolve_state_mhz("P2", &table).unwrap_or_default() - 1620.0).abs() < 1e-6);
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
}
