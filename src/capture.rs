use std::{
    io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};

use clap::Args;

const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} exists; gpucapture needs a new path")]
    OutputExists(PathBuf),
    #[error("could not resolve {path} to an absolute path")]
    ResolveOutput {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not launch {program}")]
    Launch {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("could not run gpucapture (it ships with Xcode 27 and later)")]
    Gpucapture(#[source] io::Error),
    #[error("the target exited with {0} before it became capturable")]
    ExitedEarly(ExitStatus),
    #[error("the target was not listed by `gpucapture list` within {0} s")]
    Timeout(u64),
    #[error("gpucapture start exited with {0}")]
    CaptureFailed(ExitStatus),
    #[error("the trace was written to {path}, but the target exited with {status}")]
    TargetFailed {
        path: PathBuf,
        status: ExitStatus,
    },
    #[error("could not wait for the target")]
    Wait(#[source] io::Error),
}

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
    /// The command to launch, after `--`
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

impl CaptureArgs {
    pub fn run(&self) -> Result<(), Error> {
        // gpucapture refuses a relative output path ("failed to create valid output directory").
        let out = std::path::absolute(&self.out).map_err(|source| Error::ResolveOutput {
            path: self.out.clone(),
            source,
        })?;
        if out.exists() {
            return Err(Error::OutputExists(out));
        }
        let mut child = Command::new(&self.command[0])
            .args(&self.command[1..])
            .env("MTL_CAPTURE_ENABLED", "1")
            .env("MTLCAPTURE_WAIT_FOR_SIGNAL", "1")
            .spawn()
            .map_err(|source| Error::Launch {
                program: self.command[0].clone(),
                source,
            })?;
        let captured = self.capture(&mut child, &out);
        if captured.is_err() {
            child.kill().ok();
        }
        let status = child.wait().map_err(Error::Wait)?;
        captured?;
        if !status.success() {
            return Err(Error::TargetFailed {
                path: out,
                status,
            });
        }
        eprintln!("wrote {}", out.display());
        Ok(())
    }

    fn capture(
        &self,
        child: &mut Child,
        out: &Path,
    ) -> Result<(), Error> {
        let deadline = Instant::now() + Duration::from_secs(self.timeout);
        let launched = child.id().to_string();
        let pid = loop {
            if let Some(status) = child.try_wait().map_err(Error::Wait)? {
                return Err(Error::ExitedEarly(status));
            }
            let listing = Command::new("gpucapture").arg("list").output().map_err(Error::Gpucapture)?;
            let listing_text = String::from_utf8_lossy(&listing.stdout);
            if let Some(pid) = match_capturable_pid(&listing_text, &launched, self.process.as_deref()) {
                break pid;
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(self.timeout));
            }
            thread::sleep(POLL_INTERVAL);
        };
        eprintln!("capturing process {pid} until it exits");
        let status = Command::new("gpucapture")
            .args(["start", "--pid", &pid, "--until-exit", "--output"])
            .arg(out)
            .status()
            .map_err(Error::Gpucapture)?;
        if !status.success() {
            return Err(Error::CaptureFailed(status));
        }
        Ok(())
    }
}

fn match_capturable_pid(
    listing: &str,
    launched_pid: &str,
    process_filter: Option<&str>,
) -> Option<String> {
    listing.lines().find_map(|line| {
        let pid = line.split_whitespace().next()?;
        let matches = match process_filter {
            Some(process) => line.contains(process),
            None => pid == launched_pid,
        };
        (matches && pid.bytes().all(|byte| byte.is_ascii_digit())).then(|| pid.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use crate::capture::match_capturable_pid;

    #[test]
    fn matches_pid_from_listing() {
        let listing = "PID    PROCESS\n12345  /tmp/bench --flag\n67890  other_app\n";
        assert_eq!(match_capturable_pid(listing, "12345", None).as_deref(), Some("12345"));
        assert_eq!(match_capturable_pid(listing, "99999", None), None);
        assert_eq!(match_capturable_pid(listing, "99999", Some("other_app")).as_deref(), Some("67890"));
    }
}
