use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs,
    mem::transmute,
    os::raw::c_int,
    path::PathBuf,
};

use serde::Serialize;

use crate::telemetry::{
    Error,
    cf::{
        CfArrayRef, CfDictionaryRef, CfTypeRef, cf_array_get, cf_array_len, cf_describe, cf_dict_entries, cf_dict_get,
        cf_number_i64, cf_read_plist_bytes, cf_string_to_string,
    },
    ioreport::query_metal_plugin_name,
};

const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;

type FnGrcCopyAllWithError = unsafe extern "C" fn(*mut CfTypeRef) -> *const c_void;
type FnGrcReleaseAll = unsafe extern "C" fn(*const c_void);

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

#[link(name = "objc")]
unsafe extern "C" {
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

#[derive(Debug, Clone, Serialize)]
pub struct RawCounterEntry {
    pub name: String,
    pub description: String,
    pub value_type: u64,
    pub kind: &'static str,
    pub unit: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RawCounterTrigger {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RawCounterSource {
    pub name: String,
    pub counters: Vec<RawCounterEntry>,
    pub triggers: Vec<RawCounterTrigger>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RawCounterGroup {
    pub name: String,
    pub sources: Vec<RawCounterSource>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogInventory {
    pub source_mode: &'static str,
    pub live_grc_error: Option<String>,
    pub groups: Vec<RawCounterGroup>,
}

struct GroupArrayGuard {
    array: *const c_void,
    release_fn: FnGrcReleaseAll,
}

impl Drop for GroupArrayGuard {
    fn drop(&mut self) {
        if !self.array.is_null() {
            // SAFETY: Matches `_GRCCopyAllCounterSourceGroupWithError` / `_GRCReleaseAllCounterSourceGroup`.
            unsafe { (self.release_fn)(self.array) };
        }
    }
}

pub fn load_catalog() -> Result<CatalogInventory, Error> {
    match enumerate_live_grc() {
        Ok(groups) if !groups.is_empty() => Ok(CatalogInventory {
            source_mode: "live-grc",
            live_grc_error: None,
            groups,
        }),
        Ok(_) => {
            Ok(load_offline_catalog(Some("GRCCopyAllCounterSourceGroupWithError returned 0 source groups".to_owned()))?)
        },
        Err(live_err) => Ok(load_offline_catalog(Some(live_err.to_string()))?),
    }
}

fn enumerate_live_grc() -> Result<Vec<RawCounterGroup>, Error> {
    let fw_path = c"/System/Library/PrivateFrameworks/GPURawCounter.framework/GPURawCounter";
    // SAFETY: Loading Apple PrivateFramework dynamically avoids missing public `.tbd` link stubs.
    let handle = unsafe { dlopen(fw_path.as_ptr(), RTLD_LAZY | RTLD_LOCAL) };
    if handle.is_null() {
        // SAFETY: `dlerror` describes last failed `dlopen`.
        let err_ptr = unsafe { dlerror() };
        let reason = if err_ptr.is_null() {
            "unknown dlopen failure".to_owned()
        } else {
            // SAFETY: `dlerror` returns a valid NUL-terminated string.
            unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy().into_owned()
        };
        return Err(Error::Dlopen {
            path: "/System/Library/PrivateFrameworks/GPURawCounter.framework/GPURawCounter".into(),
            reason,
        });
    }

    // SAFETY: Signatures match IDA Pro 9.4 decompilation of `GPURawCounter`.
    let (copy_groups, release_groups): (FnGrcCopyAllWithError, FnGrcReleaseAll) = unsafe {
        (
            load_grc_sym(handle, "GRCCopyAllCounterSourceGroupWithError")?,
            load_grc_sym(handle, "GRCReleaseAllCounterSourceGroup")?,
        )
    };

    let mut err_ref: CfTypeRef = std::ptr::null();
    // SAFETY: `_GRCCopyAllCounterSourceGroupWithError` takes `*mut NSError`/`*mut CFErrorRef`.
    let groups_ptr = unsafe { copy_groups(&raw mut err_ref) };
    if groups_ptr.is_null() {
        let msg = if err_ref.is_null() {
            "GRCCopyAllCounterSourceGroupWithError returned null".to_owned()
        } else {
            cf_describe(err_ref)
        };
        return Err(Error::RawCounter(msg));
    }
    let _guard = GroupArrayGuard {
        array: groups_ptr,
        release_fn: release_groups,
    };

    // SAFETY: ObjC selectors match `_GPURawCounterSourceGroup`, `_GPURawCounterSource`, `_GPURawCounter`.
    unsafe {
        let sel_count = sel_registerName(c"count".as_ptr());
        let sel_object_at = sel_registerName(c"objectAtIndex:".as_ptr());
        let sel_name = sel_registerName(c"name".as_ptr());
        let sel_desc = sel_registerName(c"description".as_ptr());
        let sel_source_list = sel_registerName(c"sourceList".as_ptr());
        let sel_available_counters = sel_registerName(c"availableCounters".as_ptr());
        let sel_available_triggers = sel_registerName(c"availableTriggers".as_ptr());
        let sel_value_type = sel_registerName(c"counterValueType".as_ptr());
        let sel_utf8 = sel_registerName(c"UTF8String".as_ptr());

        let send_count: unsafe extern "C" fn(*const c_void, *const c_void) -> usize =
            transmute(objc_msgSend as *const c_void);
        let send_at: unsafe extern "C" fn(*const c_void, *const c_void, usize) -> *const c_void =
            transmute(objc_msgSend as *const c_void);
        let send_obj: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_void =
            transmute(objc_msgSend as *const c_void);
        let send_u64: unsafe extern "C" fn(*const c_void, *const c_void) -> u64 =
            transmute(objc_msgSend as *const c_void);
        let send_cstr: unsafe extern "C" fn(*const c_void, *const c_void) -> *const c_char =
            transmute(objc_msgSend as *const c_void);

        let nsstring_to_rust = |ns_str: *const c_void| -> String {
            if ns_str.is_null() {
                return String::new();
            }
            let cstr = send_cstr(ns_str, sel_utf8);
            if cstr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(cstr).to_string_lossy().into_owned()
            }
        };

        let group_count = send_count(groups_ptr, sel_count);
        let mut groups = Vec::with_capacity(group_count);
        for g_idx in 0..group_count {
            let group_obj = send_at(groups_ptr, sel_object_at, g_idx);
            let group_name = nsstring_to_rust(send_obj(group_obj, sel_name));
            let source_arr = send_obj(group_obj, sel_source_list);
            let source_count = if source_arr.is_null() {
                0
            } else {
                send_count(source_arr, sel_count)
            };
            let mut sources = Vec::with_capacity(source_count);
            for s_idx in 0..source_count {
                let source_obj = send_at(source_arr, sel_object_at, s_idx);
                let source_name = nsstring_to_rust(send_obj(source_obj, sel_name));

                let counters_arr = send_obj(source_obj, sel_available_counters);
                let counter_count = if counters_arr.is_null() {
                    0
                } else {
                    send_count(counters_arr, sel_count)
                };
                let mut counters = Vec::with_capacity(counter_count);
                for c_idx in 0..counter_count {
                    let c_obj = send_at(counters_arr, sel_object_at, c_idx);
                    let cname = nsstring_to_rust(send_obj(c_obj, sel_name));
                    let cdesc = nsstring_to_rust(send_obj(c_obj, sel_desc));
                    let value_type = send_u64(c_obj, sel_value_type);
                    let kind = classify_counter_name(&cname);
                    counters.push(RawCounterEntry {
                        name: cname,
                        description: cdesc,
                        value_type,
                        kind,
                        unit: None,
                        tags: Vec::new(),
                    });
                }

                let triggers_arr = send_obj(source_obj, sel_available_triggers);
                let trigger_count = if triggers_arr.is_null() {
                    0
                } else {
                    send_count(triggers_arr, sel_count)
                };
                let mut triggers = Vec::with_capacity(trigger_count);
                for t_idx in 0..trigger_count {
                    let t_obj = send_at(triggers_arr, sel_object_at, t_idx);
                    let tname = nsstring_to_rust(send_obj(t_obj, sel_name));
                    let tdesc = nsstring_to_rust(send_obj(t_obj, sel_desc));
                    triggers.push(RawCounterTrigger {
                        name: tname,
                        description: tdesc,
                    });
                }

                sources.push(RawCounterSource {
                    name: source_name,
                    counters,
                    triggers,
                });
            }
            groups.push(RawCounterGroup {
                name: group_name,
                sources,
            });
        }
        Ok(groups)
    }
}

fn load_offline_catalog(live_err: Option<String>) -> Result<CatalogInventory, Error> {
    let mut groups = Vec::new();

    // 1. Read Xcode `GPUCounterGraph.plist` (468 documented derived counters on Apple Silicon GPUs).
    let graph_path = PathBuf::from(
        "/Applications/Xcode.app/Contents/PlugIns/GPUDebugger.ideplugin/Contents/Frameworks/GTShaderProfiler.framework/Versions/A/Resources/GPUCounterGraph.plist",
    );
    if graph_path.exists()
        && let Ok(bytes) = fs::read(&graph_path)
        && let Ok(plist) = cf_read_plist_bytes(&bytes)
        && let Some(counters_dict) = cf_dict_get(plist.as_ptr(), "counters")
    {
        let mut derived = Vec::new();
        for (name, val) in cf_dict_entries(counters_dict) {
            let desc =
                cf_dict_get(val as CfDictionaryRef, "description").and_then(cf_string_to_string).unwrap_or_default();
            let unit = cf_dict_get(val as CfDictionaryRef, "unit").and_then(cf_string_to_string);
            let mut tags = Vec::new();
            if let Some(tag_arr) = cf_dict_get(val as CfDictionaryRef, "tags") {
                for idx in 0..cf_array_len(tag_arr as CfArrayRef) {
                    if let Some(tag) = cf_array_get(tag_arr as CfArrayRef, idx).and_then(cf_string_to_string) {
                        tags.push(tag);
                    }
                }
            }
            if let Some(ctype) = cf_dict_get(val as CfDictionaryRef, "counterType").and_then(cf_string_to_string) {
                tags.push(format!("type:{ctype}"));
            }
            derived.push(RawCounterEntry {
                name,
                description: desc,
                value_type: 0,
                kind: "derived_graph",
                unit,
                tags,
            });
        }
        derived.sort_by(|a, b| a.name.cmp(&b.name));
        groups.push(RawCounterGroup {
            name: "Xcode GPUCounterGraph.plist (derived counters)".to_owned(),
            sources: vec![RawCounterSource {
                name: "GTShaderProfiler".to_owned(),
                counters: derived,
                triggers: Vec::new(),
            }],
        });
    }

    // 2. Read active AGX Metal driver's `AGXMetalPerfCountersExternal.plist` (4,081 obfuscated hardware counters).
    let plugin = query_metal_plugin_name().unwrap_or_else(|| "AGXMetalG17X".to_owned());
    let ext_path = PathBuf::from(format!(
        "/System/Library/Extensions/{plugin}.bundle/Contents/Resources/AGXMetalPerfCountersExternal.plist"
    ));
    if ext_path.exists()
        && let Ok(bytes) = fs::read(&ext_path)
        && let Ok(plist) = cf_read_plist_bytes(&bytes)
    {
        let mut hw = Vec::new();
        for (name, val) in cf_dict_entries(plist.as_ptr()) {
            if classify_counter_name(&name) != "obfuscated_hw" {
                continue;
            }
            let partition = cf_dict_get(val as CfDictionaryRef, "Partition")
                .and_then(cf_number_i64)
                .map(|p| format!("partition:{p}"))
                .unwrap_or_default();
            let flag = cf_dict_get(val as CfDictionaryRef, "Flag")
                .and_then(cf_number_i64)
                .map(|f| format!(" flag:{f}"))
                .unwrap_or_default();
            hw.push(RawCounterEntry {
                name,
                description: format!("{partition}{flag}").trim().to_owned(),
                value_type: 0,
                kind: "obfuscated_hw",
                unit: None,
                tags: if partition.is_empty() {
                    Vec::new()
                } else {
                    vec![partition]
                },
            });
        }
        hw.sort_by(|a, b| a.name.cmp(&b.name));
        groups.push(RawCounterGroup {
            name: format!("{plugin}.bundle AGXMetalPerfCountersExternal.plist"),
            sources: vec![RawCounterSource {
                name: "AGXMetalDriverExternal".to_owned(),
                counters: hw,
                triggers: Vec::new(),
            }],
        });
    }

    Ok(CatalogInventory {
        source_mode: "offline-plist-fallback",
        live_grc_error: live_err,
        groups,
    })
}

pub fn classify_counter_name(name: &str) -> &'static str {
    if name.starts_with("GRC_SHADER_PROFILER_DATA_") {
        "shader_profiler"
    } else if name.len() == 65 && name.starts_with('_') && name[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
        "obfuscated_hw"
    } else {
        "meta"
    }
}

unsafe fn load_grc_sym<T: Copy>(
    handle: *mut c_void,
    name: &'static str,
) -> Result<T, Error> {
    let cname = CString::new(name)?;
    // SAFETY: Caller supplies a loaded `GPURawCounter` handle.
    let ptr = unsafe { dlsym(handle, cname.as_ptr()) };
    if ptr.is_null() {
        return Err(Error::MissingSymbol {
            library: "GPURawCounter.framework",
            symbol: name,
        });
    }
    // SAFETY: Caller provides exact function pointer signature `T`.
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

#[cfg(test)]
mod tests {
    use crate::telemetry::grc::classify_counter_name;

    #[test]
    fn classifies_raw_counter_kinds() {
        assert_eq!(classify_counter_name("GRC_SHADER_PROFILER_DATA_00"), "shader_profiler");
        assert_eq!(
            classify_counter_name("_423ccc54aeb6a01f9abb7b533d6542a7d502c505be6e14c69056cc6886c4d1b5"),
            "obfuscated_hw"
        );
        assert_eq!(classify_counter_name("GPU_TIMESTAMP"), "meta");
    }
}
