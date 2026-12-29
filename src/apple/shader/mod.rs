//! What the compiler made of a kernel: registers, spills, code size and instruction mix, without running it.

mod error;
mod metadata;
mod occupancy;
mod offline;
mod pipeline;
mod source;

use std::{fs, path::PathBuf};

use metal::prelude::{MTLDevice, MTLDeviceExt};
use serde::{Deserialize, Serialize};

use crate::apple::{
    host::Host,
    shader::{
        occupancy::compute_agx3_occupancy,
        offline::{
            build_pipelines_script, compile_metal_to_metallib, parse_offline_macho, resolve_metallib_function_name,
            run_xcrun_tool,
        },
        pipeline::{compile_host_pipeline_stats, instantiate_host_function, resolve_host_function_name},
        source::measure_metal_source,
    },
    staging::StagingDir,
};
pub use crate::{
    apple::shader::{
        error::Error,
        occupancy::{Agx3Occupancy, MAX_SG_PER_CORE, MODELED_GENERATION},
        pipeline::{InstructionMix, StaticShaderStats},
    },
    constant::{ConstantId, ConstantSpec, ConstantValue, InvalidConstant},
};

const HOST_ARCHITECTURE: &str = "host";

#[derive(Debug, Clone)]
pub struct ShaderRequest {
    /// Metal source (`.metal`) or compiled library (`.metallib`).
    pub input: PathBuf,
    /// May be left out if the library has one kernel.
    pub function: Option<String>,
    pub constants: Vec<ConstantSpec>,
    /// Preprocessor macros, `KEY` or `KEY=VALUE`.
    pub defines: Vec<String>,
    pub includes: Vec<PathBuf>,
    pub threads_per_tg: u32,
    /// Threadgroups in the grid, for the occupancy of small dispatches.
    pub grid_tgs: Option<u32>,
    /// `host`, or an offline target such as `applegpu_g17s`.
    pub arch: String,
    pub remarks: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShaderReport {
    pub input: PathBuf,
    pub function: String,
    pub arch: String,
    pub code_loc: Option<usize>,
    pub code_tokens: Option<usize>,
    pub stats: StaticShaderStats,
    /// `None` for GPUs other than the [`MODELED_GENERATION`].
    pub occupancy: Option<Agx3Occupancy>,
}

impl ShaderRequest {
    pub fn new(input: PathBuf) -> Self {
        Self {
            input,
            function: None,
            constants: Vec::new(),
            defines: Vec::new(),
            includes: Vec::new(),
            threads_per_tg: 128,
            grid_tgs: None,
            arch: HOST_ARCHITECTURE.to_owned(),
            remarks: false,
        }
    }

    pub fn analyze(&self) -> Result<ShaderReport, Error> {
        if self.threads_per_tg == 0 {
            return Err(Error::InvalidThreadsPerTg(self.threads_per_tg));
        }
        let source_text = if self.input.extension().is_some_and(|extension| extension == "metal") {
            Some(fs::read_to_string(&self.input).map_err(|source| Error::Read {
                path: self.input.clone(),
                source,
            })?)
        } else {
            None
        };
        let (code_loc, code_tokens) = source_text.as_deref().map(measure_metal_source).unzip();
        let (function, stats, generation, gpu_cores) = if self.arch == HOST_ARCHITECTURE {
            let (function, stats) = self.analyze_host(source_text.as_deref())?;
            let host = Host::detect();
            (function, stats, host.gpu_generation, host.gpu_cores)
        } else {
            let (function, stats) = self.analyze_offline()?;
            (function, stats, architecture_generation(&self.arch), None)
        };
        let occupancy = (generation == Some(MODELED_GENERATION)).then(|| {
            compute_agx3_occupancy(
                stats.temp_registers,
                stats.spilled_bytes,
                stats.threadgroup_memory_bytes,
                self.threads_per_tg,
                self.grid_tgs,
                gpu_cores,
            )
        });
        Ok(ShaderReport {
            input: self.input.clone(),
            function,
            arch: self.arch.clone(),
            code_loc,
            code_tokens,
            stats,
            occupancy,
        })
    }

    fn analyze_host(
        &self,
        source_text: Option<&str>,
    ) -> Result<(String, StaticShaderStats), Error> {
        let device = <dyn MTLDevice>::system_default().ok_or(Error::NoDevice)?;
        let library = match source_text {
            Some(text) if self.includes.is_empty() && self.defines.is_empty() => {
                device.new_library_with_source(text, None)?
            },
            Some(_) => {
                let staging = StagingDir::create().map_err(Error::Staging)?;
                let metallib = compile_metal_to_metallib(&self.input, &self.includes, &self.defines, staging.path())?;
                let bytes = fs::read(&metallib).map_err(|source| Error::Read {
                    path: metallib,
                    source,
                })?;
                device.new_library_with_data(&bytes)?
            },
            None => {
                let bytes = fs::read(&self.input).map_err(|source| Error::Read {
                    path: self.input.clone(),
                    source,
                })?;
                device.new_library_with_data(&bytes)?
            },
        };

        let fn_name = resolve_host_function_name(&library, &self.input, self.function.as_deref())?;
        let function = instantiate_host_function(&library, &self.input, &fn_name, &self.constants)?;
        let stats = compile_host_pipeline_stats(&device, &function, self.remarks)?;
        Ok((fn_name, stats))
    }

    fn analyze_offline(&self) -> Result<(String, StaticShaderStats), Error> {
        let staging = StagingDir::create().map_err(Error::Staging)?;
        let metallib = if self.input.extension().is_some_and(|ext| ext == "metal") {
            compile_metal_to_metallib(&self.input, &self.includes, &self.defines, staging.path())?
        } else {
            std::path::absolute(&self.input).map_err(|source| Error::Read {
                path: self.input.clone(),
                source,
            })?
        };
        let fn_name = match &self.function {
            Some(name) => name.clone(),
            None => resolve_metallib_function_name(&metallib)?,
        };

        let script = build_pipelines_script(&metallib, &fn_name, &self.constants)?;
        let script_path = staging.path().join("pipeline.mtlp-json");
        fs::write(&script_path, script.to_string()).map_err(|source| Error::Write {
            path: script_path.clone(),
            source,
        })?;

        let macho_path = staging.path().join("out.macho");
        run_xcrun_tool(
            "metal-tt",
            &[
                "-arch".to_owned(),
                self.arch.clone(),
                script_path.to_string_lossy().into_owned(),
                "-o".to_owned(),
                macho_path.to_string_lossy().into_owned(),
            ],
        )?;

        let outer_bytes = fs::read(&macho_path).map_err(|source| Error::Read {
            path: macho_path,
            source,
        })?;
        let stats = parse_offline_macho(&outer_bytes)?;
        Ok((fn_name, stats))
    }
}

/// `17` for `applegpu_g17s`.
fn architecture_generation(arch: &str) -> Option<u32> {
    arch.strip_prefix("applegpu_g")?.trim_end_matches(|character: char| !character.is_ascii_digit()).parse().ok()
}

#[cfg(test)]
mod tests {
    use crate::apple::shader::architecture_generation;

    #[test]
    fn reads_the_generation_of_a_target() {
        assert_eq!(architecture_generation("applegpu_g17s"), Some(17));
        assert_eq!(architecture_generation("applegpu_g9"), Some(9));
        assert_eq!(architecture_generation("host"), None);
    }
}
