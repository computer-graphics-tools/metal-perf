use std::{
    ffi::{CStr, CString, c_void},
    ptr::{null, null_mut},
    time::Duration,
};

use crate::{
    accelerator::{
        Error,
        limits::Program,
        qualcomm::{
            hexagon::Hexagon,
            interface::{
                Handle, NarrowOutputScales, Node, OutputScales, SCALE_DEFINED, SCALE_NARROW_OUTPUTS, SCALE_OUTPUTS,
                SCALE_TENSOR, SCALE_UNDEFINED, Scale, ScaleValue, StepOffset, TENSOR_CONSTANT, TENSOR_INPUT,
                TENSOR_INTERNAL, TENSOR_OUTPUT, TYPE_FP16, TYPE_INT8, TYPE_INT16, Tensor,
            },
        },
        stack::Stack,
    },
    roofline::Number,
};

/// A compiled stack on the Hexagon, with its input and output.
pub struct Products<'a> {
    hexagon: &'a Hexagon,
    context: Handle,
    graph: Handle,
    input: Tensor,
    output: Tensor,
    input_bytes: Vec<u8>,
    output_bytes: Vec<u8>,
    _dimensions: Box<[u32; 2]>,
    _names: [CString; 2],
}

impl<'a> Products<'a> {
    pub fn new(
        hexagon: &'a Hexagon,
        stack: &Stack,
    ) -> Result<Self, Error> {
        assert_eq!(stack.shape.window, 1, "the graph has matrix products only");
        let mut context = null_mut();
        // SAFETY: both handles are alive and the configuration may be null.
        Error::check("creating a context", unsafe {
            (hexagon.functions.create_context)(hexagon.backend, hexagon.device, null(), &mut context)
        })?;
        let bytes = stack.shape.rows * stack.shape.width * stack.activation_bytes();
        let dimensions = Box::new([stack.shape.rows as u32, stack.shape.width as u32]);
        let names = [c"input".to_owned(), c"output".to_owned()];
        let activation = |name: &CStr, kind| Tensor {
            version: 1,
            id: 0,
            name: name.as_ptr(),
            kind,
            format: 0,
            number: match stack.activations {
                Number::Int8 => TYPE_INT8,
                Number::Int16 => TYPE_INT16,
                _ => TYPE_FP16,
            },
            scale: activation_scale(stack),
            rank: 2,
            dimensions: dimensions.as_ptr(),
            memory: 0,
            data: null_mut(),
            bytes: 0,
            later_versions: [0; 3],
        };
        let mut products = Self {
            hexagon,
            context,
            graph: null_mut(),
            input: activation(&names[0], TENSOR_INPUT),
            output: activation(&names[1], TENSOR_OUTPUT),
            input_bytes: stack.input(),
            output_bytes: vec![0; bytes],
            _dimensions: dimensions,
            _names: names,
        };
        products.compile(stack)?;
        // The accelerator got the tensors without data; a call says where their bytes are.
        products.input.data = products.input_bytes.as_mut_ptr().cast();
        products.output.data = products.output_bytes.as_mut_ptr().cast();
        products.input.bytes = bytes as u64;
        products.output.bytes = bytes as u64;
        Ok(products)
    }

    fn compile(
        &mut self,
        stack: &Stack,
    ) -> Result<(), Error> {
        let functions = &self.hexagon.functions;
        // SAFETY: the context is alive and the options may be null.
        Error::check("creating a graph", unsafe {
            (functions.create_graph)(self.context, c"products".as_ptr(), null(), &mut self.graph)
        })?;
        // SAFETY: the library fills in the tensor's id and copies what the tensor points to.
        let create = |tensor: &mut Tensor| {
            Error::check("creating a tensor", unsafe { (functions.create_tensor)(self.graph, tensor) })
        };
        create(&mut self.input)?;
        create(&mut self.output)?;

        let width = stack.shape.width;
        let scales = vec![
            StepOffset {
                step: stack.weight_step(),
                offset: 0
            };
            width
        ];
        let steps = vec![stack.weight_step(); width];
        let offsets = vec![0; width];
        let weight_scale = if stack.weights == Number::Int4 {
            Scale {
                defined: SCALE_DEFINED,
                kind: SCALE_NARROW_OUTPUTS,
                value: ScaleValue {
                    narrow_outputs: NarrowOutputScales {
                        bits: 4,
                        axis: 0,
                        count: width as u32,
                        steps: steps.as_ptr(),
                        offsets: offsets.as_ptr(),
                    },
                },
            }
        } else {
            Scale {
                defined: SCALE_DEFINED,
                kind: SCALE_OUTPUTS,
                value: ScaleValue {
                    outputs: OutputScales {
                        axis: 0,
                        count: width as u32,
                        scales: scales.as_ptr(),
                    },
                },
            }
        };
        let weight_dimensions = [width as u32; 2];
        let mut current = self.input;
        for layer in 0..stack.layers {
            let mut weight_values = stack.weights(layer);
            let names = ["weights", "sums"].map(|part| format!("{part}_{layer}\0"));
            let mut weights = Tensor {
                name: names[0].as_ptr().cast(),
                kind: TENSOR_CONSTANT,
                number: TYPE_INT8,
                scale: weight_scale,
                dimensions: weight_dimensions.as_ptr(),
                data: weight_values.as_mut_ptr().cast(),
                bytes: weight_values.len() as u64,
                ..self.input
            };
            create(&mut weights)?;
            let next = if layer + 1 == stack.layers {
                self.output
            } else {
                let mut sums = Tensor {
                    name: names[1].as_ptr().cast(),
                    kind: TENSOR_INTERNAL,
                    ..self.input
                };
                create(&mut sums)?;
                sums
            };
            let inputs = [current, weights];
            let node = Node {
                version: 1,
                name: names[1].as_ptr().cast(),
                package: c"qti.aisw".as_ptr(),
                operation: c"FullyConnected".as_ptr(),
                parameter_count: 0,
                parameters: null::<c_void>(),
                input_count: 2,
                inputs: inputs.as_ptr(),
                output_count: 1,
                outputs: &next,
            };
            // SAFETY: the graph exists, its tensors too, and the library copies the node.
            Error::check("adding a product", unsafe { (functions.add_node)(self.graph, node) })?;
            current = next;
        }
        // SAFETY: the graph is complete; profiling and signals are optional.
        Error::check("compiling the graph", unsafe { (functions.finalize)(self.graph, null_mut(), null_mut()) })
    }
}

impl Program for Products<'_> {
    fn run(&mut self) -> Result<Option<Duration>, Error> {
        // SAFETY: the graph is compiled, and both tensors point to buffers of their size in this value.
        Error::check("running the products", unsafe {
            (self.hexagon.functions.execute)(self.graph, &self.input, 1, &mut self.output, 1, null_mut(), null_mut())
        })?;
        Ok(None)
    }

    fn output(&self) -> Result<Vec<u8>, Error> {
        Ok(self.output_bytes.clone())
    }
}

fn activation_scale(stack: &Stack) -> Scale {
    match stack.activation_step() {
        Some(step) => Scale {
            defined: SCALE_DEFINED,
            kind: SCALE_TENSOR,
            value: ScaleValue {
                tensor: StepOffset {
                    step,
                    offset: 0,
                },
            },
        },
        None => Scale {
            defined: SCALE_UNDEFINED,
            kind: SCALE_UNDEFINED,
            value: ScaleValue {
                none: [0; 4],
            },
        },
    }
}

impl Drop for Products<'_> {
    fn drop(&mut self) {
        // SAFETY: the context owns the graph and its tensors, and nothing runs any more.
        unsafe { (self.hexagon.functions.free_context)(self.context, null_mut()) };
    }
}
