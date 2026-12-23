//! Code bytes per source line and inlined function, from the debug information of a GPU binary.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::Serialize;

use crate::gpu_binary::{GpuBinary, InlineBytes, LineSpan};

const LISTED_FILES: usize = 12;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("not an object file")]
    Object(#[from] object::Error),
    #[error("malformed DWARF")]
    Dwarf(#[from] gimli::Error),
    #[error("the binary has no DWARF line table; compile the shaders with -gline-tables-only")]
    NoLineTable,
    #[error("an address range must look like 0x558:0x27b6, got {0}")]
    RangeSyntax(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AddressRange {
    pub begin: u64,
    pub end: u64,
}

impl AddressRange {
    pub fn contains(
        &self,
        address: u64,
    ) -> bool {
        (self.begin..self.end).contains(&address)
    }
}

impl FromStr for AddressRange {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let syntax = || Error::RangeSyntax(text.to_owned());
        let parse = |part: &str| {
            u64::from_str_radix(part.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).map_err(|_| syntax())
        };
        let (begin, end) = text.split_once(':').ok_or_else(syntax)?;
        let range = Self {
            begin: parse(begin)?,
            end: parse(end)?,
        };
        if range.begin >= range.end {
            return Err(syntax());
        }
        Ok(range)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileBytes {
    pub file: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LineBytes {
    pub file: String,
    pub line: u64,
    pub bytes: u64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinesReport {
    pub mode: &'static str,
    pub total_bytes: u64,
    pub files: Vec<FileBytes>,
    pub lines: Vec<LineBytes>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayoutRun {
    pub address: u64,
    pub size: u64,
    pub location: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayoutReport {
    pub mode: &'static str,
    pub total_bytes: u64,
    pub runs: Vec<LayoutRun>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KernelBytes {
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlineFunctionBytes {
    pub name: String,
    pub bytes: u64,
    pub percent: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlinesReport {
    pub kernels: Vec<KernelBytes>,
    pub exclusive_bytes: u64,
    pub functions: Vec<InlineFunctionBytes>,
}

impl LinesReport {
    /// The `top` most expensive source lines. Relative source paths resolve against `root`.
    pub fn read(
        binary: &Path,
        range: Option<AddressRange>,
        root: Option<&Path>,
        top: usize,
    ) -> Result<Self, Error> {
        let spans = read_spans(binary, range)?;
        let mut lines: HashMap<(&str, u64), u64> = HashMap::new();
        let mut files: HashMap<&str, u64> = HashMap::new();
        for span in &spans {
            *lines.entry((span.file.as_str(), span.line)).or_default() += span.size;
            *files.entry(base_name(&span.file)).or_default() += span.size;
        }
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
        let mut lines: Vec<_> = lines.into_iter().collect();
        lines.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let mut sources = HashMap::new();
        Ok(Self {
            mode: "lines",
            total_bytes: spans.iter().map(|span| span.size).sum(),
            files: files
                .into_iter()
                .take(LISTED_FILES)
                .map(|(file, bytes)| FileBytes {
                    file: file.to_owned(),
                    bytes,
                })
                .collect(),
            lines: lines
                .into_iter()
                .take(top)
                .map(|((file, line), bytes)| LineBytes {
                    file: base_name(file).to_owned(),
                    line,
                    bytes,
                    source: source_line(&mut sources, file, line, root).trim().to_owned(),
                })
                .collect(),
        })
    }
}

impl LayoutReport {
    /// Address-ordered runs of `file:line`. A loop header reappears near its back edge.
    pub fn read(
        binary: &Path,
        range: Option<AddressRange>,
    ) -> Result<Self, Error> {
        let spans = read_spans(binary, range)?;
        let mut runs: Vec<LayoutRun> = Vec::new();
        for span in &spans {
            let location = format!("{}:{}", base_name(&span.file), span.line);
            match runs.last_mut() {
                Some(run) if run.location == location && run.address + run.size == span.address => {
                    run.size += span.size;
                },
                _ => runs.push(LayoutRun {
                    address: span.address,
                    size: span.size,
                    location,
                }),
            }
        }
        Ok(Self {
            mode: "layout",
            total_bytes: spans.iter().map(|span| span.size).sum(),
            runs,
        })
    }
}

impl InlinesReport {
    /// The `top` inlined functions by the bytes that are theirs alone.
    pub fn read(
        binary: &Path,
        top: usize,
    ) -> Result<Self, Error> {
        let InlineBytes {
            kernels,
            exclusive,
        } = GpuBinary::parse(&read_binary(binary)?)?.inline_bytes()?;
        let exclusive_bytes: u64 = exclusive.values().sum();
        let mut functions: Vec<_> = exclusive.into_iter().collect();
        functions.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        Ok(Self {
            kernels: kernels
                .into_iter()
                .map(|(name, bytes)| KernelBytes {
                    name,
                    bytes,
                })
                .collect(),
            exclusive_bytes,
            functions: functions
                .into_iter()
                .take(top)
                .map(|(name, bytes)| InlineFunctionBytes {
                    name,
                    bytes,
                    percent: 100.0 * bytes as f64 / exclusive_bytes.max(1) as f64,
                })
                .collect(),
        })
    }
}

fn read_binary(path: &Path) -> Result<Vec<u8>, Error> {
    fs::read(path).map_err(|source| Error::Read {
        path: path.to_owned(),
        source,
    })
}

fn read_spans(
    binary: &Path,
    range: Option<AddressRange>,
) -> Result<Vec<LineSpan>, Error> {
    let mut spans = GpuBinary::parse(&read_binary(binary)?)?.line_spans()?;
    if let Some(range) = range {
        spans.retain(|span| range.contains(span.address));
    }
    Ok(spans)
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn source_line(
    sources: &mut HashMap<PathBuf, Option<Vec<String>>>,
    file: &str,
    line: u64,
    root: Option<&Path>,
) -> String {
    let path = match root {
        Some(root) if !file.starts_with('/') => root.join(file),
        _ => PathBuf::from(file),
    };
    let lines = sources
        .entry(path)
        .or_insert_with_key(|path| fs::read_to_string(path).ok().map(|text| text.lines().map(str::to_owned).collect()));
    lines.as_ref().and_then(|lines| lines.get((line as usize).checked_sub(1)?)).cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crate::dwarf::AddressRange;

    #[test]
    fn parses_hex_ranges() {
        let range: AddressRange = "0x558:27b6".parse().expect("valid range");
        assert_eq!(
            range,
            AddressRange {
                begin: 0x558,
                end: 0x27b6,
            }
        );
        assert!(range.contains(0x558) && !range.contains(0x27b6));
        assert!("0x10:0x10".parse::<AddressRange>().is_err());
        assert!("10".parse::<AddressRange>().is_err());
    }
}
