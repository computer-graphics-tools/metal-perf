//! Unprivileged telemetry of an Apple silicon Mac: GPU, CPU, Neural Engine, memory, power, temperatures and
//! per-process use.

mod clocks;
mod command_run;
mod cpu;
mod delta;
mod error;
mod ioreport;
mod memory;
mod neural_engine;
mod process;
mod residency;
mod sampler;
mod sleep_guard;
mod smc;
mod thermal_state;

pub use crate::apple::telemetry::{
    command_run::CommandRun,
    cpu::{CpuCluster, CpuCore},
    delta::{IoAcceleratorStats, TelemetryDelta},
    error::Error,
    ioreport::{Channel, ChannelValue, IoReport, Snapshot, StateEntry},
    memory::Memory,
    neural_engine::NeuralEngine,
    process::{ProcessUsage, gpu_ms},
    residency::PStateSample,
    sampler::{Sampler, Window},
    sleep_guard::SleepGuard,
    smc::SmcSnapshot,
    thermal_state::ThermalState,
};
