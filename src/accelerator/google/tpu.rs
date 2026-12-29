use std::{
    ffi::{CStr, c_int},
    mem::forget,
    ptr::null_mut,
};

use libloading::Library;

use crate::{
    accelerator::{
        Error,
        google::{
            interface::{Handle, Interface},
            products::Products,
        },
        limits::Accelerator,
        stack::{Shape, Stack},
    },
    roofline::Number,
};

const LIBRARY: &str = "libedgetpu_litert.so";

/// The TPU of Google Tensor chips.
pub struct Tpu {
    pub interface: Interface,
    pub compiler: Handle,
    pub context: Handle,
}

impl Tpu {
    pub fn open() -> Result<Self, Error> {
        // SAFETY: The library is part of the system.
        let library = unsafe { Library::new(LIBRARY) }?;
        let interface = Interface::new(&library)?;
        // Its threads outlive the calls, so it has to stay loaded.
        forget(library);
        let mut tpu = Self {
            interface,
            compiler: null_mut(),
            context: null_mut(),
        };
        // SAFETY: the arguments are live variables, C strings and handles that these calls created.
        unsafe {
            check("creating the compiler", (tpu.interface.create_compiler)(&mut tpu.compiler))?;
            check("starting the driver", (tpu.interface.initialize)())?;
            tpu.context = (tpu.interface.create_context)();
            // Programs from the phone's own compiler only run through this driver.
            check(
                "choosing the driver",
                (tpu.interface.set_attribute)(tpu.context, c"edgetpu_use_tpu_tachyon".as_ptr(), c"1".as_ptr()),
            )?;
        }
        Ok(tpu)
    }
}

pub fn check(
    call: &'static str,
    code: c_int,
) -> Result<(), Error> {
    Error::check(call, u64::from(code.cast_unsigned()))
}

impl Accelerator for Tpu {
    type Program<'a> = Products<'a>;

    const NAME: &'static str = "TPU";
    const PAIRS: &'static [(Number, Number)] =
        &[(Number::Int8, Number::Int8), (Number::Int8, Number::Int16), (Number::Int8, Number::Fp32)];
    /// Fully connected layers reach a fifteenth of this rate. With 512 rows of 1,024 they also made the compiler, a system
    /// service, take all 16 GB of a Pixel 10 Pro XL, and the phone restarted.
    const PRODUCTS: Shape = Shape {
        rows: 1024,
        width: 128,
        window: 3,
    };
    /// The compiler crashes on a single row.
    const READS: Shape = Shape {
        rows: 16,
        width: 1024,
        window: 1,
    };

    fn runtime(&self) -> String {
        // SAFETY: the library returns a string that it owns.
        let version = unsafe { CStr::from_ptr((self.interface.version)()) };
        format!("{LIBRARY} {}", version.to_string_lossy())
    }

    fn load(
        &self,
        stack: &Stack,
    ) -> Result<Products<'_>, Error> {
        Products::new(self, stack)
    }
}

impl Drop for Tpu {
    fn drop(&mut self) {
        // SAFETY: no program outlives this value, and null means that opening failed before the handle existed.
        unsafe {
            if !self.context.is_null() {
                (self.interface.free_context)(self.context);
            }
            if !self.compiler.is_null() {
                (self.interface.free_compiler)(self.compiler);
            }
        }
    }
}
