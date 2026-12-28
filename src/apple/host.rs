use std::{ffi::CString, path::PathBuf, process::Command};

use serde::Serialize;

use crate::apple::{
    cf::{cf_dict_get, cf_number_i64, cf_string_to_string},
    iokit::Service,
    sysctl,
};

/// The machine a measurement came from. A field is `None` when the system does not report it.
#[derive(Debug, Clone, Serialize)]
pub struct Host {
    pub chip: Option<String>,
    pub model: Option<String>,
    pub cpu_levels: Vec<CpuLevel>,
    pub gpu_cores: Option<u32>,
    /// `17` for the M5 family and A18 Pro, whose compiler targets are `applegpu_g17*`.
    pub gpu_generation: Option<u32>,
    pub gpu_driver: Option<String>,
    pub memory_bytes: Option<u64>,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CpuLevel {
    pub name: Option<String>,
    pub cores: Option<u64>,
    pub l2_bytes: Option<u64>,
}

impl Host {
    pub fn detect() -> Self {
        let accelerator = Service::matching(c"IOAccelerator")
            .unwrap_or_default()
            .into_iter()
            .find(|service| service.property("gpu-core-count").is_some());
        let property = |key| accelerator.as_ref()?.property(key);
        let number = |value| cf_number_i64(value).and_then(|value| u32::try_from(value).ok());
        Self {
            chip: sysctl::text(c"machdep.cpu.brand_string"),
            model: sysctl::text(c"hw.model"),
            cpu_levels: (0..sysctl::integer(c"hw.nperflevels").unwrap_or(0)).map(CpuLevel::detect).collect(),
            gpu_cores: property("gpu-core-count").and_then(|cores| number(cores.as_ptr())),
            gpu_generation: property("GPUConfigurationVariable")
                .and_then(|variables| number(cf_dict_get(variables.as_ptr(), "gpu_gen")?)),
            gpu_driver: property("IOClass").and_then(|class| cf_string_to_string(class.as_ptr())),
            memory_bytes: sysctl::integer(c"hw.memsize"),
            os_version: sysctl::text(c"kern.osproductversion"),
            os_build: sysctl::text(c"kern.osversion"),
        }
    }
}

impl CpuLevel {
    fn detect(level: u64) -> Self {
        let key = |field: &str| CString::new(format!("hw.perflevel{level}.{field}")).ok();
        Self {
            name: key("name").and_then(|key| sysctl::text(&key)),
            cores: key("physicalcpu").and_then(|key| sysctl::integer(&key)),
            l2_bytes: key("l2cachesize").and_then(|key| sysctl::integer(&key)),
        }
    }
}

/// Path of an Xcode tool such as `gpudebug`, if the selected Xcode has it.
pub fn xcode_tool(name: &str) -> Option<PathBuf> {
    let output = Command::new("xcrun").args(["--find", name]).output().ok()?;
    let path = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| PathBuf::from(path.trim()))
}
