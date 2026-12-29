//! What the driver made of a SPIR-V kernel: registers, spills, code size and whatever else it reports, without running
//! it.

mod compiler;
mod error;
mod machine_code;
mod module;

use std::{fs, path::PathBuf};

use serde::Serialize;

use crate::vulkan::shader::{compiler::Compiler, module::Module};
pub use crate::{
    constant::{ConstantId, ConstantSpec, ConstantValue, InvalidConstant},
    vulkan::shader::{
        error::Error,
        machine_code::{MachineCode, MachineLoop},
    },
};

#[derive(Debug, Clone)]
pub struct ShaderRequest {
    /// SPIR-V module.
    pub input: PathBuf,
    /// May be left out if the module has one compute kernel.
    pub function: Option<String>,
    pub constants: Vec<ConstantSpec>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShaderReport {
    pub input: PathBuf,
    pub function: String,
    pub device: String,
    pub driver: String,
    /// Shared memory that the module declares; the driver may use more. `None` if its size depends on a calculation.
    pub shared_memory_bytes: Option<u64>,
    /// The programs that the driver made of the kernel, most often one.
    pub programs: Vec<Program>,
    /// `None` on GPUs of other vendors, and without NVIDIA's `nvdisasm` in `PATH` or below `CUDA_PATH`.
    pub machine_code: Option<MachineCode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Program {
    pub name: String,
    pub subgroup_size: u32,
    /// Everything that the driver tells, under the driver's own names.
    pub statistics: Vec<Statistic>,
    /// `None` for drivers whose statistics this crate cannot interpret, and if the declared shared memory is unknown.
    pub spill: Option<Spill>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Statistic {
    pub name: String,
    pub description: String,
    pub value: f64,
}

/// Memory that the driver added because values did not fit into the registers. Arrays that the kernel indexes at run time also
/// live in local memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Spill {
    pub local_bytes_per_thread: u64,
    pub shared_bytes_per_group: u64,
}

impl ShaderRequest {
    /// Compiles the kernel for the fastest GPU of this machine.
    pub fn analyze(&self) -> Result<ShaderReport, Error> {
        let bytes = fs::read(&self.input).map_err(|source| Error::Read {
            path: self.input.clone(),
            source,
        })?;
        let mut module = Module::parse(&bytes)?;
        let function = match (&self.function, module.kernels.as_slice()) {
            (Some(name), kernels) if kernels.contains(name) => name.clone(),
            (Some(name), _) => return Err(Error::MissingFunction(name.clone())),
            (None, [kernel]) => kernel.clone(),
            (None, kernels) => return Err(Error::AmbiguousFunction(kernels.to_vec())),
        };
        let constants = self.constants.iter().map(|spec| module.specialize(spec)).collect::<Result<Vec<_>, _>>()?;
        let shared_memory_bytes = module.shared_memory_bytes();
        let compiler = Compiler::new()?;
        let (programs, machine_code) = compiler.compile(&module, &function, &constants, shared_memory_bytes)?;
        Ok(ShaderReport {
            input: self.input.clone(),
            programs,
            machine_code,
            function,
            device: compiler.device_name.clone(),
            driver: compiler.driver_name.clone(),
            shared_memory_bytes,
        })
    }
}
