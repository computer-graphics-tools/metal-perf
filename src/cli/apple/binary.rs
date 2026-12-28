use std::path::PathBuf;

use clap::{Args, ValueEnum};

use crate::{
    apple::{
        dwarf::{AddressRange, InlinesReport, LayoutReport, LinesReport},
        extract::{ExtractRequest, extract},
    },
    cli::{
        apple::{Error, output::truncate},
        output::print_json,
    },
};

const NAME_WIDTH: usize = 150;
const SOURCE_WIDTH: usize = 100;

#[derive(Debug, Args)]
pub struct ExtractArgs {
    /// Substring of the kernel name; repeat for several kernels
    #[arg(long = "name", required = true)]
    names: Vec<String>,
    /// Substring that must also appear in the binary, such as a source path or build hash
    #[arg(long)]
    path: Option<String>,
    /// Require a DWARF line table and a matching kernel with code
    #[arg(long)]
    require_debug: bool,
    /// Metal cache directory [default: the largest one under $(getconf DARWIN_USER_CACHE_DIR)com.apple.metal]
    #[arg(long)]
    cache: Option<PathBuf>,
    /// Output directory
    #[arg(long)]
    out: PathBuf,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum LinesMode {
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
    /// Emit structured JSON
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
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl ExtractArgs {
    pub fn run(self) -> Result<(), Error> {
        let report = extract(&ExtractRequest {
            names: self.names,
            path: self.path,
            require_debug: self.require_debug,
            cache: self.cache,
            out: self.out,
        })?;
        if self.json {
            return Ok(print_json("extract", &report)?);
        }
        for binary in &report.binaries {
            println!("{} {} ({})", binary.path.display(), binary.bytes, truncate(&binary.name, NAME_WIDTH));
        }
        println!("cache {}: wrote {} binaries", report.cache.display(), report.written);
        Ok(())
    }
}

impl LinesArgs {
    pub fn run(self) -> Result<(), Error> {
        match self.mode {
            LinesMode::Lines => {
                let report = LinesReport::read(&self.binary, self.range, self.root.as_deref(), self.top)?;
                if self.json {
                    return Ok(print_json("lines", &report)?);
                }
                let files: Vec<String> =
                    report.files.iter().map(|file| format!("{}={}", file.file, file.bytes)).collect();
                println!("bytes by file: {}, total {}", files.join(", "), report.total_bytes);
                for line in &report.lines {
                    println!(
                        "{:6} {}:{:<5} {}",
                        line.bytes,
                        line.file,
                        line.line,
                        truncate(&line.source, SOURCE_WIDTH)
                    );
                }
            },
            LinesMode::Layout => {
                let report = LayoutReport::read(&self.binary, self.range)?;
                if self.json {
                    return Ok(print_json("lines", &report)?);
                }
                for run in &report.runs {
                    println!("0x{:05x} {:5} {}", run.address, run.size, run.location);
                }
            },
        }
        Ok(())
    }
}

impl InlinesArgs {
    pub fn run(&self) -> Result<(), Error> {
        let report = InlinesReport::read(&self.binary, self.top)?;
        if self.json {
            return Ok(print_json("inlines", &report)?);
        }
        for kernel in &report.kernels {
            println!("kernel {} bytes {}", truncate(&kernel.name, NAME_WIDTH), kernel.bytes);
        }
        println!("exclusive bytes {}", report.exclusive_bytes);
        for function in &report.functions {
            println!("  {:7} {:5.1}%  {}", function.bytes, function.percent, truncate(&function.name, NAME_WIDTH));
        }
        Ok(())
    }
}
