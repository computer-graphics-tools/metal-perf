//! Interleaved A/B runs of two or more commands, with thermal gating and a verdict that knows its own noise.

mod error;
mod metric;
mod report;
mod runner;
mod variant;

pub use crate::apple::ab::{
    error::Error,
    metric::Metric,
    report::{ComparisonSummary, Mode, ReportOptions, ReportSummary, VariantSummary, VariantTelemetrySummary, report},
    runner::{Cooldown, ReadyGate, RunTelemetry, Runner, Soak},
    variant::Variant,
};
