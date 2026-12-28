use std::{path::PathBuf, time::Duration};

use clap::Args;

use crate::{
    apple::capture::CaptureRequest,
    cli::apple::{Error, output::progress},
};

#[derive(Debug, Args)]
pub struct CaptureArgs {
    /// Path of the .gputrace to write
    #[arg(long)]
    out: PathBuf,
    /// Capture the process whose `gpucapture list` row contains this text instead of the launched
    /// command, for commands that are wrapper scripts
    #[arg(long)]
    process: Option<String>,
    /// Seconds to wait for the target to become capturable
    #[arg(long, default_value_t = 120)]
    timeout: u64,
    /// Seconds after which a recording is given up
    #[arg(long, default_value_t = 600)]
    capture_timeout: u64,
    /// The command to launch, after `--`
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

impl CaptureArgs {
    pub fn run(self) -> Result<(), Error> {
        let mut command = self.command.into_iter();
        let request = CaptureRequest {
            out: self.out,
            process: self.process,
            timeout: Duration::from_secs(self.timeout),
            capture_timeout: Duration::from_secs(self.capture_timeout),
            program: command.next().unwrap_or_default(),
            arguments: command.collect(),
        };
        println!("wrote {}", request.run(&progress)?.display());
        Ok(())
    }
}
