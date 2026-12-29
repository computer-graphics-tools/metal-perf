use std::{
    ffi::CStr,
    mem::forget,
    ptr::{null, null_mut},
};

use libloading::Library;

use crate::{
    accelerator::{
        Error,
        limits::Accelerator,
        qualcomm::{
            interface::{
                Functions, GetProviders, Handle, Infrastructure, LARGEST_VOLTAGE, POWER_CALL_LATENCY, POWER_CLOCKS,
                POWER_MODE_PERFORMANCE, POWER_POLLING_TIME, PowerOption,
            },
            products::Products,
        },
        stack::{Shape, Stack},
    },
    roofline::Number,
};

const LIBRARY: &str = "libQnnHtp.so";
/// Polling for longer than this is not allowed.
const POLLING_US: u32 = 9999;
const LATENCY_US: u32 = 100;
const SLEEP_LATENCY_US: u32 = 40;

/// The Hexagon accelerator with its clocks held at their highest.
pub struct Hexagon {
    pub functions: Functions,
    pub backend: Handle,
    pub device: Handle,
    infrastructure: Infrastructure,
    vote: u32,
}

impl Hexagon {
    pub fn open() -> Result<Self, Error> {
        // SAFETY: The library is part of the system.
        let library = unsafe { Library::new(LIBRARY) }?;
        let mut providers = null();
        let mut count = 0;
        // SAFETY: the library exports this function to list its providers, which live as long as the library.
        let functions = unsafe {
            let list: GetProviders = *library.get(b"QnnInterface_getProviders")?;
            Error::check("listing the providers", list(&mut providers, &mut count))?;
            (**providers).functions
        };
        // Its threads outlive the calls, so it has to stay loaded.
        forget(library);
        let mut backend = null_mut();
        let mut device = null_mut();
        let mut infrastructure = null();
        let mut vote = 0;
        // SAFETY: every call takes handles that an earlier one created, and pointers to live variables.
        unsafe {
            Error::check("creating the backend", (functions.create_backend)(null_mut(), null(), &mut backend))?;
            Error::check("creating the device", (functions.create_device)(null_mut(), null(), &mut device))?;
            Error::check("finding the power manager", (functions.infrastructure)(&mut infrastructure))?;
            Error::check("asking for a power vote", ((*infrastructure).create_vote)(0, 0, &mut vote))?;
        }
        let hexagon = Self {
            functions,
            backend,
            device,
            // SAFETY: the call above succeeded, so this points to the library's table.
            infrastructure: unsafe { *infrastructure },
            vote,
        };
        hexagon.raise_clocks()?;
        Ok(hexagon)
    }

    fn raise_clocks(&self) -> Result<(), Error> {
        let top = [LARGEST_VOLTAGE; 3];
        let mut clocks = [self.vote, 1, 0, POWER_MODE_PERFORMANCE, 1, SLEEP_LATENCY_US, 1, 1, 1, 0, 0, 0, 1, 0, 0, 0];
        clocks[9..12].copy_from_slice(&top);
        clocks[13..16].copy_from_slice(&top);
        let single = |option, value| {
            let mut words = [0; 16];
            words[0] = value;
            PowerOption {
                option,
                words,
            }
        };
        let options = [
            PowerOption {
                option: POWER_CLOCKS,
                words: clocks,
            },
            single(POWER_CALL_LATENCY, LATENCY_US),
            single(POWER_POLLING_TIME, POLLING_US),
        ];
        let list = [&raw const options[0], &raw const options[1], &raw const options[2], null()];
        // SAFETY: the list ends with null and its options live until the call returns.
        Error::check("voting for the highest clocks", unsafe { (self.infrastructure.vote)(self.vote, list.as_ptr()) })
    }
}

impl Accelerator for Hexagon {
    type Program<'a> = Products<'a>;

    const NAME: &'static str = "Hexagon";
    const PAIRS: &'static [(Number, Number)] = &[
        (Number::Int8, Number::Int8),
        (Number::Int4, Number::Int8),
        (Number::Int8, Number::Int16),
        (Number::Int4, Number::Int16),
        (Number::Int8, Number::Fp16),
    ];
    const PRODUCTS: Shape = Shape {
        rows: 1024,
        width: 1024,
        window: 1,
    };
    const READS: Shape = Shape {
        rows: 1,
        ..Self::PRODUCTS
    };

    fn runtime(&self) -> String {
        let mut id = null();
        // SAFETY: on success the library points `id` to a string that it owns.
        unsafe {
            if (self.functions.build_id)(&mut id) == 0 && !id.is_null() {
                format!("{LIBRARY} {}", CStr::from_ptr(id).to_string_lossy())
            } else {
                LIBRARY.to_owned()
            }
        }
    }

    fn load(
        &self,
        stack: &Stack,
    ) -> Result<Products<'_>, Error> {
        Products::new(self, stack)
    }
}

impl Drop for Hexagon {
    fn drop(&mut self) {
        // SAFETY: no program outlives this value, so nothing uses the handles any more.
        unsafe {
            (self.infrastructure.free_vote)(self.vote);
            (self.functions.free_device)(self.device);
            (self.functions.free_backend)(self.backend);
        }
    }
}
