use std::{
    collections::{HashMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::atomic::{AtomicUsize, Ordering},
};

use clap::Args;
use object::read::archive::ArchiveFile;
use regex::Regex;
use serde::Serialize;

use crate::{
    air_module::{CallNode, IrModule, is_counted, print_call_nodes},
    statistics::truncate,
};

const NAME_WIDTH: usize = 160;

static STAGING_COUNTER: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, thiserror::Error)]
pub enum Error {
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
    #[error("could not run `xcrun metal-objdump`")]
    Spawn(#[source] io::Error),
    #[error(
        "`xcrun metal-objdump -d {path}` failed: {stderr} (install the Metal toolchain with `xcodebuild -downloadComponent MetalToolchain`)"
    )]
    Disassembly {
        path: PathBuf,
        stderr: String,
    },
    #[error("malformed archive")]
    Archive(#[from] object::Error),
    #[error("no archive member contains {0:?}")]
    NoMember(String),
    #[error("no defined function matches {0}")]
    NoFunction(String),
    #[error("failed to serialize JSON output")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Args)]
pub struct AirArgs {
    /// A .metallib, .air, AIR archive (.rtlib, .a), LLVM IR text (.ll), or a toolchain runtime library
    /// of packed bitcode modules (`metal/<version>/lib/applegpu-nt/*.metallib`)
    input: PathBuf,
    /// Regex over defined function names whose call trees to print [default: a module summary]
    #[arg(long)]
    function: Option<Regex>,
    /// Levels of defined callees to expand below each selected function
    #[arg(long, default_value_t = 1)]
    depth: usize,
    /// For archives: start from members whose name or bytes contain this text, such as a symbol name;
    /// callees are then pulled in through the archive symbol table
    #[arg(long)]
    member: Option<String>,
    /// Also write the disassembled IR to this file
    #[arg(long)]
    dump: Option<PathBuf>,
    /// Rows listed in summaries
    #[arg(long, default_value_t = 40)]
    top: usize,
    /// Emit structured JSON output
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Serialize)]
struct SummaryFunction {
    name: String,
    instructions: usize,
}

#[derive(Debug, Clone, Serialize)]
struct IntrinsicCount {
    name: String,
    count: usize,
}

#[derive(Debug, Clone, Serialize)]
struct AirSummaryReport {
    function_count: usize,
    largest_functions: Vec<SummaryFunction>,
    intrinsics: Vec<IntrinsicCount>,
}

#[derive(Debug, Clone, Serialize)]
struct FunctionTreeReport {
    name: String,
    instructions: usize,
    depth: usize,
    calls: Vec<CallNode>,
    intrinsics: Vec<IntrinsicCount>,
}

#[derive(Debug, Clone, Serialize)]
struct AirFunctionsReport {
    functions: Vec<FunctionTreeReport>,
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn create() -> Result<Self, Error> {
        let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("metal-perf-air-{}-{seq}", process::id()));
        fs::create_dir_all(&path).map_err(|source| Error::Write {
            path: path.clone(),
            source,
        })?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl AirArgs {
    pub fn run(&self) -> Result<(), Error> {
        let text = self.disassemble()?;
        if let Some(path) = &self.dump {
            fs::write(path, &text).map_err(|source| Error::Write {
                path: path.clone(),
                source,
            })?;
        }
        let module = IrModule::parse(&text);
        let Some(pattern) = &self.function else {
            return self.summarize(&module);
        };
        let selected: Vec<_> = module.functions().iter().filter(|function| pattern.is_match(&function.name)).collect();
        if selected.is_empty() {
            return Err(Error::NoFunction(pattern.to_string()));
        }
        let mut reports = Vec::with_capacity(selected.len());
        for function in selected {
            let mut totals = HashMap::new();
            let calls = module.collect_calls(&function.name, 1, self.depth, &mut Vec::new(), &mut totals);
            let intrinsics = sorted_counts(totals);
            if !self.json {
                println!("{} ({} instructions)", function.name, function.instructions);
                print_call_nodes(&calls, 0);
                println!(
                    "  air.* and llvm.agx* call sites within depth {}, weighted by call multiplicity:",
                    self.depth
                );
                print_counts(&intrinsics, self.top, 4);
                println!();
            }
            reports.push(FunctionTreeReport {
                name: function.name.clone(),
                instructions: function.instructions,
                depth: self.depth,
                calls,
                intrinsics: intrinsics.into_iter().take(self.top).collect(),
            });
        }
        if self.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&AirFunctionsReport {
                    functions: reports,
                })?
            );
        }
        Ok(())
    }

    fn summarize(
        &self,
        module: &IrModule,
    ) -> Result<(), Error> {
        let mut functions: Vec<_> = module.functions().iter().collect();
        functions
            .sort_by(|left, right| right.instructions.cmp(&left.instructions).then_with(|| left.name.cmp(&right.name)));
        let mut totals: HashMap<String, usize> = HashMap::new();
        for function in module.functions() {
            for (callee, count) in function.calls.iter().filter(|(callee, _)| is_counted(callee)) {
                *totals.entry(callee.clone()).or_default() += count;
            }
        }
        let intrinsics = sorted_counts(totals);
        if self.json {
            let report = AirSummaryReport {
                function_count: functions.len(),
                largest_functions: functions
                    .iter()
                    .take(self.top)
                    .map(|function| SummaryFunction {
                        name: function.name.clone(),
                        instructions: function.instructions,
                    })
                    .collect(),
                intrinsics: intrinsics.into_iter().take(self.top).collect(),
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{} defined functions, largest first:", functions.len());
            for function in functions.iter().take(self.top) {
                println!("  {:7} {}", function.instructions, truncate(&function.name, NAME_WIDTH));
            }
            println!("air.* and llvm.agx* call sites in the module:");
            print_counts(&intrinsics, self.top, 2);
        }
        Ok(())
    }

    fn disassemble(&self) -> Result<String, Error> {
        let read = |source| Error::Read {
            path: self.input.clone(),
            source,
        };
        if self.input.extension().is_some_and(|extension| extension == "ll") {
            return fs::read_to_string(&self.input).map_err(read);
        }
        let data = fs::read(&self.input).map_err(read)?;
        let archive = data.starts_with(b"!<arch>\n");
        let modules = if data.starts_with(b"MTLB") {
            Vec::new()
        } else {
            bitcode_modules(&data)
        };
        if !archive && modules.len() < 2 {
            return objdump(&self.input);
        }
        let staging = StagingDir::create()?;
        if archive {
            self.disassemble_members(&data, staging.path())
        } else {
            let mut text = String::new();
            let mut loaded = HashSet::new();
            modules.iter().enumerate().try_for_each(|(index, module)| {
                load_member(&mut text, &mut loaded, format!("packed module {index}").as_bytes(), module, staging.path())
            })?;
            Ok(text)
        }
    }

    fn disassemble_members(
        &self,
        data: &[u8],
        staging: &Path,
    ) -> Result<String, Error> {
        let needle = self.member.as_deref().map(str::as_bytes);
        let archive = ArchiveFile::parse(data)?;
        let mut loaded = HashSet::new();
        let mut text = String::new();
        for member in archive.members() {
            let member = member?;
            let bytes = member.data(data)?;
            if needle.is_none_or(|needle| contains_subslice(member.name(), needle) || contains_subslice(bytes, needle))
            {
                load_member(&mut text, &mut loaded, &[b"archive member ", member.name()].concat(), bytes, staging)?;
            }
        }
        if text.is_empty() {
            return Err(Error::NoMember(self.member.clone().unwrap_or_default()));
        }
        let Some(pattern) = &self.function else {
            return Ok(text);
        };
        let mut symbols = HashMap::new();
        for symbol in archive.symbols()?.into_iter().flatten() {
            let symbol = symbol?;
            symbols.insert(String::from_utf8_lossy(symbol.name()).into_owned(), symbol.offset());
        }
        loop {
            let module = IrModule::parse(&text);
            let roots: Vec<&str> = module
                .functions()
                .iter()
                .filter(|function| pattern.is_match(&function.name))
                .map(|function| function.name.as_str())
                .collect();
            let mut progressed = false;
            for callee in module.unresolved(&roots, self.depth) {
                let Some(&offset) = symbols.get(&callee) else {
                    continue;
                };
                let member = archive.member(offset)?;
                let name = [b"archive member ", member.name()].concat();
                if !loaded.contains(&name) {
                    load_member(&mut text, &mut loaded, &name, member.data(data)?, staging)?;
                    progressed = true;
                }
            }
            if !progressed {
                return Ok(text);
            }
        }
    }
}

fn contains_subslice(
    haystack: &[u8],
    needle: &[u8],
) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}

fn load_member(
    text: &mut String,
    loaded: &mut HashSet<Vec<u8>>,
    name: &[u8],
    bytes: &[u8],
    staging: &Path,
) -> Result<(), Error> {
    let display = String::from_utf8_lossy(name).into_owned();
    eprintln!("disassembling {display}");
    let path = staging.join(format!("{}.air", loaded.len()));
    fs::write(&path, bytes).map_err(|source| Error::Write {
        path: path.clone(),
        source,
    })?;
    text.push_str(&format!("; {display}\n"));
    text.push_str(&objdump(&path)?);
    loaded.insert(name.to_vec());
    Ok(())
}

/// The bitcode wrappers (magic `0x0B17C0DE`, then header size and module size) stored back to back
/// in toolchain runtime libraries, which `metal-objdump` does not read as one file.
fn bitcode_modules(data: &[u8]) -> Vec<&[u8]> {
    const MAGIC: [u8; 4] = [0xDE, 0xC0, 0x17, 0x0B];
    let mut modules = Vec::new();
    let mut start = 0;
    while let Some(found) = data[start..].windows(MAGIC.len()).position(|window| window == MAGIC) {
        let offset = start + found;
        let field = |at: usize| {
            data.get(offset + at..offset + at + 4)
                .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };
        let (Some(header), Some(size)) = (field(8), field(12)) else {
            break;
        };
        let end = offset + header as usize + size as usize;
        let Some(module) = data.get(offset..end) else {
            break;
        };
        modules.push(module);
        start = end;
    }
    modules
}

fn objdump(path: &Path) -> Result<String, Error> {
    let output = Command::new("xcrun").args(["metal-objdump", "-d"]).arg(path).output().map_err(Error::Spawn)?;
    if !output.status.success() {
        return Err(Error::Disassembly {
            path: path.to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn sorted_counts(totals: HashMap<String, usize>) -> Vec<IntrinsicCount> {
    let mut counts: Vec<_> = totals
        .into_iter()
        .map(|(name, count)| IntrinsicCount {
            name,
            count,
        })
        .collect();
    counts.sort_by(|left, right| right.count.cmp(&left.count).then_with(|| left.name.cmp(&right.name)));
    counts
}

fn print_counts(
    totals: &[IntrinsicCount],
    top: usize,
    indent: usize,
) {
    for entry in totals.iter().take(top) {
        println!("{:indent$}{:7} {}", "", entry.count, entry.name);
    }
}

#[cfg(test)]
mod tests {
    use crate::air::bitcode_modules;

    fn wrapper(payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xDE, 0xC0, 0x17, 0x0B, 0, 0, 0, 0, 20, 0, 0, 0];
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(payload);
        bytes
    }

    #[test]
    fn splits_packed_wrappers() {
        let data = [b"table".to_vec(), wrapper(b"BC\xc0\xde one"), b"pad".to_vec(), wrapper(b"two")].concat();
        let modules = bitcode_modules(&data);
        assert_eq!(modules.len(), 2);
        assert!(modules[0].ends_with(b"one"));
        assert!(modules[1].ends_with(b"two"));
        assert!(bitcode_modules(&data[..data.len() - 1]).len() == 1);
    }
}
