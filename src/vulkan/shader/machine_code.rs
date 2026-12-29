use std::{
    collections::BTreeMap,
    env, fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::{self, Command, Output},
};

use ruzstd::decoding::StreamingDecoder;
use serde::Serialize;

use crate::vulkan::shader::Error;

const FRAME: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// A compiled kernel in a cache entry: this tag, then a header that counts from its end.
const TAG: &[u8] = b"NVDANVVM";
const CODE_BYTES_AT: usize = 0x44;
const CODE_AT: usize = 0x48;

/// What an NVIDIA GPU executes, read with NVIDIA's own disassembler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineCode {
    pub instructions: usize,
    /// The longest loop first. The compiler unrolls short ones.
    pub loops: Vec<MachineLoop>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MachineLoop {
    pub address: u64,
    pub instructions: usize,
    /// Instructions by name. Register copies count as `MOV`, also those that NVIDIA's compiler writes as `IMAD.MOV`.
    pub mix: BTreeMap<String, usize>,
}

impl MachineCode {
    /// Reads the one kernel of a pipeline cache. `None` without `nvdisasm`, which comes with the CUDA toolkit.
    pub fn read(
        cache: &[u8],
        device: &str,
    ) -> Result<Option<Self>, Error> {
        let code = code(cache).ok_or(Error::NoMachineCode)?;
        let path = env::temp_dir().join(format!("metal-perf-{}.bin", process::id()));
        fs::write(&path, code).map_err(Error::Disassembler)?;
        let listing = disassemble(&path, device);
        fs::remove_file(&path).map_err(Error::Disassembler)?;
        Ok(listing?.map(|listing| Self::parse(&listing)))
    }

    fn parse(listing: &str) -> Self {
        let lines: Vec<(u64, &str)> = listing.lines().filter_map(instruction).collect();
        let mut loops = Vec::new();
        for (end, (address, text)) in lines.iter().enumerate() {
            let target = text.split_once("BRA").and_then(|(_, rest)| rest.split("0x").nth(1));
            let target = target.map(|rest| rest.split(|digit: char| !digit.is_ascii_hexdigit()).next().unwrap_or(""));
            let Some(target) = target.and_then(|digits| u64::from_str_radix(digits, 16).ok()) else {
                continue;
            };
            // A branch to itself ends every program.
            let Some(start) = lines.iter().position(|line| line.0 == target).filter(|_| target < *address) else {
                continue;
            };
            let mut mix = BTreeMap::new();
            for (_, text) in &lines[start..=end] {
                *mix.entry(name(text).to_owned()).or_default() += 1;
            }
            loops.push(MachineLoop {
                address: target,
                instructions: end + 1 - start,
                mix,
            });
        }
        loops.sort_by_key(|found| usize::MAX - found.instructions);
        Self {
            instructions: lines.len(),
            loops,
        }
    }
}

/// The address and text of a line like `/*04f0*/  @P0 IADD3 R1, R2, R3, RZ ;`.
fn instruction(line: &str) -> Option<(u64, &str)> {
    let (address, text) = line.trim_start().strip_prefix("/*")?.split_once("*/")?;
    Some((u64::from_str_radix(address, 16).ok()?, text.trim()))
}

fn name(text: &str) -> &str {
    let text = match text.strip_prefix('@') {
        Some(guarded) => guarded.split_once(' ').map_or("", |(_, rest)| rest.trim_start()),
        None => text,
    };
    let full = text.split([' ', ';']).next().unwrap_or(text);
    if full.starts_with("IMAD.MOV") {
        return "MOV";
    }
    full.split('.').next().unwrap_or(full)
}

fn code(cache: &[u8]) -> Option<Vec<u8>> {
    let frames = (0..cache.len()).filter(|&at| cache[at..].starts_with(&FRAME));
    let mut entries = frames.filter_map(|at| {
        let mut entry = Vec::new();
        StreamingDecoder::new(&cache[at..]).ok()?.read_to_end(&mut entry).ok()?;
        entry.starts_with(TAG).then(|| entry.split_off(TAG.len()))
    });
    let entry = entries.next()?;
    let field = |at: usize| Some(u32::from_le_bytes(*entry.get(at..)?.first_chunk()?) as usize);
    let start = field(CODE_AT)?;
    Some(entry.get(start..start + field(CODE_BYTES_AT)?)?.to_vec())
}

fn disassemble(
    code: &Path,
    device: &str,
) -> Result<Option<String>, Error> {
    let bundled = env::var_os("CUDA_PATH").map(|root| PathBuf::from(root).join("bin/nvdisasm"));
    for program in bundled.into_iter().chain([PathBuf::from("nvdisasm")]) {
        let target = format!("SM{}", shader_model(device)?);
        match Command::new(program).args(["--binary", &target]).arg(code).output() {
            Err(error) if error.kind() == ErrorKind::NotFound => {},
            result => return checked(result.map_err(Error::Disassembler)?).map(Some),
        }
    }
    Ok(None)
}

/// The version of the instruction set, `89` for an RTX 4090. Vulkan does not tell it.
fn shader_model(device: &str) -> Result<String, Error> {
    let query = ["--query-gpu=name,compute_cap", "--format=csv,noheader"];
    let list = checked(Command::new("nvidia-smi").args(query).output().map_err(Error::Disassembler)?)?;
    let version = list.lines().find_map(|line| line.strip_prefix(device)?.strip_prefix(','));
    version.map(|version| version.trim().replace('.', "")).ok_or_else(|| Error::UnknownShaderModel(device.to_owned()))
}

fn checked(output: Output) -> Result<String, Error> {
    if !output.status.success() {
        return Err(Error::DisassemblerFailed(String::from_utf8_lossy(&output.stderr).trim().to_owned()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use crate::vulkan::shader::machine_code::{MachineCode, MachineLoop};

    #[test]
    fn finds_the_loop_and_counts_copies() {
        let listing = "
        /*0000*/                   S2R R2, SR_TID.X ;
        /*0010*/                   IMAD.MOV.U32 R1, RZ, RZ, R2 ;
        /*0020*/               @P0 MOV R3, 0x20 ;
        /*0030*/                   FFMA.FTZ R4, R4, R1, R3 ;
        /*0040*/              @!P1 BRA 0x10 ;
        /*0050*/                   EXIT ;
        /*0060*/                   BRA 0x60;";
        let mix = [("BRA", 1), ("FFMA", 1), ("MOV", 2)].map(|(name, count)| (name.to_owned(), count));
        let found = MachineLoop {
            address: 0x10,
            instructions: 4,
            mix: mix.into(),
        };
        let expected = MachineCode {
            instructions: 7,
            loops: vec![found],
        };
        assert_eq!(MachineCode::parse(listing), expected);
    }
}
