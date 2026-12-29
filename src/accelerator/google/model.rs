use crate::{
    accelerator::{
        google::flatbuffer::Flatbuffer,
        stack::{Shape, Stack},
    },
    roofline::Number,
};

const REFERENCE: Option<u32> = Some(0);

const SCHEMA_VERSION: u32 = 3;
const CONVOLUTION: u32 = 3;
const CONVOLUTION_VERSION: u32 = 3;
const CONVOLUTION_OPTIONS: u32 = 1;
const NO_BIAS: u32 = u32::MAX;

const TYPE_FP32: u32 = 0;
const TYPE_INT16: u32 = 7;
const TYPE_INT8: u32 = 9;

/// The stack as a TensorFlow Lite model, which is what the compiler reads. Tensor 0 is the input, layer `l` has the weights
/// `2l + 1` and the output `2l + 2`. Buffer 0 is empty, as the format demands, and buffer `l + 1` holds the weights.
pub fn model(stack: &Stack) -> Vec<u8> {
    let mut file = Flatbuffer::new(b"TFL3");
    let model = file.table(&[Some(SCHEMA_VERSION), REFERENCE, REFERENCE, None, REFERENCE]);

    let operations = file.references(1);
    file.link(model, 1, operations);
    let operation = file.table(&[Some(CONVOLUTION), None, Some(CONVOLUTION_VERSION), Some(CONVOLUTION)]);
    file.link(operations, 0, operation);

    let graphs = file.references(1);
    file.link(model, 2, graphs);
    let graph = file.table(&[REFERENCE; 4]);
    file.link(graphs, 0, graph);
    let tensors = file.references(2 * stack.layers + 1);
    file.link(graph, 0, tensors);
    for (field, tensor) in [(1, 0), (2, 2 * stack.layers as u32)] {
        let list = file.words([tensor].into_iter());
        file.link(graph, field, list);
    }
    let nodes = file.references(stack.layers);
    file.link(graph, 3, nodes);

    let number = match stack.activations {
        Number::Int8 => TYPE_INT8,
        Number::Int16 => TYPE_INT16,
        _ => TYPE_FP32,
    };
    let Shape {
        rows,
        width,
        window,
    } = stack.shape;
    let side = rows.isqrt();
    for layer in 0..=stack.layers {
        tensor(&mut file, tensors, 2 * layer, [1, side, side, width], number, 0, stack.activation_step().as_slice());
    }
    let weight_steps = vec![stack.weight_step(); width];
    for layer in 0..stack.layers {
        tensor(&mut file, tensors, 2 * layer + 1, [width, window, window, width], TYPE_INT8, layer + 1, &weight_steps);
        let node = file.table(&[None, REFERENCE, REFERENCE, Some(CONVOLUTION_OPTIONS), REFERENCE]);
        file.link(nodes, layer, node);
        let first = 2 * layer as u32;
        let inputs = file.words([first, first + 1, NO_BIAS].into_iter());
        file.link(node, 1, inputs);
        let outputs = file.words([first + 2].into_iter());
        file.link(node, 2, outputs);
        let strides = file.table(&[None, Some(1), Some(1)]);
        file.link(node, 4, strides);
    }

    let buffers = file.references(stack.layers + 1);
    file.link(model, 4, buffers);
    let empty = file.table(&[]);
    file.link(buffers, 0, empty);
    for layer in 0..stack.layers {
        let buffer = file.table(&[REFERENCE]);
        file.link(buffers, layer + 1, buffer);
        let mut weights = vec![0; width * window * window * width];
        for (output, values) in stack.weights(layer).chunks_exact(width).enumerate() {
            let center = (output * window * window + window * window / 2) * width;
            for (weight, value) in weights[center..].iter_mut().zip(values) {
                *weight = value.cast_unsigned();
            }
        }
        let bytes = file.bytes(weights.len(), &weights);
        file.link(buffer, 0, bytes);
    }
    file.finish(model)
}

/// `steps` is empty for floating point, one step for the tensor or one per output.
fn tensor(
    file: &mut Flatbuffer,
    tensors: usize,
    index: usize,
    shape: [usize; 4],
    number: u32,
    buffer: usize,
    steps: &[f32],
) {
    let quantized = !steps.is_empty();
    let tensor = file.table(&[REFERENCE, Some(number), Some(buffer as u32), REFERENCE, quantized.then_some(0)]);
    file.link(tensors, index, tensor);
    let shape = file.words(shape.map(|size| size as u32).into_iter());
    file.link(tensor, 0, shape);
    let name = format!("t{index}");
    let text = file.bytes(name.len(), format!("{name}\0").as_bytes());
    file.link(tensor, 3, text);
    if quantized {
        let quantization = file.table(&[None, None, REFERENCE, REFERENCE]);
        file.link(tensor, 4, quantization);
        let scales = file.words(steps.iter().map(|step| step.to_bits()));
        file.link(quantization, 2, scales);
        let zero_points = file.bytes(steps.len(), &vec![0; size_of::<i64>() * steps.len()]);
        file.link(quantization, 3, zero_points);
    }
}
