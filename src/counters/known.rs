use serde::Serialize;

use crate::{
    counters::Error,
    vulkan::{Driver, PhysicalGpu},
};

const NVIDIA: u32 = 0x10DE;
const RTX_4090: u32 = 0x2684;
const QUALCOMM: u32 = 0x5143;
const IMAGINATION: u32 = 0x1010;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// CUPTI reads it at a fixed interval, whichever program uses the GPU, or around a single kernel.
    Sampled,
    /// Counted around single kernels only.
    Profiler,
    /// NVIDIA's tools add instructions to a CUDA kernel to count it.
    Patched,
    /// The GPU's own counter, from the kernel driver.
    Raw,
    /// Calculated by the GPU's driver, through Perfetto.
    Driver,
}

#[derive(Debug, Clone, Serialize)]
pub struct KnownCounter {
    pub source: Source,
    /// Part of the GPU that counts.
    pub group: &'static str,
    #[serde(skip)]
    pub group_id: u32,
    #[serde(skip)]
    pub id: u32,
    pub name: &'static str,
    /// Empty where the vendor names none.
    pub unit: &'static str,
}

impl KnownCounter {
    fn parse(line: &'static str) -> Self {
        let mut columns = line.split('\t');
        let mut next = || columns.next().expect("the built-in lists have six columns");
        Self {
            source: match next() {
                "sampled" => Source::Sampled,
                "profiler" => Source::Profiler,
                "patched" => Source::Patched,
                "raw" => Source::Raw,
                "driver" => Source::Driver,
                source => panic!("the built-in lists have no source `{source}`"),
            },
            group: next(),
            group_id: next().parse().expect("group ids are numbers"),
            id: next().parse().expect("counter ids are numbers"),
            name: next(),
            unit: next(),
        }
    }
}

/// The built-in list for `gpu`.
fn list(gpu: &PhysicalGpu) -> Result<&'static str, Error> {
    let name = gpu.name.as_str();
    match gpu.properties.vendor_id {
        NVIDIA if gpu.properties.device_id == RTX_4090 => Ok(include_str!("ad102.tsv")),
        QUALCOMM if name.contains("(TM) 8") => Ok(include_str!("adreno_a8xx.tsv")),
        IMAGINATION if name.contains("DXT") => Ok(include_str!("powervr_dxt.tsv")),
        _ => Err(Error::UnknownGpu(name.to_owned())),
    }
}

/// The name of this machine's GPU and its known counters.
pub fn known() -> Result<(String, Vec<KnownCounter>), Error> {
    let gpu = Driver::load(&[])?.fastest_gpu()?;
    let counters = list(&gpu)?.lines().map(KnownCounter::parse).collect();
    Ok((gpu.name, counters))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use crate::counters::KnownCounter;

    #[test]
    fn built_in_lists_are_complete_and_unambiguous() {
        for list in [include_str!("ad102.tsv"), include_str!("adreno_a8xx.tsv"), include_str!("powervr_dxt.tsv")] {
            let names: HashSet<_> = list.lines().map(|line| KnownCounter::parse(line).name).collect();
            assert_eq!(names.len(), list.lines().count());
        }
    }
}
