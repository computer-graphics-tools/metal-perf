//! Compiled GPU binaries from the Metal shader cache.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Serialize;

use crate::{
    bytes::{contains, find_all},
    dwarf,
    gpu_binary::GpuBinary,
};

const GPU_MACH_O_MAGIC: &[u8] = &[0xCF, 0xFA, 0xED, 0xFE, 0x13, 0x00, 0x00, 0x01];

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
    #[error("`getconf DARWIN_USER_CACHE_DIR` failed")]
    CacheDirectory(#[source] io::Error),
    #[error("no Metal shader cache under {0}; run the workload first or pass --cache")]
    NoCache(PathBuf),
    #[error(transparent)]
    DebugInfo(#[from] dwarf::Error),
}

#[derive(Debug, Clone)]
pub struct ExtractRequest {
    /// Substrings of kernel names; a binary matches if it contains any of them.
    pub names: Vec<String>,
    /// Text that must also appear in the binary, such as a source path or build hash.
    pub path: Option<String>,
    /// Require a DWARF line table and a matching kernel with code.
    pub require_debug: bool,
    /// Metal cache directory. The default is the largest one of this user.
    pub cache: Option<PathBuf>,
    pub out: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractedBinary {
    pub name: String,
    pub archive: String,
    pub offset: usize,
    pub path: PathBuf,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractReport {
    pub cache: PathBuf,
    pub out: PathBuf,
    pub written: usize,
    pub binaries: Vec<ExtractedBinary>,
}

pub fn extract(request: &ExtractRequest) -> Result<ExtractReport, Error> {
    let cache = match &request.cache {
        Some(cache) => cache.clone(),
        None => default_cache()?,
    };
    fs::create_dir_all(&request.out).map_err(|source| Error::Write {
        path: request.out.clone(),
        source,
    })?;
    let path_bytes = request.path.as_deref().map(str::as_bytes);

    let mut binaries = Vec::new();
    for data_path in function_archives(&cache)? {
        let data = fs::read(&data_path).map_err(|source| Error::Read {
            path: data_path.clone(),
            source,
        })?;
        let archive = data_path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let starts = find_all(&data, GPU_MACH_O_MAGIC);
        for (index, &start) in starts.iter().enumerate() {
            let binary = &data[start..starts.get(index + 1).copied().unwrap_or(data.len())];
            if path_bytes.is_some_and(|needle| !contains(binary, needle)) {
                continue;
            }
            let mut matched = request.names.iter().find(|name| contains(binary, name.as_bytes()));
            // The bytes before the next Mach-O can include metadata for other kernels.
            if request.require_debug && matched.is_some() {
                let gpu = match GpuBinary::parse(binary) {
                    Err(dwarf::Error::NoLineTable) => continue,
                    result => result?,
                };
                let kernels = gpu.inline_bytes()?.kernels;
                matched = request.names.iter().find(|query| kernels.iter().any(|(kernel, _)| kernel.contains(*query)));
            }
            let Some(name) = matched else {
                continue;
            };
            let target = request.out.join(format!("{}__{archive}_{start:x}.bin", file_safe(name)));
            fs::write(&target, binary).map_err(|source| Error::Write {
                path: target.clone(),
                source,
            })?;
            binaries.push(ExtractedBinary {
                name: name.clone(),
                archive: archive.clone(),
                offset: start,
                path: target,
                bytes: binary.len(),
            });
        }
    }
    Ok(ExtractReport {
        cache,
        out: request.out.clone(),
        written: binaries.len(),
        binaries,
    })
}

fn default_cache() -> Result<PathBuf, Error> {
    let output = Command::new("getconf").arg("DARWIN_USER_CACHE_DIR").output().map_err(Error::CacheDirectory)?;
    let root = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()).join("com.apple.metal");
    let entries = fs::read_dir(&root).map_err(|_| Error::NoCache(root.clone()))?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_device_cache = name.split_once('_').is_some_and(|(left, right)| {
            [left, right].iter().all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        });
        if !is_device_cache {
            continue;
        }
        let size = function_archives(&entry.path())?
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum::<u64>();
        if best.as_ref().is_none_or(|(largest, _)| size > *largest) {
            best = Some((size, entry.path()));
        }
    }
    best.map(|(_, path)| path).ok_or(Error::NoCache(root))
}

fn function_archives(cache: &Path) -> Result<Vec<PathBuf>, Error> {
    let entries = fs::read_dir(cache).map_err(|source| Error::Read {
        path: cache.to_owned(),
        source,
    })?;
    let mut archives: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy())
                .is_some_and(|name| name.starts_with("functions") && name.ends_with(".data"))
        })
        .collect();
    archives.sort();
    Ok(archives)
}

fn file_safe(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || "_.-".contains(character) {
                character
            } else {
                '_'
            }
        })
        .take(80)
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::extract::{GPU_MACH_O_MAGIC, contains, file_safe, find_all};

    #[test]
    fn finds_gpu_macho_slices_without_regex() {
        let mut blob = vec![0u8; 12];
        blob.extend_from_slice(GPU_MACH_O_MAGIC);
        blob.extend_from_slice(b"kernel_a__debug_line");
        blob.extend_from_slice(GPU_MACH_O_MAGIC);
        blob.extend_from_slice(b"kernel_b");

        let offsets = find_all(&blob, GPU_MACH_O_MAGIC);
        assert_eq!(offsets, [12, 40]);
        assert!(contains(&blob[12..40], b"__debug_line"));
        assert!(!contains(&blob[40..], b"__debug_line"));
        assert!(find_all(&blob, b"").is_empty());
        assert!(contains(&blob, b""));
        assert_eq!(file_safe("ns::kern<0>"), "ns__kern_0_");
    }
}
