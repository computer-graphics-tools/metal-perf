use crate::apple::{
    cf::{CfStringRef, cf_string},
    telemetry::Error,
};

const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: CfStringRef,
        assertion_level: u32,
        assertion_name: CfStringRef,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
}

/// Keeps macOS from idle-sleeping until dropped.
pub struct SleepGuard {
    assertion_id: u32,
}

impl SleepGuard {
    pub fn acquire(reason: &str) -> Result<Self, Error> {
        let invalid = || Error::CoreFoundation("could not create a power assertion name");
        let kind = cf_string("PreventUserIdleSystemSleep").ok_or_else(invalid)?;
        let name = cf_string(reason).ok_or_else(invalid)?;
        let mut assertion_id: u32 = 0;
        // SAFETY: `kind` and `name` are valid CFStringRefs for the call; `assertion_id` is a valid out pointer.
        let status = unsafe {
            IOPMAssertionCreateWithName(kind.as_ptr(), K_IOPM_ASSERTION_LEVEL_ON, name.as_ptr(), &raw mut assertion_id)
        };
        if status != 0 {
            return Err(Error::IoKit {
                query: "IOPMAssertionCreateWithName",
                status,
            });
        }
        Ok(Self {
            assertion_id,
        })
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        // SAFETY: `self.assertion_id` was acquired by `IOPMAssertionCreateWithName` and is released once on drop.
        unsafe {
            IOPMAssertionRelease(self.assertion_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::apple::telemetry::SleepGuard;

    #[test]
    fn acquires_and_releases() {
        drop(SleepGuard::acquire("metal-perf unit test").expect("sleep assertion"));
    }
}
