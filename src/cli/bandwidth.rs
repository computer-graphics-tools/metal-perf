use std::num::NonZeroUsize;

use clap::Args;

use crate::{
    bandwidth::measure,
    cli::{Error, output::print_json},
};

#[derive(Debug, Args)]
pub struct BandwidthArgs {
    /// Size of each buffer in GiB; keep it well above the system-level cache
    #[arg(long, default_value_t = 2.0)]
    gib: f64,
    /// Grid sizes in threads; the kernels use grid-stride loops
    #[arg(long, value_delimiter = ',', default_values_t = [16384, 65536, 262144, 1048576])]
    threads: Vec<usize>,
    /// Timed runs per configuration; the fastest one is reported
    #[arg(long, default_value = "6")]
    repeats: NonZeroUsize,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl BandwidthArgs {
    pub fn run(&self) -> Result<(), Error> {
        let report = measure(self.gib, &self.threads, self.repeats)?;
        if self.json {
            return print_json("bandwidth", &report);
        }
        println!("device {}, {} MiB per buffer", report.device, report.buffer_mib);
        for row in &report.measurements {
            println!(
                "{} {:>8} threads: {:7.1} GB/s ({:.3} ms)",
                row.operation, row.threads, row.bandwidth_gbs, row.gpu_ms
            );
        }
        println!("peak read {:.1} GB/s, copy {:.1} GB/s", report.read_peak_gbs, report.copy_peak_gbs);
        Ok(())
    }
}
