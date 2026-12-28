use std::ffi::c_void;

use serde::Serialize;

use crate::apple::{
    cf::{cf_array_get, cf_array_len, cf_dict_get, cf_number_i64, cf_string_to_string},
    iokit::Service,
    telemetry::Error,
};

const RUSAGE_INFO_V6: i32 = 6;

unsafe extern "C" {
    fn proc_pid_rusage(
        pid: i32,
        flavor: i32,
        buffer: *mut c_void,
    ) -> i32;
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
}

/// `rusage_info_v6` from `<sys/resource.h>`. Times are in Mach ticks.
#[derive(Default)]
#[repr(C)]
struct RusageInfo {
    uuid: [u64; 2],
    user_time: u64,
    system_time: u64,
    wakeups_pageins_wired_resident: [u64; 5],
    footprint: u64,
    start_and_exit: [u64; 2],
    children: [u64; 6],
    disk_read: u64,
    disk_written: u64,
    quality_of_service: [u64; 7],
    billed_serviced_logical: [u64; 3],
    peak_footprint: u64,
    instructions: u64,
    cycles: u64,
    billed_to_flags: [u64; 5],
    performance_user_time: u64,
    performance_system_time: u64,
    performance_instructions_cycles: [u64; 2],
    energy_nj: u64,
    performance_energy_nj: u64,
    secure_times: [u64; 2],
    neural_footprint: u64,
    peak_neural_footprint: u64,
    rest: [u64; 10],
}

const _: () = assert!(size_of::<RusageInfo>() == 464);

/// Resources of one process, without its children. Totals cover its lifetime, or the window after
/// [`ProcessUsage::since`]; the peaks always cover its lifetime.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessUsage {
    pub pid: u32,
    pub footprint_bytes: u64,
    pub peak_footprint_bytes: u64,
    /// Memory held for the Neural Engine.
    pub peak_neural_footprint_bytes: u64,
    pub cpu_ms: f64,
    /// Part of `cpu_ms` spent on performance cores.
    pub performance_cpu_ms: f64,
    pub instructions: u64,
    pub cycles: u64,
    pub cpu_energy_mj: f64,
    pub disk_read_bytes: u64,
    pub disk_written_bytes: u64,
    /// `None` when the process has no GPU connection, as after it exits.
    pub gpu_ms: Option<f64>,
}

impl ProcessUsage {
    /// Also works for a child that has exited but was not waited for.
    pub fn read(pid: u32) -> Result<Self, Error> {
        let mut usage = RusageInfo::default();
        let mut timebase = [0u32; 2];
        // SAFETY: `usage` has the size and layout of `rusage_info_v6`; `timebase` matches `mach_timebase_info_data_t`.
        let status = unsafe {
            mach_timebase_info(&raw mut timebase);
            proc_pid_rusage(pid as i32, RUSAGE_INFO_V6, (&raw mut usage).cast())
        };
        if status != 0 {
            return Err(Error::Process {
                pid,
                source: std::io::Error::last_os_error(),
            });
        }
        let ms = |ticks: u64| ticks as f64 * f64::from(timebase[0]) / f64::from(timebase[1]) / 1e6;
        Ok(Self {
            pid,
            footprint_bytes: usage.footprint,
            peak_footprint_bytes: usage.peak_footprint,
            peak_neural_footprint_bytes: usage.peak_neural_footprint,
            cpu_ms: ms(usage.user_time + usage.system_time),
            performance_cpu_ms: ms(usage.performance_user_time + usage.performance_system_time),
            instructions: usage.instructions,
            cycles: usage.cycles,
            cpu_energy_mj: usage.energy_nj as f64 / 1e6,
            disk_read_bytes: usage.disk_read,
            disk_written_bytes: usage.disk_written,
            gpu_ms: gpu_ms(pid),
        })
    }

    pub fn since(
        mut self,
        before: &Self,
    ) -> Self {
        self.cpu_ms -= before.cpu_ms;
        self.performance_cpu_ms -= before.performance_cpu_ms;
        self.instructions = self.instructions.saturating_sub(before.instructions);
        self.cycles = self.cycles.saturating_sub(before.cycles);
        self.cpu_energy_mj -= before.cpu_energy_mj;
        self.disk_read_bytes = self.disk_read_bytes.saturating_sub(before.disk_read_bytes);
        self.disk_written_bytes = self.disk_written_bytes.saturating_sub(before.disk_written_bytes);
        self.gpu_ms = self.gpu_ms.map(|total| (total - before.gpu_ms.unwrap_or(0.0)).max(0.0));
        self
    }
}

/// GPU time of a running process over its open GPU connections.
pub fn gpu_ms(pid: u32) -> Option<f64> {
    let owner = format!("pid {pid},");
    let mut total = None;
    for client in Service::matching(c"IOAccelerator").ok()?.iter().flat_map(Service::children) {
        let creator = client.property("IOUserClientCreator").and_then(|name| cf_string_to_string(name.as_ptr()));
        if !creator.is_some_and(|creator| creator.starts_with(&owner)) {
            continue;
        }
        let Some(queues) = client.property("AppUsage") else {
            continue;
        };
        let nanoseconds: i64 = (0..cf_array_len(queues.as_ptr()))
            .filter_map(|index| {
                cf_number_i64(cf_dict_get(cf_array_get(queues.as_ptr(), index)?, "accumulatedGPUTime")?)
            })
            .sum();
        *total.get_or_insert(0.0) += nanoseconds as f64 / 1e6;
    }
    total
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;

    use crate::apple::{sysctl, telemetry::ProcessUsage};

    #[test]
    fn measures_this_process() {
        let before = ProcessUsage::read(std::process::id()).unwrap();
        for value in 0..20_000_000u64 {
            black_box(value);
        }
        let used = ProcessUsage::read(std::process::id()).unwrap().since(&before);
        assert!(used.cpu_ms > 1.0 && used.cpu_ms < 60_000.0, "{used:?}");
        // Virtual Macs, such as GitHub runners, have no CPU counters.
        let is_virtual = sysctl::integer(c"kern.hv_vmm_present") == Some(1);
        assert_eq!(used.instructions > 20_000_000, !is_virtual, "{used:?}");
        assert!(used.peak_footprint_bytes >= 1 << 20, "{used:?}");
        assert!(ProcessUsage::read(u32::MAX >> 1).is_err());
    }
}
