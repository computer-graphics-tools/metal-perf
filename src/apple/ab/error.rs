use std::{io, path::PathBuf};

use crate::apple::{error::ChildError, telemetry};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a variant must look like name=command with a name of letters, digits, '.', '_' or '-': {0}")]
    VariantSyntax(String),
    #[error("variant names must be unique: {0}")]
    DuplicateVariant(String),
    #[error("at least one --variant is required")]
    MissingVariants,
    #[error("{rounds} rounds leave nothing after discarding {discard} warm-up rounds")]
    TooFewRounds {
        rounds: usize,
        discard: usize,
    },
    #[error("invalid metric regex")]
    MetricSyntax(#[from] regex::Error),
    #[error("the metric regex needs exactly one capture group, it has {0}")]
    MetricGroups(usize),
    #[error("invalid A/B option: {0}")]
    InvalidOption(&'static str),
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{0} is not empty; earlier logs would join this run")]
    OutputNotEmpty(PathBuf),
    #[error("variant {variant} did not finish round {round}")]
    Child {
        variant: String,
        round: usize,
        #[source]
        source: ChildError,
    },
    #[error("variant {variant} failed in round {round} with {status}; see {log}")]
    RunFailed {
        variant: String,
        round: usize,
        status: String,
        log: PathBuf,
    },
    #[error("the metric matched no numbers in {0}")]
    NoSamples(PathBuf),
    #[error("{0} holds no <variant>_<round>.log files after the warm-up rounds")]
    NoRuns(PathBuf),
    #[error("the baseline {0} has no runs")]
    UnknownBaseline(String),
    #[error("variant {variant} has no matching paired rounds against baseline {baseline}")]
    NoPairedRounds {
        variant: String,
        baseline: String,
    },
    #[error("metric values must be finite and positive for ratios/throughput (got {value} for {variant})")]
    NonPositiveMetric {
        variant: String,
        value: f64,
    },
    #[error(transparent)]
    Telemetry(#[from] telemetry::Error),
    #[error("could not read or write JSON")]
    Json(#[from] serde_json::Error),
}
