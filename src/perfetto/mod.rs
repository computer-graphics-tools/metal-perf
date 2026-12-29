//! Traces from Android's own recorder, which any program with shell rights may start.

mod error;
mod protobuf;
mod trace;

pub use crate::perfetto::{
    error::Error,
    protobuf::{Value, fields},
    trace::{packets, record},
};
