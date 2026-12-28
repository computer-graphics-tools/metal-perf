//! GPU traces replayed with `gpudebug`: time per shader, hardware counters and a first hypothesis per kernel.

mod collect;
mod counter;
mod diagnosis;
mod directory;
mod error;
mod report;
mod session;
mod shader_group;

pub use crate::apple::profile::{
    collect::{ProfileRequest, ProfileSource},
    diagnosis::{CausalAction, CausalDiagnosis, OccupancyPressure},
    error::Error,
    report::{
        CounterValue, CountersReport, CountersRequest, EncoderCounters, EncoderShaders, GroupCounters, ShaderSummary,
        ShadersReport, dispatch_counters,
    },
    shader_group::ShaderGroup,
};
