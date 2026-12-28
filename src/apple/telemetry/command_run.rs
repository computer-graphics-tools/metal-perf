use std::{
    ffi::c_void,
    io,
    process::{Child, Command},
    thread,
    time::Duration,
};

use serde::Serialize;

use crate::apple::telemetry::{Error, ProcessUsage, Sampler, TelemetryDelta, gpu_ms};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const P_PID: i32 = 1;
const WNOHANG: i32 = 0x1;
const WEXITED: i32 = 0x4;
const WNOWAIT: i32 = 0x20;
/// `siginfo_t` is 104 bytes, starting with the signal number, error and code, then the child's id.
const SIGINFO_WORDS: usize = 13;

unsafe extern "C" {
    fn waitid(
        id_type: i32,
        id: u32,
        info: *mut c_void,
        options: i32,
    ) -> i32;
}

/// A finished command with what the machine and its process did meanwhile.
#[derive(Debug, Clone, Serialize)]
pub struct CommandRun {
    /// `None` when a signal ended the command.
    pub exit_code: Option<i32>,
    pub telemetry: TelemetryDelta,
    /// Only the command's own process, not the ones it started.
    pub process: Option<ProcessUsage>,
}

impl Sampler {
    /// Runs `command` to its end. GPU time is read every 20 ms, so it misses the work after the last reading.
    pub fn run(
        &mut self,
        command: &mut Command,
    ) -> Result<CommandRun, Error> {
        let window = self.start()?;
        let mut child = command.spawn().map_err(Error::Command)?;
        let mut last_gpu_ms = None;
        while !has_exited(&child)? {
            last_gpu_ms = gpu_ms(child.id()).or(last_gpu_ms);
            thread::sleep(POLL_INTERVAL);
        }
        let telemetry = self.finish(&window)?;
        // The kernel keeps the process's totals until `wait` below.
        let process = ProcessUsage::read(child.id()).ok().map(|usage| ProcessUsage {
            gpu_ms: last_gpu_ms,
            ..usage
        });
        let status = child.wait().map_err(Error::Command)?;
        Ok(CommandRun {
            exit_code: status.code(),
            telemetry,
            process,
        })
    }
}

fn has_exited(child: &Child) -> Result<bool, Error> {
    let mut info = [0u64; SIGINFO_WORDS];
    // SAFETY: `info` has the size and alignment of `siginfo_t`.
    let status = unsafe { waitid(P_PID, child.id(), info.as_mut_ptr().cast(), WEXITED | WNOHANG | WNOWAIT) };
    if status != 0 {
        return Err(Error::Command(io::Error::last_os_error()));
    }
    Ok(info[0] != 0)
}
