use std::str::FromStr;

use regex::Regex;

use crate::apple::profile::Error;

/// A set of shaders whose names match a regex, parsed from `label=regex`.
#[derive(Clone, Debug)]
pub struct ShaderGroup {
    pub label: String,
    pub pattern: Regex,
}

impl ShaderGroup {
    pub fn all() -> Result<Self, Error> {
        Ok(Self {
            label: "all".to_owned(),
            pattern: Regex::new(".*")?,
        })
    }
}

impl FromStr for ShaderGroup {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (label, pattern) = text.split_once('=').ok_or_else(|| Error::GroupSyntax(text.to_owned()))?;
        if label.is_empty() {
            return Err(Error::GroupSyntax(text.to_owned()));
        }
        Ok(Self {
            label: label.to_owned(),
            pattern: Regex::new(pattern)?,
        })
    }
}
