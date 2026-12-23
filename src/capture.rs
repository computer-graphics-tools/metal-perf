//! GPU traces of a launched command, recorded with Apple's `gpucapture`.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};

use crate::{child::ChildGroup, error::ChildError};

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
    #[error("{program} did not run to completion")]
    Target {
        program: String,
        #[source]
        source: ChildError,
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
    #[error("gpucapture was still recording after {0} s; it was stopped and the trace is incomplete")]
    CaptureTimeout(u64),
}

#[derive(Debug, Clone)]
pub struct CaptureRequest {
    /// The `.gputrace` to write.
    pub out: PathBuf,
    /// Capture the process whose `gpucapture list` row contains this text instead of the launched command, for
    /// commands that are wrapper scripts.
    pub process: Option<String>,
    /// Longest wait for the target to become capturable, and to exit after the capture.
    pub timeout: Duration,
    /// Longest recording.
    pub capture_timeout: Duration,
    pub program: String,
    pub arguments: Vec<String>,
}

impl CaptureRequest {
    /// Launches the command, records its GPU work until it exits, and returns the absolute path of the trace.
    pub fn run(
        &self,
        progress: &dyn Fn(&str),
    ) -> Result<PathBuf, Error> {
        // gpucapture refuses a relative output path ("failed to create valid output directory").
        let out = std::path::absolute(&self.out).map_err(|source| Error::ResolveOutput {
            path: self.out.clone(),
            source,
        })?;
        if out.exists() {
            return Err(Error::OutputExists(out));
        }
        let target_error = |source| Error::Target {
            program: self.program.clone(),
            source,
        };
        let mut command = Command::new(&self.program);
        command.args(&self.arguments).env("MTL_CAPTURE_ENABLED", "1").env("MTLCAPTURE_WAIT_FOR_SIGNAL", "1");
        // An early return drops the target, which kills it.
        let mut target = ChildGroup::spawn(&mut command).map_err(target_error)?;
        let pid = self.wait_until_capturable(&mut target)?;
        progress(&format!("capturing process {pid} until it exits"));
        self.record(&pid, &out)?;
        let status = target.wait(self.timeout).map_err(target_error)?;
        if !status.success() {
            return Err(Error::TargetFailed {
                path: out,
                status,
            });
        }
        Ok(out)
    }

    fn wait_until_capturable(
        &self,
        target: &mut ChildGroup,
    ) -> Result<String, Error> {
        let deadline = Instant::now() + self.timeout;
        let launched = target.id().to_string();
        loop {
            let status = target.try_wait().map_err(|source| Error::Target {
                program: self.program.clone(),
                source,
            })?;
            if let Some(status) = status {
                return Err(Error::ExitedEarly(status));
            }
            let listing = Command::new("gpucapture").arg("list").output().map_err(Error::Gpucapture)?;
            let listing_text = String::from_utf8_lossy(&listing.stdout);
            if let Some(pid) = match_capturable_pid(&listing_text, &launched, self.process.as_deref()) {
                return Ok(pid);
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(self.timeout.as_secs()));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn record(
        &self,
        pid: &str,
        out: &Path,
    ) -> Result<(), Error> {
        let mut recorder = Command::new("gpucapture")
            .args(["start", "--pid", pid, "--until-exit", "--output"])
            .arg(out)
            .spawn()
            .map_err(Error::Gpucapture)?;
        let deadline = Instant::now() + self.capture_timeout;
        loop {
            match recorder.try_wait().map_err(Error::Gpucapture)? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => return Err(Error::CaptureFailed(status)),
                None if Instant::now() >= deadline => {
                    recorder.kill().map_err(Error::Gpucapture)?;
                    recorder.wait().map_err(Error::Gpucapture)?;
                    return Err(Error::CaptureTimeout(self.capture_timeout.as_secs()));
                },
                None => thread::sleep(POLL_INTERVAL),
            }
        }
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
