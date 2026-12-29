use std::{
    env,
    ffi::{CStr, c_char},
    fs,
    mem::{self, ManuallyDrop},
    path::{Path, PathBuf},
    ptr,
};

use libloading::Library;

use crate::counters::Error;

#[cfg(windows)]
const CUDA_FOLDER: &str = "C:/Program Files/NVIDIA GPU Computing Toolkit/CUDA";
/// Toolkits differ in which of these they have.
#[cfg(windows)]
const CUPTI_FOLDERS: &[&str] = &["extras/CUPTI/lib/x64", "extras/CUPTI/lib64"];
#[cfg(windows)]
const CUDA_LIBRARY: &str = "nvcuda.dll";
#[cfg(windows)]
const CUPTI_LIBRARY: &str = "cupti64_";
#[cfg(windows)]
const HOST_LIBRARY: &str = "nvperf_host.dll";
#[cfg(windows)]
const TARGET_LIBRARY: &str = "nvperf_target.dll";
#[cfg(not(windows))]
const CUDA_FOLDER: &str = "/usr/local/cuda";
#[cfg(not(windows))]
const CUPTI_FOLDERS: &[&str] = &["extras/CUPTI/lib64"];
#[cfg(not(windows))]
const CUDA_LIBRARY: &str = "libcuda.so.1";
#[cfg(not(windows))]
const CUPTI_LIBRARY: &str = "libcupti.so";
#[cfg(not(windows))]
const HOST_LIBRARY: &str = "libnvperf_host.so";
#[cfg(not(windows))]
const TARGET_LIBRARY: &str = "libnvperf_target.so";
/// What the functions of the host library start with.
const HOST_PREFIX: &str = "NVPW_";

parameters!(Initialize {});

/// The loaded libraries. Their threads run on, so they stay loaded until the process ends.
pub struct Libraries {
    cupti: ManuallyDrop<Library>,
    host: ManuallyDrop<Library>,
}

impl Libraries {
    /// `folder` holds CUPTI if it is not the CUDA toolkit's own.
    pub fn load(folder: Option<&Path>) -> Result<Self, Error> {
        let folder = folder.map_or_else(
            || {
                let toolkit = env::var_os("CUDA_PATH").map_or_else(|| CUDA_FOLDER.into(), PathBuf::from);
                CUPTI_FOLDERS
                    .iter()
                    .map(|folder| toolkit.join(folder))
                    .find(|folder| folder.is_dir())
                    .unwrap_or(toolkit)
            },
            Path::to_owned,
        );
        let library = fs::read_dir(&folder)
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .find(|entry| entry.file_name().to_string_lossy().starts_with(CUPTI_LIBRARY))
                    .map(|entry| entry.path())
            })
            .ok_or_else(|| Error::NoCupti(folder.clone()))?;
        // SAFETY: NVIDIA's libraries may run their initialization here; `cuInit` has the declared signature.
        let libraries = unsafe {
            let cuda = Library::new(CUDA_LIBRARY)?;
            let status = cuda.get::<unsafe extern "C" fn(u32) -> i32>(b"cuInit")?(0);
            if status != 0 {
                return Err(Error::Cuda(status));
            }
            mem::forget(cuda);
            // CUPTI loads both by name, so they must be in the process already when its folder is not on the search path.
            let host = ManuallyDrop::new(Library::new(folder.join(HOST_LIBRARY))?);
            mem::forget(Library::new(folder.join(TARGET_LIBRARY))?);
            Self {
                cupti: ManuallyDrop::new(Library::new(library)?),
                host,
            }
        };
        libraries.call("cuptiProfilerInitialize", &mut Initialize::new())?;
        Ok(libraries)
    }

    pub fn call<T>(
        &self,
        name: &'static str,
        parameters: &mut T,
    ) -> Result<(), Error> {
        let is_host = name.starts_with(HOST_PREFIX);
        let library = if is_host {
            &self.host
        } else {
            &self.cupti
        };
        // SAFETY: Every function called here takes one pointer to its parameter structure, whose pointers are valid
        // during the call, and returns a status.
        let status = unsafe { library.get::<unsafe extern "C" fn(*mut T) -> i32>(name.as_bytes())?(parameters) };
        if status == 0 {
            return Ok(());
        }
        let reason = match status {
            17 | 25 if is_host => "the driver does not allow this user to read performance counters".to_owned(),
            20 if is_host => "another profiler uses the counters".to_owned(),
            _ if is_host => format!("error {status}"),
            _ => self.describe(status)?,
        };
        Err(Error::Nvidia {
            call: name,
            reason,
        })
    }

    fn describe(
        &self,
        status: i32,
    ) -> Result<String, Error> {
        let mut text = ptr::null();
        // SAFETY: The function has this signature and returns a string that lives as long as the library.
        unsafe {
            self.cupti.get::<unsafe extern "C" fn(i32, *mut *const c_char) -> i32>(b"cuptiGetResultString")?(
                status,
                &raw mut text,
            );
            Ok(if text.is_null() {
                format!("error {status}")
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            })
        }
    }
}
