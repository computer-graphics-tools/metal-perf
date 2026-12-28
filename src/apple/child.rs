use std::{
    os::{raw::c_int, unix::process::CommandExt},
    process::{Child, Command, ExitStatus},
    sync::{
        Once,
        atomic::{AtomicI32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::apple::error::ChildError;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGKILL: c_int = 9;
const SIGTERM: c_int = 15;

/// Process group of the running child, or 0. The signal handler kills it so an interrupted run leaves nothing behind.
static ACTIVE_GROUP: AtomicI32 = AtomicI32::new(0);
static HANDLERS: Once = Once::new();

unsafe extern "C" {
    fn kill(
        pid: c_int,
        signal: c_int,
    ) -> c_int;
    fn signal(
        number: c_int,
        handler: extern "C" fn(c_int),
    ) -> *const ();
    fn _exit(status: c_int) -> !;
}

/// A child in its own process group. Dropping it kills the whole group, including helpers a shell started.
pub struct ChildGroup {
    child: Child,
}

impl ChildGroup {
    /// Only one group may run at a time.
    pub fn spawn(command: &mut Command) -> Result<Self, ChildError> {
        HANDLERS.call_once(|| {
            for number in [SIGHUP, SIGINT, SIGTERM] {
                // SAFETY: `on_signal` only calls async-signal-safe functions and has the C handler ABI.
                unsafe { signal(number, on_signal) };
            }
        });
        let child = command.process_group(0).spawn().map_err(ChildError::Spawn)?;
        ACTIVE_GROUP.store(child.id() as i32, Ordering::SeqCst);
        Ok(Self {
            child,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ChildError> {
        self.child.try_wait().map_err(ChildError::Wait)
    }

    pub fn wait(
        mut self,
        limit: Duration,
    ) -> Result<ExitStatus, ChildError> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            if start.elapsed() >= limit {
                return Err(ChildError::Timeout(limit));
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for ChildGroup {
    fn drop(&mut self) {
        kill_group(self.child.id() as i32);
        ACTIVE_GROUP.store(0, Ordering::SeqCst);
        // Reaps the child; it was killed above or has already exited.
        let _ = self.child.wait();
    }
}

fn kill_group(group: i32) {
    // SAFETY: `kill` takes plain integers. An already empty group only yields ESRCH.
    unsafe { kill(-group, SIGKILL) };
}

extern "C" fn on_signal(number: c_int) {
    let group = ACTIVE_GROUP.load(Ordering::SeqCst);
    if group > 0 {
        kill_group(group);
    }
    // SAFETY: `_exit` is async-signal-safe and does not return.
    unsafe { _exit(128 + number) }
}

#[cfg(test)]
mod tests {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    use crate::apple::{child::ChildGroup, error::ChildError};

    #[test]
    fn reports_status_and_kills_overdue_groups() {
        let shell = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let status = ChildGroup::spawn(&mut shell("exit 3")).unwrap().wait(Duration::from_secs(10)).unwrap();
        assert_eq!(status.code(), Some(3));

        let start = Instant::now();
        let overdue = ChildGroup::spawn(&mut shell("sleep 30 & sleep 30")).unwrap().wait(Duration::from_millis(100));
        assert!(matches!(overdue, Err(ChildError::Timeout(_))));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
