//! NVIDIA's counters: samples over time for any program, and exact counts for one Vulkan kernel.
//!
//! Both come from the libraries of CUPTI. The declarations of its profiler for Vulkan are public in NVIDIA's `nvperf-core`.

#[macro_use]
mod parameters;
mod evaluator;
mod libraries;
mod profiler;
mod sampler;
mod workload;

pub use crate::counters::nvidia::{
    profiler::{CounterValue, KernelCounters, KernelRun, profile},
    sampler::run,
};
