use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
    time::Duration,
};

use clap::Args;
use regex::Regex;

use super::{Error, signature_oracle::SignatureOracle};

#[derive(Debug, Args)]
pub struct IntrinsicsArgs {
    /// Regex over the names to list, such as `^llvm\.agx3\.[if]gemm`
    #[arg(long)]
    pattern: Option<Regex>,
    /// Also recover each signature from the verifier in `metal-as` (one run per candidate type)
    #[arg(long)]
    signatures: bool,
    /// Seconds after which an assembler run counts as hung
    #[arg(long, default_value_t = 10)]
    timeout: u64,
}

impl IntrinsicsArgs {
    pub fn run(&self) -> Result<(), Error> {
        let assembler = tool("metal-as")?;
        let binary = fs::read(&assembler).map_err(|source| Error::Read {
            path: assembler.clone(),
            source,
        })?;
        let names: Vec<String> = names(&binary)
            .into_iter()
            .filter(|name| self.pattern.as_ref().is_none_or(|pattern| pattern.is_match(name)))
            .collect();
        if names.is_empty() {
            return Err(Error::NoMatch(self.pattern.as_ref().map_or_else(String::new, Regex::to_string)));
        }
        if !self.signatures {
            for name in &names {
                println!("{name}");
            }
            eprintln!("{} names in {}", names.len(), assembler.display());
            return Ok(());
        }
        let staging = env::temp_dir().join(format!("metal-perf-intrinsics-{}", process::id()));
        fs::create_dir_all(&staging).map_err(|source| Error::Write {
            path: staging.clone(),
            source,
        })?;
        let mut oracle =
            SignatureOracle::new(assembler, tool("metal-objdump")?, staging.clone(), Duration::from_secs(self.timeout));
        let signatures = oracle.solve(&names);
        fs::remove_dir_all(&staging).map_err(|source| Error::Write {
            path: staging,
            source,
        })?;
        for signature in signatures? {
            println!("{}", signature.render());
        }
        Ok(())
    }
}

/// The versioned toolchain binary behind the `xcrun` and `usr/bin` dispatchers: it holds the
/// intrinsic table, and killing a hung dispatcher would orphan it.
fn tool(name: &str) -> Result<PathBuf, Error> {
    let output =
        Command::new("xcrun").args(["-sdk", "macosx", "-f", name]).output().map_err(|source| Error::Spawn {
            program: "xcrun".to_owned(),
            source,
        })?;
    if !output.status.success() {
        return Err(Error::Toolchain {
            tool: name.to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let shim = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let usr = shim.parent().and_then(Path::parent).unwrap_or(&shim);
    let path = usr.join("metal/current/bin").join(name);
    fs::canonicalize(&path).map_err(|source| Error::Read {
        path,
        source,
    })
}

/// Every `llvm.agx*` intrinsic name the binary's intrinsic table spells out.
fn names(binary: &[u8]) -> BTreeSet<String> {
    let pattern = regex::bytes::Regex::new(r"llvm\.agx[0-9]*\.[A-Za-z0-9_.]*[A-Za-z0-9_]").expect("valid name pattern");
    pattern.find_iter(binary).map(|found| String::from_utf8_lossy(found.as_bytes()).into_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn finds_names_between_table_bytes() {
        let binary = b"\0llvm.agx3.igemm16x16x16\0\x01llvm.agx.generic.load.cachectl\0llvm.amdgcn.x\0llvm.agx2.";
        let found: Vec<String> = names(binary).into_iter().collect();
        assert_eq!(found, ["llvm.agx.generic.load.cachectl", "llvm.agx3.igemm16x16x16"]);
    }
}
