use std::{
    ffi::CStr,
    ptr::{null, null_mut},
    time::Duration,
};

use crate::accelerator::{
    Error,
    google::{
        code::Code,
        hardware_buffer::HardwareBuffer,
        interface::{ACCELERATOR_NODE, HARDWARE_BUFFER, Handle, METRICS_SUMMARY, MODEL, Metrics, TENSOR_EDGE},
        tpu::{Tpu, check},
    },
    limits::Program,
    stack::Stack,
};

const NODE: &CStr = c"products";
const INPUT: &CStr = c"input";
const OUTPUT: &CStr = c"output";
const HARDWARE_TIME: &CStr = c"hardware_execution_time_us";

/// A compiled stack on the TPU, with its input and output.
pub struct Products<'a> {
    tpu: &'a Tpu,
    code: u64,
    _bytes: Code<'a>,
    graph: Handle,
    invocation: Handle,
    /// Name, memory and the driver's number of the input and the output.
    buffers: Vec<(&'static CStr, HardwareBuffer, u64)>,
}

impl<'a> Products<'a> {
    pub fn new(
        tpu: &'a Tpu,
        stack: &Stack,
    ) -> Result<Self, Error> {
        let interface = &tpu.interface;
        let bytes = Code::compile(tpu, stack)?;
        let mut code = 0;
        // SAFETY: the bytes live in the value that also owns the code.
        check("loading the code", unsafe {
            (interface.load_code)(tpu.context, MODEL, bytes.bytes().as_ptr(), bytes.bytes().len(), &mut code)
        })?;
        let mut products = Self {
            tpu,
            code,
            _bytes: bytes,
            graph: null_mut(),
            invocation: null_mut(),
            buffers: Vec::new(),
        };
        // SAFETY: every handle comes from an earlier call, and every name is a C string that lives forever.
        unsafe {
            let graph = (interface.create_graph)(tpu.context);
            products.graph = graph;
            check(
                "asking for the highest clocks",
                (interface.annotate_graph)(graph, c"edgetpu_performance_mode".as_ptr(), c"5".as_ptr()),
            )?;
            check("adding the node", (interface.add_node)(graph, NODE.as_ptr(), ACCELERATOR_NODE))?;
            check("assigning the code", (interface.assign_code)(graph, NODE.as_ptr(), products.code, c"".as_ptr()))?;
            for (name, connect, expose) in [
                (INPUT, interface.connect_input, interface.set_input),
                (OUTPUT, interface.connect_output, interface.set_output),
            ] {
                check("adding a tensor", (interface.add_edge)(graph, name.as_ptr(), TENSOR_EDGE))?;
                check("connecting a tensor", connect(graph, NODE.as_ptr(), name.as_ptr()))?;
                check("exposing a tensor", expose(graph, name.as_ptr()))?;
            }
            products.invocation = (interface.create_invocation)(graph, tpu.context);
            let input = stack.input();
            for name in [INPUT, OUTPUT] {
                let memory = HardwareBuffer::new(input.len())?;
                let mut number = 0;
                check(
                    "registering a buffer",
                    (interface.register_buffer)(tpu.context, HARDWARE_BUFFER, memory.buffer, input.len(), &mut number),
                )?;
                products.buffers.push((name, memory, number));
                check(
                    "attaching a buffer",
                    (interface.attach_buffer)(products.invocation, tpu.context, name.as_ptr(), number),
                )?;
            }
            products.buffers[0].1.map(|bytes| bytes.copy_from_slice(&input))?;
        }
        Ok(products)
    }
}

impl Program for Products<'_> {
    fn run(&mut self) -> Result<Option<Duration>, Error> {
        let interface = &self.tpu.interface;
        let mut metrics = Metrics {
            version: 0,
            count: 0,
            names: null(),
            values: null(),
        };
        // SAFETY: the invocation has its code and both buffers, and the metrics are read before the next call replaces them.
        unsafe {
            check("starting the clock", (interface.start_metrics)(self.invocation, METRICS_SUMMARY))?;
            check("preparing the products", (interface.prepare)(self.invocation, false))?;
            check("starting the products", (interface.invoke)(self.invocation))?;
            check("waiting for the products", (interface.wait)(self.invocation))?;
            check("reading the clock", (interface.stop_metrics)(self.invocation, &mut metrics))?;
            Ok((0..metrics.count as usize)
                .find(|&index| CStr::from_ptr(*metrics.names.add(index)) == HARDWARE_TIME)
                .map(|index| Duration::from_micros(*metrics.values.add(index) as u64)))
        }
    }

    fn output(&self) -> Result<Vec<u8>, Error> {
        self.buffers[1].1.map(|bytes| bytes.to_vec())
    }
}

impl Drop for Products<'_> {
    fn drop(&mut self) {
        let interface = &self.tpu.interface;
        let context = self.tpu.context;
        // SAFETY: nothing runs any more, and each part is freed before what it needs. Null handles were never created.
        unsafe {
            for (name, _, number) in &self.buffers {
                (interface.detach_buffer)(self.invocation, context, name.as_ptr(), *number);
                (interface.unregister_buffer)(context, *number);
            }
            if !self.invocation.is_null() {
                (interface.free_invocation)(self.graph, self.invocation);
            }
            if !self.graph.is_null() {
                (interface.free_graph)(self.graph);
            }
            (interface.unload_code)(context, self.code);
        }
    }
}
