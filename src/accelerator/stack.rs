use crate::{accelerator::Error, roofline::Number};

/// Mean difference from the input, whose values are 0.125 away from zero on average.
const TOLERANCE: f64 = 0.03;

/// Rows that a layer multiplies by a square matrix of weights.
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    /// A square number where a layer is a convolution, whose picture has this many pixels.
    pub rows: usize,
    /// Rows and columns of the weights. A power of two, so that a Hadamard matrix of this size exists.
    pub width: usize,
    /// Side of the convolution window, 1 for a plain matrix product. Only its center has weights other than zero.
    pub window: usize,
}

impl Shape {
    pub fn multiplications(&self) -> usize {
        self.rows * (self.width * self.window).pow(2)
    }
}

/// Matrix products one after another, each with its own constant weights.
///
/// Every second layer undoes the one before it, so that the last one returns the input: the weights are a Hadamard matrix,
/// with random signs per column in even layers and per row in odd ones.
#[derive(Debug, Clone, Copy)]
pub struct Stack {
    pub shape: Shape,
    pub layers: usize,
    pub weights: Number,
    pub activations: Number,
}

impl Stack {
    /// Weights of a layer by output, then input. 4-bit ones also take a byte each.
    pub fn weights(
        &self,
        layer: usize,
    ) -> Vec<i8> {
        let width = self.shape.width;
        let largest = self.largest_weight();
        let sign = |index: usize| random(index + layer / 2 * width) & 1;
        (0..width * width)
            .map(|position| {
                let (output, input) = (position / width, position % width);
                let flipped = sign(if layer.is_multiple_of(2) {
                    input
                } else {
                    output
                });
                if (u64::from((output & input).count_ones()) + flipped) & 1 == 0 {
                    largest
                } else {
                    -largest
                }
            })
            .collect()
    }

    /// Value of a weight of one.
    pub fn weight_step(&self) -> f32 {
        1.0 / ((self.shape.width as f32).sqrt() * f32::from(self.largest_weight()))
    }

    fn largest_weight(&self) -> i8 {
        if self.weights == Number::Int4 {
            7
        } else {
            127
        }
    }

    /// Value of an integer activation of one, `None` for floating point.
    pub fn activation_step(&self) -> Option<f32> {
        match self.activations {
            Number::Int8 => Some(1.0 / 128.0),
            Number::Int16 => Some(1.0 / 32768.0),
            _ => None,
        }
    }

    pub fn input(&self) -> Vec<u8> {
        self.values().flat_map(|value| self.encode(value)).collect()
    }

    pub fn check(
        &self,
        output: &[u8],
    ) -> Result<(), Error> {
        let size = self.activation_bytes();
        let differences = output.chunks_exact(size).zip(self.values()).map(|(bytes, value)| {
            let result = match (bytes, self.activation_step()) {
                ([byte], Some(step)) => f32::from(*byte as i8) * step,
                ([low, high], Some(step)) => f32::from(i16::from_le_bytes([*low, *high])) * step,
                ([low, high], None) => half_to_float(u16::from_le_bytes([*low, *high])),
                ([a, b, c, d], None) => f32::from_le_bytes([*a, *b, *c, *d]),
                _ => f32::NAN,
            };
            f64::from((result - value).abs())
        });
        let mean_error = differences.sum::<f64>() / (self.shape.rows * self.shape.width) as f64;
        if mean_error < TOLERANCE {
            Ok(())
        } else {
            Err(Error::WrongResult {
                stack: *self,
                mean_error,
            })
        }
    }

    pub fn activation_bytes(&self) -> usize {
        self.encode(0.0).len()
    }

    /// Multiples of 1/512 in ±0.25, exact in every floating-point format.
    fn values(&self) -> impl Iterator<Item = f32> {
        (0..self.shape.rows * self.shape.width).map(|index| (random(index) % 257) as f32 / 512.0 - 0.25)
    }

    fn encode(
        &self,
        value: f32,
    ) -> Vec<u8> {
        match (self.activations, self.activation_step()) {
            (Number::Int8, Some(step)) => ((value / step).round() as i8).to_le_bytes().to_vec(),
            (Number::Int16, Some(step)) => ((value / step).round() as i16).to_le_bytes().to_vec(),
            (Number::Fp16, _) => float_to_half(value).to_le_bytes().to_vec(),
            _ => value.to_le_bytes().to_vec(),
        }
    }
}

/// SplitMix64.
fn random(index: usize) -> u64 {
    let mut state = (index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    state ^ (state >> 31)
}

/// Exact for zero and for the normal values that [`Stack::values`] makes.
fn float_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = (bits >> 16) as u16 & 0x8000;
    if value == 0.0 {
        sign
    } else {
        sign | (((bits & 0x7FFF_FFFF) - (112 << 23)) >> 13) as u16
    }
}

fn half_to_float(half: u16) -> f32 {
    let magnitude = u32::from(half & 0x7FFF) << 13;
    // Moving the exponent by a product also handles values that are subnormal in 16 bits.
    f32::from_bits(magnitude | u32::from(half & 0x8000) << 16) * f32::from_bits((127 + 112) << 23)
}
