use std::time::{Duration, Instant};

use serde::Serialize;

use crate::{
    accelerator::{
        Error,
        google::Tpu,
        qualcomm::Hexagon,
        stack::{Shape, Stack},
    },
    roofline::Number,
};

/// Timed calls per stack. The fastest one tells the rates, the median one what a call costs.
const CALLS: usize = 100;
/// Layers of a short and a long stack. Even, so that both return their input.
const LAYERS: [usize; 2] = [16, 48];

/// What a phone's neural accelerator can do, seen from the program that calls it.
#[derive(Debug, Clone, Serialize)]
pub struct AcceleratorLimits {
    pub name: &'static str,
    /// The vendor's library and its version.
    pub runtime: String,
    /// Time that a blocking call usually takes beyond its products.
    pub call_us: f64,
    /// Rate of reading 8-bit weights when every weight is used once.
    pub read_gbs: f64,
    pub products: Vec<ProductRate>,
}

/// How fast rows are multiplied by constant weights.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ProductRate {
    pub weights: Number,
    pub activations: Number,
    /// Multiplications, each with its addition, in 10^9 per second.
    pub gmacs: f64,
}

pub trait Accelerator: Sized {
    type Program<'a>: Program
    where
        Self: 'a;

    const NAME: &'static str;
    /// Weights and activations it multiplies. The first pair also measures the call and the reads.
    const PAIRS: &'static [(Number, Number)];
    /// Enough rows that reading the weights is not the limit.
    const PRODUCTS: Shape;
    /// So few rows that reading the weights is the limit.
    const READS: Shape;

    fn runtime(&self) -> String;
    fn load(
        &self,
        stack: &Stack,
    ) -> Result<Self::Program<'_>, Error>;
}

pub trait Program {
    /// Runs once and returns the time that the hardware worked, if the driver measures it.
    fn run(&mut self) -> Result<Option<Duration>, Error>;
    fn output(&self) -> Result<Vec<u8>, Error>;
}

impl AcceleratorLimits {
    pub fn measure() -> Result<Self, Error> {
        let hexagon = match Hexagon::open() {
            Err(Error::Library(error)) => error,
            hexagon => return Self::of(&hexagon?),
        };
        match Tpu::open() {
            Err(Error::Library(tpu)) => Err(Error::Missing {
                hexagon,
                tpu,
            }),
            tpu => Self::of(&tpu?),
        }
    }

    fn of<A: Accelerator>(accelerator: &A) -> Result<Self, Error> {
        let (weights, activations) = A::PAIRS[0];
        let reads = Line::fit(accelerator, A::READS, weights, activations)?;
        let products = A::PAIRS
            .iter()
            .map(|&(weights, activations)| {
                let line = Line::fit(accelerator, A::PRODUCTS, weights, activations)?;
                Ok(ProductRate {
                    weights,
                    activations,
                    gmacs: A::PRODUCTS.multiplications() as f64 / line.layer_seconds / 1e9,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self {
            name: A::NAME,
            runtime: accelerator.runtime(),
            call_us: reads.call_seconds * 1e6,
            read_gbs: A::READS.width.pow(2) as f64 / reads.layer_seconds / 1e9,
            products,
        })
    }
}

/// Time of a call: a constant and a part per layer.
struct Line {
    call_seconds: f64,
    layer_seconds: f64,
}

impl Line {
    fn fit<A: Accelerator>(
        accelerator: &A,
        shape: Shape,
        weights: Number,
        activations: Number,
    ) -> Result<Self, Error> {
        let [short, long] = LAYERS.map(|layers| Stack {
            shape,
            layers,
            weights,
            activations,
        });
        let short_times = Times::measure(accelerator, &short)?;
        let long_times = Times::measure(accelerator, &long)?;
        let layer_seconds = (long_times.fastest - short_times.fastest) / (long.layers - short.layers) as f64;
        if layer_seconds <= 0.0 {
            return Err(Error::Unstable(long));
        }
        Ok(Self {
            call_seconds: short_times.median_call - layer_seconds * short.layers as f64,
            layer_seconds,
        })
    }
}

struct Times {
    /// Of the hardware where the driver measures it, else of the call.
    fastest: f64,
    median_call: f64,
}

impl Times {
    fn measure<A: Accelerator>(
        accelerator: &A,
        stack: &Stack,
    ) -> Result<Self, Error> {
        let mut products = accelerator.load(stack)?;
        let mut calls = Vec::with_capacity(CALLS);
        let mut fastest = Duration::MAX;
        for _ in 0..CALLS {
            let start = Instant::now();
            let hardware = products.run()?;
            let call = start.elapsed();
            calls.push(call);
            fastest = fastest.min(hardware.unwrap_or(call));
        }
        stack.check(&products.output()?)?;
        calls.sort_unstable();
        Ok(Self {
            fastest: fastest.as_secs_f64(),
            median_call: calls[CALLS / 2].as_secs_f64(),
        })
    }
}
