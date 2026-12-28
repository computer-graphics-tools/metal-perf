use std::path::PathBuf;

use clap::Args;
use serde::Serialize;

use crate::{
    apple::{
        host::{Host, xcode_tool},
        shader::MODELED_GENERATION,
    },
    cli::{
        apple::{Error, output::or_unavailable},
        output::print_json,
    },
};

const XCODE_TOOLS: [&str; 5] = ["gpucapture", "gpudebug", "metal", "metal-tt", "metalperftrace"];

#[derive(Debug, Args)]
pub struct HostArgs {
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct HostReport {
    host: Host,
    /// Whether `shader` can estimate occupancy on this GPU.
    occupancy_model: bool,
    xcode_tools: Vec<XcodeTool>,
}

#[derive(Serialize)]
struct XcodeTool {
    name: &'static str,
    path: Option<PathBuf>,
}

impl HostArgs {
    pub fn run(&self) -> Result<(), Error> {
        let host = Host::detect();
        let report = HostReport {
            occupancy_model: host.gpu_generation == Some(MODELED_GENERATION),
            xcode_tools: XCODE_TOOLS
                .map(|name| XcodeTool {
                    name,
                    path: xcode_tool(name),
                })
                .into(),
            host,
        };
        if self.json {
            return Ok(print_json("host", &report)?);
        }
        let host = &report.host;
        println!("chip:    {} ({})", or_unavailable(host.chip.as_ref()), or_unavailable(host.model.as_ref()));
        for level in &host.cpu_levels {
            println!("cpu:     {} {} cores", or_unavailable(level.cores), or_unavailable(level.name.as_ref()));
        }
        println!(
            "gpu:     {} cores, generation {} ({})",
            or_unavailable(host.gpu_cores),
            or_unavailable(host.gpu_generation),
            or_unavailable(host.gpu_driver.as_ref())
        );
        println!("memory:  {} GiB", or_unavailable(host.memory_bytes.map(|bytes| bytes >> 30)));
        println!("macos:   {} ({})", or_unavailable(host.os_version.as_ref()), or_unavailable(host.os_build.as_ref()));
        println!("occupancy model: {}", report.occupancy_model);
        for tool in &report.xcode_tools {
            println!("{:15} {}", tool.name, or_unavailable(tool.path.as_ref().map(|path| path.display())));
        }
        Ok(())
    }
}
