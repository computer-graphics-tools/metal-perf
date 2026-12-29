use clap::Args;

use crate::{
    accelerator::AcceleratorLimits,
    cli::{Error, output::print_json},
};

#[derive(Debug, Args)]
pub struct AcceleratorArgs {
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

impl AcceleratorArgs {
    pub fn run(&self) -> Result<(), Error> {
        let limits = AcceleratorLimits::measure()?;
        if self.json {
            return Ok(print_json("accelerator", &limits)?);
        }
        println!("{} ({})", limits.name, limits.runtime);
        println!("call:     {:.0} us beyond its products", limits.call_us);
        println!("memory:   {:.1} GB/s of weights read", limits.read_gbs);
        for rate in &limits.products {
            println!(
                "products: {:.0} GMAC/s {:?} weights, {:?} activations",
                rate.gmacs, rate.weights, rate.activations
            );
        }
        Ok(())
    }
}
