use std::{
    ffi::{CStr, c_char},
    ptr::null_mut,
    slice,
};

use crate::accelerator::{
    Error,
    google::{model::model, tpu::Tpu},
    stack::Stack,
};

/// Field 2 is the version of TensorFlow whose model format the compiler reads.
const COMPILER_OPTIONS: &[u8] = b"\x12\x052.4.0";

/// What the phone's compiler service made of a stack. The driver reads it when it needs it, so it must outlive the program.
pub struct Code<'a> {
    tpu: &'a Tpu,
    programs: *mut *mut c_char,
    sizes: *mut usize,
    count: usize,
}

impl<'a> Code<'a> {
    pub fn compile(
        tpu: &'a Tpu,
        stack: &Stack,
    ) -> Result<Self, Error> {
        let model = model(stack);
        let mut code = Self {
            tpu,
            programs: null_mut(),
            sizes: null_mut(),
            count: 0,
        };
        let mut message = null_mut();
        // SAFETY: the model and the options live until the call returns, and the message is copied before it is freed.
        let (status, message) = unsafe {
            let status = (tpu.interface.compile)(
                tpu.compiler,
                model.as_ptr(),
                model.len(),
                COMPILER_OPTIONS.as_ptr(),
                COMPILER_OPTIONS.len(),
                &mut code.programs,
                &mut code.sizes,
                &mut code.count,
                &mut message,
            );
            if message.is_null() {
                (status, String::new())
            } else {
                let text = CStr::from_ptr(message).to_string_lossy().into_owned();
                (tpu.interface.free_message)(tpu.compiler, message);
                (status, text)
            }
        };
        if status == 0 && code.count == 1 {
            Ok(code)
        } else {
            Err(Error::Compile {
                stack: *stack,
                status,
                message,
            })
        }
    }

    pub fn bytes(&self) -> &[c_char] {
        // SAFETY: `compile` only returns a value that holds one program, with its size.
        unsafe { slice::from_raw_parts(*self.programs, *self.sizes) }
    }
}

impl Drop for Code<'_> {
    fn drop(&mut self) {
        if !self.programs.is_null() {
            // SAFETY: the compiler made these arrays and still exists.
            unsafe {
                (self.tpu.interface.free_code)(self.tpu.compiler, self.programs, self.sizes, self.count);
            }
        }
    }
}
