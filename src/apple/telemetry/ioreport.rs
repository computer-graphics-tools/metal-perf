use std::{
    ffi::{CStr, CString, c_char, c_void},
    os::raw::c_int,
};

use serde::Serialize;

use crate::apple::{
    cf::{
        CfArrayRef, CfDictionaryRef, CfMutableDictionaryRef, CfOwned, CfStringRef, CfTypeRef, cf_array_get,
        cf_array_len, cf_describe, cf_dict_get, cf_string, cf_string_to_string,
    },
    telemetry::Error,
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

/// One counter's change between two snapshots.
#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub group: String,
    pub subgroup: String,
    pub name: String,
    pub unit: String,
    pub value: ChannelValue,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelValue {
    Integer(i64),
    States(Vec<StateEntry>),
}

#[derive(Debug, Clone, Serialize)]
pub struct StateEntry {
    pub name: String,
    pub residency: u64,
    pub duty_pct: Option<f64>,
}

impl Channel {
    pub fn states(&self) -> &[StateEntry] {
        match &self.value {
            ChannelValue::States(states) => states,
            ChannelValue::Integer(_) => &[],
        }
    }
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

/// A subscription to IOReport channel groups. It needs no privileges.
pub struct IoReport {
    api: IoReportApi,
    subscription: CfOwned,
    channels: CfOwned,
}

pub struct Snapshot(CfOwned);

impl IoReport {
    /// Subscribes to the groups that this chip has. Fails when it has none of them.
    pub fn open(groups: &[&str]) -> Result<Self, Error> {
        let api = IoReportApi::load()?;
        let mut combined: Option<CfOwned> = None;
        for &group in groups {
            let group_cf = cf_string(group).ok_or(Error::CoreFoundation("could not create a channel group name"))?;
            // SAFETY: 5-argument `IOReportCopyChannelsInGroup(group, subgroup, 0, 0, 0)` ABI.
            let dict = unsafe { (api.copy_channels_in_group)(group_cf.as_ptr(), std::ptr::null(), 0, 0, 0) };
            let Some(dict_owned) = CfOwned::from_raw(dict.cast_const()) else {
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
                    let merge_err_owned = CfOwned::from_raw(merge_err);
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
            detail: format!("none of {} returned any channels", groups.join(", ")),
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
        let sub_err_owned = CfOwned::from_raw(sub_err);
        let subscription = CfOwned::from_raw(sub_raw).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSubscription",
            detail: sub_err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null subscription".to_owned()),
        })?;
        let subscribed_channels = CfOwned::from_raw(sub_channels.cast_const()).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSubscription",
            detail: "returned null subscribed channels dictionary".to_owned(),
        })?;

        Ok(Self {
            api,
            subscription,
            channels: subscribed_channels,
        })
    }

    pub fn sample(&self) -> Result<Snapshot, Error> {
        let mut err: CfTypeRef = std::ptr::null();
        // SAFETY: Subscription and subscribed channels remain valid for `self`'s lifetime.
        let sample =
            unsafe { (self.api.create_samples)(self.subscription.as_ptr(), self.channels.as_mut_ptr(), &raw mut err) };
        let err_owned = CfOwned::from_raw(err);
        let owned = CfOwned::from_raw(sample).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSamples",
            detail: err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null samples".to_owned()),
        })?;
        Ok(Snapshot(owned))
    }

    /// Reads the channels that `wanted(group, subgroup, name)` selects. Histogram and unreadable channels are skipped.
    pub fn delta(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        wanted: impl Fn(&str, &str, &str) -> bool,
    ) -> Result<Vec<Channel>, Error> {
        let mut err: CfTypeRef = std::ptr::null();
        // SAFETY: Both snapshots were produced by `IOReportCreateSamples`.
        let delta_raw = unsafe { (self.api.create_samples_delta)(before.0.as_ptr(), after.0.as_ptr(), &raw mut err) };
        let err_owned = CfOwned::from_raw(err);
        let delta = CfOwned::from_raw(delta_raw).ok_or_else(|| Error::IoReport {
            call: "IOReportCreateSamplesDelta",
            detail: err_owned
                .as_ref()
                .map(|e| cf_describe(e.as_ptr()))
                .unwrap_or_else(|| "returned null delta".to_owned()),
        })?;
        let Some(array) = cf_dict_get(delta.as_ptr(), "IOReportChannels") else {
            return Ok(Vec::new());
        };
        let text = |get: FnChannelGetString, channel| {
            // SAFETY: `channel` is an IOReport channel dictionary from the delta.
            unsafe { cf_string_to_string(get(channel)) }.unwrap_or_default().trim().to_owned()
        };
        let mut channels = Vec::new();
        for channel in (0..cf_array_len(array as CfArrayRef)).filter_map(|index| cf_array_get(array, index)) {
            let group = text(self.api.channel_get_group, channel);
            let subgroup = text(self.api.channel_get_subgroup, channel);
            let name = text(self.api.channel_get_name, channel);
            if !wanted(&group, &subgroup, &name) {
                continue;
            }
            // SAFETY: `channel` is a valid channel dictionary.
            let value = match unsafe { (self.api.channel_get_format)(channel) } {
                FORMAT_SIMPLE => {
                    let mut unit = 0i64;
                    // SAFETY: The channel has the simple format.
                    let raw = unsafe { (self.api.simple_get_integer_value)(channel, &raw mut unit) };
                    if raw == ERROR_SINT64 {
                        continue;
                    }
                    ChannelValue::Integer(raw)
                },
                FORMAT_STATE => ChannelValue::States(self.read_channel_states(channel)),
                _ => continue,
            };
            channels.push(Channel {
                group,
                subgroup,
                name,
                unit: text(self.api.channel_get_unit_label, channel),
                value,
            });
        }
        Ok(channels)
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
