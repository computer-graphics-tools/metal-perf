use std::path::PathBuf;

use clap::Args;

use crate::{
    cli::{Error, output::print_json},
    shader::{ConstantSpec, InvalidConstant, ShaderReport, ShaderRequest},
};

#[derive(Debug, Args)]
pub struct ShaderArgs {
    /// SPIR-V module (.spv)
    input: PathBuf,
    /// Compute kernel name (auto-selected if the module has one kernel)
    #[arg(long)]
    function: Option<String>,
    /// Specialization constant: <id_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>
    #[arg(long = "const")]
    constants: Vec<String>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl ShaderArgs {
    pub fn run(self) -> Result<(), Error> {
        let constants =
            self.constants.iter().map(|spec| spec.parse()).collect::<Result<Vec<ConstantSpec>, InvalidConstant>>()?;
        let report = ShaderRequest {
            input: self.input,
            function: self.function,
            constants,
        }
        .analyze()?;
        if self.json {
            return Ok(print_json("shader", &report)?);
        }
        print_report(&report);
        Ok(())
    }
}

fn print_report(report: &ShaderReport) {
    println!("function: {} ({}, {})", report.function, report.device, report.driver);
    match report.shared_memory_bytes {
        Some(bytes) => println!("shared memory: {bytes} B declared"),
        None => println!("shared memory: size depends on a calculation"),
    }
    for program in &report.programs {
        println!("program: {}, subgroups of {}", program.name, program.subgroup_size);
        for statistic in &program.statistics {
            println!("  {}: {} ({})", statistic.name, statistic.value, statistic.description);
        }
        if let Some(spill) = program.spill {
            println!(
                "  spill: {} B per thread to local memory, {} B per group to shared memory",
                spill.local_bytes_per_thread, spill.shared_bytes_per_group
            );
        }
    }
}
