use std::{fs, path::PathBuf};

use clap::Args;
use regex::Regex;

use crate::{
    apple::air::{self, AirFunctionsReport, AirSummaryReport, CallNode, IntrinsicCount, IrModule, Scope, disassemble},
    cli::{
        apple::{Error, output::truncate},
        output::print_json,
    },
};

const NAME_WIDTH: usize = 160;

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
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl AirArgs {
    pub fn run(self) -> Result<(), Error> {
        let scope = Scope {
            member: self.member,
            function: self.function,
            depth: self.depth,
        };
        let text = disassemble(&self.input, &scope)?;
        if let Some(path) = self.dump {
            fs::write(&path, &text).map_err(|source| air::Error::Write {
                path,
                source,
            })?;
        }
        let module = IrModule::parse(&text);
        let Some(pattern) = &scope.function else {
            let report = AirSummaryReport::new(&module, self.top);
            if self.json {
                return Ok(print_json("air", &report)?);
            }
            println!("{} defined functions, largest first:", report.function_count);
            for function in &report.largest_functions {
                println!("  {:7} {}", function.instructions, truncate(&function.name, NAME_WIDTH));
            }
            println!("air.* and llvm.agx* call sites in the module:");
            print_counts(&report.intrinsics, 2);
            return Ok(());
        };
        let report = AirFunctionsReport::new(&module, pattern, scope.depth, self.top)?;
        if self.json {
            return Ok(print_json("air", &report)?);
        }
        for function in &report.functions {
            println!("\n{} ({} instructions)", truncate(&function.name, NAME_WIDTH), function.instructions);
            print_calls(&function.calls, 0);
            println!("  air.* and llvm.agx* calls, weighted by call multiplicity to depth {}:", function.depth);
            print_counts(&function.intrinsics, 4);
        }
        Ok(())
    }
}

fn print_calls(
    nodes: &[CallNode],
    level: usize,
) {
    let indent = 2 + 7 * level;
    for node in nodes {
        let size = match (node.defined_instructions, node.children.is_empty()) {
            (Some(instructions), false) => format!(" ({instructions} instructions)"),
            (Some(instructions), true) => format!(" (defined, {instructions} instructions)"),
            (None, _) => String::new(),
        };
        println!("{:indent$}{:>5}x {}{size}", "", node.call_sites, node.callee);
        print_calls(&node.children, level + 1);
    }
}

fn print_counts(
    totals: &[IntrinsicCount],
    indent: usize,
) {
    for entry in totals {
        println!("{:indent$}{:7} {}", "", entry.count, entry.name);
    }
}
