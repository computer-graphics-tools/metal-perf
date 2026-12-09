use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    str::FromStr,
};

use clap::{Args, ValueEnum};
use serde::Serialize;

use crate::{
    gpu_binary::{GpuBinary, InlineBytes},
    statistics::truncate,
};

const SOURCE_WIDTH: usize = 110;
const NAME_WIDTH: usize = 150;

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
    #[error("failed to serialize JSON output")]
    Json(#[from] serde_json::Error),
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

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum LinesMode {
    /// Code bytes per source line, most expensive first
    Lines,
    /// Address-ordered runs of file:line; a loop header reappears near the back edge
    Layout,
}

#[derive(Debug, Args)]
pub struct LinesArgs {
    /// GPU binary written by `metal-perf extract`
    binary: PathBuf,
    /// Report kind
    #[arg(long, value_enum, default_value_t = LinesMode::Lines)]
    mode: LinesMode,
    /// Source lines listed
    #[arg(long, default_value_t = 45)]
    top: usize,
    /// Directory that relative source paths resolve against, for printing source text
    #[arg(long)]
    root: Option<PathBuf>,
    /// Only count code in this hex address range, lo:hi
    #[arg(long)]
    range: Option<AddressRange>,
    /// Emit structured JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct InlinesArgs {
    /// GPU binary written by `metal-perf extract`
    binary: PathBuf,
    /// Functions listed
    #[arg(long, default_value_t = 40)]
    top: usize,
    /// Emit structured JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Serialize)]
struct FileBytes {
    file: String,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct LineBytes {
    file: String,
    line: u64,
    bytes: u64,
    source: String,
}

#[derive(Debug, Clone, Serialize)]
struct LinesReport {
    mode: &'static str,
    total_bytes: u64,
    files: Vec<FileBytes>,
    lines: Vec<LineBytes>,
}

#[derive(Debug, Clone, Serialize)]
struct LayoutRun {
    address: u64,
    size: u64,
    location: String,
}

#[derive(Debug, Clone, Serialize)]
struct LayoutReport {
    mode: &'static str,
    total_bytes: u64,
    runs: Vec<LayoutRun>,
}

#[derive(Debug, Clone, Serialize)]
struct KernelBytes {
    name: String,
    bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
struct InlineFunctionBytes {
    name: String,
    bytes: u64,
    percent: f64,
}

#[derive(Debug, Clone, Serialize)]
struct InlinesReport {
    kernels: Vec<KernelBytes>,
    exclusive_bytes: u64,
    functions: Vec<InlineFunctionBytes>,
}

impl LinesArgs {
    pub fn run(&self) -> Result<(), Error> {
        let data = fs::read(&self.binary).map_err(|source| Error::Read {
            path: self.binary.clone(),
            source,
        })?;
        let mut spans = GpuBinary::parse(&data)?.line_spans()?;
        if let Some(range) = self.range {
            spans.retain(|span| range.contains(span.address));
        }
        let total_bytes: u64 = spans.iter().map(|span| span.size).sum();
        match self.mode {
            LinesMode::Lines => {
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
                if self.json {
                    let report = LinesReport {
                        mode: "lines",
                        total_bytes,
                        files: files
                            .iter()
                            .take(12)
                            .map(|(file, bytes)| FileBytes {
                                file: (*file).to_owned(),
                                bytes: *bytes,
                            })
                            .collect(),
                        lines: lines
                            .iter()
                            .take(self.top)
                            .map(|((file, line), bytes)| {
                                let text = source_line(&mut sources, file, *line, self.root.as_deref());
                                LineBytes {
                                    file: base_name(file).to_owned(),
                                    line: *line,
                                    bytes: *bytes,
                                    source: text.trim().to_owned(),
                                }
                            })
                            .collect(),
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    let summary: Vec<String> =
                        files.iter().take(12).map(|(file, size)| format!("{file}={size}")).collect();
                    println!("bytes by file: {}, total {total_bytes}", summary.join(", "));
                    for ((file, line), size) in lines.iter().take(self.top) {
                        let text = source_line(&mut sources, file, *line, self.root.as_deref());
                        println!("{size:6} {}:{line:<5} {}", base_name(file), truncate(text.trim(), SOURCE_WIDTH));
                    }
                }
            },
            LinesMode::Layout => {
                let mut runs: Vec<LayoutRun> = Vec::new();
                for span in &spans {
                    let key = format!("{}:{}", base_name(&span.file), span.line);
                    match runs.last_mut() {
                        Some(run) if run.location == key && run.address + run.size == span.address => {
                            run.size += span.size;
                        },
                        _ => runs.push(LayoutRun {
                            address: span.address,
                            size: span.size,
                            location: key,
                        }),
                    }
                }
                if self.json {
                    let report = LayoutReport {
                        mode: "layout",
                        total_bytes,
                        runs,
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    for run in runs {
                        println!("0x{:05x} {:5} {}", run.address, run.size, run.location);
                    }
                }
            },
        }
        Ok(())
    }
}

impl InlinesArgs {
    pub fn run(&self) -> Result<(), Error> {
        let data = fs::read(&self.binary).map_err(|source| Error::Read {
            path: self.binary.clone(),
            source,
        })?;
        let InlineBytes {
            kernels,
            exclusive,
        } = GpuBinary::parse(&data)?.inline_bytes()?;
        let total: u64 = exclusive.values().sum();
        let mut functions: Vec<_> = exclusive.into_iter().collect();
        functions.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        if self.json {
            let report = InlinesReport {
                kernels: kernels
                    .into_iter()
                    .map(|(name, bytes)| KernelBytes {
                        name,
                        bytes,
                    })
                    .collect(),
                exclusive_bytes: total,
                functions: functions
                    .into_iter()
                    .take(self.top)
                    .map(|(name, bytes)| InlineFunctionBytes {
                        name,
                        bytes,
                        percent: 100.0 * bytes as f64 / total.max(1) as f64,
                    })
                    .collect(),
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            for (name, bytes) in &kernels {
                println!("kernel {} bytes {bytes}", truncate(name, NAME_WIDTH));
            }
            println!("exclusive bytes {total}");
            for (name, bytes) in functions.iter().take(self.top) {
                println!(
                    "  {bytes:7} {:5.1}%  {}",
                    100.0 * *bytes as f64 / total.max(1) as f64,
                    truncate(name, NAME_WIDTH)
                );
            }
        }
        Ok(())
    }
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
