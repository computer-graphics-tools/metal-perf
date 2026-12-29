use std::str::FromStr;

use crate::{counters::InvalidPush, shader::ConstantValue};

const BUFFER: &str = "buffer";

/// A push constant of a kernel.
#[derive(Debug, Clone, PartialEq)]
pub enum PushValue {
    /// The address of a new buffer.
    Buffer,
    Value(ConstantValue),
}

impl FromStr for PushValue {
    type Err = InvalidPush;

    /// Parses `buffer` or `<type>:<value>`.
    fn from_str(spec: &str) -> Result<Self, Self::Err> {
        if spec == BUFFER {
            return Ok(Self::Buffer);
        }
        spec.parse().map(Self::Value).map_err(|_| InvalidPush(spec.to_owned()))
    }
}
