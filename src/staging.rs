use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A temporary directory that is deleted on drop.
pub struct StagingDir(PathBuf);

impl StagingDir {
    pub fn create() -> io::Result<Self> {
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("metal-perf-{}-{sequence}", process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
