use std::path::PathBuf;

use clap::Args;

use crate::{
    cli::{Error, output::print_json},
    shader::{ConstantSpec, InvalidConstant, ShaderReport, ShaderRequest},
};

#[derive(Debug, Args)]
pub struct ShaderArgs {
    /// SPIR-V modules (.spv). Several, such as versions of one kernel, are shown side by side
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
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
        let reports = self
            .inputs
            .into_iter()
            .map(|input| {
                let function = self.function.clone();
                let constants = constants.clone();
                ShaderRequest {
                    input,
                    function,
                    constants,
                }
                .analyze()
            })
            .collect::<Result<Vec<_>, _>>()?;
        match reports.as_slice() {
            [report] if self.json => print_json("shader", report)?,
            reports if self.json => print_json("shader", &reports)?,
            [report] => print_report(report),
            reports => print_comparison(reports),
        }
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

/// One column per report. Leaves out what is zero in all of them.
fn print_comparison(reports: &[ShaderReport]) {
    for (column, report) in (1..).zip(reports) {
        println!("{column}: {} in {}", report.function, report.input.display());
    }
    let programs = reports.iter().map(|report| report.programs.len()).max().unwrap_or(0);
    for index in 0..programs {
        let programs: Vec<_> = reports.iter().map(|report| report.programs.get(index)).collect();
        let Some(first) = programs.iter().flatten().next() else {
            continue;
        };
        println!("program: {}", first.name);
        for name in first.statistics.iter().map(|statistic| &statistic.name) {
            let values: Vec<_> = programs
                .iter()
                .map(|program| program.and_then(|program| program.statistics.iter().find(|found| found.name == *name)))
                .map(|found| found.map(|statistic| statistic.value))
                .collect();
            if values.iter().any(|value| *value != Some(0.0)) {
                let columns = values.iter().map(|value| value.map_or("-".to_owned(), |value| value.to_string()));
                println!("{}  {name}", columns.map(|column| format!("{column:>8}")).collect::<String>());
            }
        }
    }
}
