use std::mem::size_of;

use serde::{Deserialize, Serialize};

use crate::apple::sysctl;

const HOST_VM_INFO64: i32 = 4;

unsafe extern "C" {
    static vm_kernel_page_size: usize;
    fn mach_host_self() -> u32;
    fn host_statistics64(
        host: u32,
        flavor: i32,
        info: *mut i32,
        count: *mut u32,
    ) -> i32;
}

/// `vm_statistics64` from `<mach/vm_statistics.h>`.
#[derive(Default)]
#[repr(C)]
struct VmStatistics {
    free: u32,
    active: u32,
    inactive: u32,
    wired: u32,
    zero_filled: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    copy_on_write_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable: u32,
    speculative: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor: u32,
    throttled: u32,
    external: u32,
    internal: u32,
    uncompressed_in_compressor: u64,
}

const _: () = assert!(size_of::<VmStatistics>() == 152);

/// System memory. The counts of pages moved cover the time since boot, or the window after [`Memory::since`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub free_bytes: u64,
    pub wired_bytes: u64,
    pub compressed_bytes: u64,
    pub file_cache_bytes: u64,
    /// 1 is normal, 2 is a warning and 4 is critical.
    pub pressure_level: Option<u64>,
    pub swapped_in_bytes: u64,
    pub swapped_out_bytes: u64,
    pub decompressed_bytes: u64,
}

impl Memory {
    pub fn read() -> Option<Self> {
        let mut pages = VmStatistics::default();
        let mut count = (size_of::<VmStatistics>() / size_of::<i32>()) as u32;
        // SAFETY: `pages` has room for `count` 32-bit words, and the kernel writes at most that many.
        let (status, page_size) = unsafe {
            let status =
                host_statistics64(mach_host_self(), HOST_VM_INFO64, (&raw mut pages).cast::<i32>(), &raw mut count);
            (status, vm_kernel_page_size as u64)
        };
        (status == 0).then(|| Self {
            free_bytes: u64::from(pages.free) * page_size,
            wired_bytes: u64::from(pages.wired) * page_size,
            compressed_bytes: u64::from(pages.compressor) * page_size,
            file_cache_bytes: u64::from(pages.external) * page_size,
            pressure_level: sysctl::integer(c"kern.memorystatus_vm_pressure_level"),
            swapped_in_bytes: pages.swapins * page_size,
            swapped_out_bytes: pages.swapouts * page_size,
            decompressed_bytes: pages.decompressions * page_size,
        })
    }

    pub fn since(
        mut self,
        before: &Self,
    ) -> Self {
        self.swapped_in_bytes = self.swapped_in_bytes.saturating_sub(before.swapped_in_bytes);
        self.swapped_out_bytes = self.swapped_out_bytes.saturating_sub(before.swapped_out_bytes);
        self.decompressed_bytes = self.decompressed_bytes.saturating_sub(before.decompressed_bytes);
        self
    }
}
