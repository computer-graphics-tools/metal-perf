//! Call trees and intrinsic counts of Metal's intermediate representation (AIR).

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use object::read::archive::ArchiveFile;
use regex::Regex;
use serde::Serialize;

pub use crate::air_module::{CallNode, IrFunction, IrModule};
use crate::{air_module::is_counted, bytes::contains, staging::StagingDir};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not create a temporary directory")]
    Staging(#[source] io::Error),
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
}

/// Which part of an archive to load, and which functions a report covers.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// Start from archive members whose name or bytes contain this text. The archive's symbol table then supplies
    /// the members that hold callees.
    pub member: Option<String>,
    pub function: Option<Regex>,
    /// Levels of defined callees to follow below each selected function.
    pub depth: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SummaryFunction {
    pub name: String,
    pub instructions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct IntrinsicCount {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AirSummaryReport {
    pub function_count: usize,
    pub largest_functions: Vec<SummaryFunction>,
    pub intrinsics: Vec<IntrinsicCount>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FunctionTreeReport {
    pub name: String,
    pub instructions: usize,
    pub depth: usize,
    pub calls: Vec<CallNode>,
    pub intrinsics: Vec<IntrinsicCount>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AirFunctionsReport {
    pub functions: Vec<FunctionTreeReport>,
}

impl AirSummaryReport {
    pub fn new(
        module: &IrModule,
        top: usize,
    ) -> Self {
        let mut functions: Vec<_> = module.functions().iter().collect();
        functions
            .sort_by(|left, right| right.instructions.cmp(&left.instructions).then_with(|| left.name.cmp(&right.name)));
        let mut totals: HashMap<String, usize> = HashMap::new();
        for function in module.functions() {
            for (callee, count) in function.calls.iter().filter(|(callee, _)| is_counted(callee)) {
                *totals.entry(callee.clone()).or_default() += count;
            }
        }
        Self {
            function_count: functions.len(),
            largest_functions: functions
                .into_iter()
                .take(top)
                .map(|function| SummaryFunction {
                    name: function.name.clone(),
                    instructions: function.instructions,
                })
                .collect(),
            intrinsics: sorted_counts(totals, top),
        }
    }
}

impl AirFunctionsReport {
    /// Call trees of the functions whose names match `pattern`. Counts are weighted by call multiplicity.
    pub fn new(
        module: &IrModule,
        pattern: &Regex,
        depth: usize,
        top: usize,
    ) -> Result<Self, Error> {
        let functions: Vec<_> = module
            .functions()
            .iter()
            .filter(|function| pattern.is_match(&function.name))
            .map(|function| {
                let mut totals = HashMap::new();
                let calls = module.collect_calls(&function.name, 1, depth, &mut Vec::new(), &mut totals);
                FunctionTreeReport {
                    name: function.name.clone(),
                    instructions: function.instructions,
                    depth,
                    calls,
                    intrinsics: sorted_counts(totals, top),
                }
            })
            .collect();
        if functions.is_empty() {
            return Err(Error::NoFunction(pattern.to_string()));
        }
        Ok(Self {
            functions,
        })
    }
}

/// Reads `input` as LLVM IR text: a `.metallib`, `.air`, AIR archive, `.ll` file or runtime library of packed modules.
pub fn disassemble(
    input: &Path,
    scope: &Scope,
) -> Result<String, Error> {
    let read = |source| Error::Read {
        path: input.to_owned(),
        source,
    };
    if input.extension().is_some_and(|extension| extension == "ll") {
        return fs::read_to_string(input).map_err(read);
    }
    let data = fs::read(input).map_err(read)?;
    let archive = data.starts_with(b"!<arch>\n");
    let modules = if data.starts_with(b"MTLB") {
        Vec::new()
    } else {
        bitcode_modules(&data)
    };
    if !archive && modules.len() < 2 {
        return objdump(input);
    }
    let staging = StagingDir::create().map_err(Error::Staging)?;
    if archive {
        disassemble_members(&data, staging.path(), scope)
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
    data: &[u8],
    staging: &Path,
    scope: &Scope,
) -> Result<String, Error> {
    let needle = scope.member.as_deref().map(str::as_bytes);
    let archive = ArchiveFile::parse(data)?;
    let mut loaded = HashSet::new();
    let mut text = String::new();
    for member in archive.members() {
        let member = member?;
        let bytes = member.data(data)?;
        if needle.is_none_or(|needle| contains(member.name(), needle) || contains(bytes, needle)) {
            load_member(&mut text, &mut loaded, &[b"archive member ", member.name()].concat(), bytes, staging)?;
        }
    }
    if text.is_empty() {
        return Err(Error::NoMember(scope.member.clone().unwrap_or_default()));
    }
    let Some(pattern) = &scope.function else {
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
        for callee in module.unresolved(&roots, scope.depth) {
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

fn load_member(
    text: &mut String,
    loaded: &mut HashSet<Vec<u8>>,
    name: &[u8],
    bytes: &[u8],
    staging: &Path,
) -> Result<(), Error> {
    let display = String::from_utf8_lossy(name).into_owned();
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

fn sorted_counts(
    totals: HashMap<String, usize>,
    top: usize,
) -> Vec<IntrinsicCount> {
    let mut counts: Vec<_> = totals
        .into_iter()
        .map(|(name, count)| IntrinsicCount {
            name,
            count,
        })
        .collect();
    counts.sort_by(|left, right| right.count.cmp(&left.count).then_with(|| left.name.cmp(&right.name)));
    counts.truncate(top);
    counts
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
