use serde::Serialize;

use crate::{
    cli::{
        canvas::{Canvas, Ink, Paint},
        output::significant,
    },
    roofline::{Bound, ChipLimits, KernelLimit, Number, Precision, Staging},
};

/// Rows and columns of the plot inside the picture.
const TOP: usize = 4;
const HEIGHT: usize = 13;
const LEFT: usize = 8;
const WIDTH: usize = 70;
const BOTTOM: usize = TOP + HEIGHT - 1;
/// Least part of the width right of the ridge, for its label.
const COMPUTE_SHARE: f64 = 0.22;

/// What `metal-perf roofline` tells.
#[derive(Serialize)]
pub struct RooflineReport {
    pub chip: ChipLimits,
    pub kernel: Option<KernelLimit>,
    /// Share of the limit that the measured time reaches.
    pub achieved_pct: Option<f64>,
    /// Why the ceilings may be too low, such as other work on the GPU. Empty on an idle, cool machine, `None` where the
    /// system does not tell.
    pub disturbances: Option<Vec<String>>,
}

/// The plotted part of both logarithmic axes, in powers of two.
struct Axes {
    ratios: (f64, f64),
    rates: (f64, f64),
}

impl Axes {
    fn column(
        &self,
        ratio: f64,
    ) -> usize {
        let (first, last) = self.ratios;
        ((ratio.log2() - first) / (last - first) * (WIDTH - 1) as f64).round() as usize
    }

    /// Height of `rate` in eighths of a row, at most that of the plot.
    fn eighths(
        &self,
        rate: f64,
    ) -> usize {
        let (lowest, highest) = self.rates;
        let share = (rate.log2() - lowest) / (highest - lowest);
        ((share * (8 * HEIGHT) as f64).round() as usize).min(8 * HEIGHT)
    }

    fn row(
        &self,
        rate: f64,
    ) -> usize {
        BOTTOM - self.eighths(rate).saturating_sub(1) / 8
    }
}

impl RooflineReport {
    pub fn print(
        &self,
        precision: Precision,
    ) {
        if Canvas::fits_output() {
            self.draw(precision).print();
        } else {
            self.print_text();
        }
    }

    fn print_text(&self) {
        let chip = &self.chip;
        println!("device {}", chip.device);
        println!("compute:  {:.0} GFLOP/s fp32, {:.0} GFLOP/s fp16", chip.fp32_gflops, chip.fp16_gflops);
        println!("memory:   {:.1} GB/s read, {:.1} GB/s copy", chip.read_gbs, chip.copy_gbs);
        for rate in &chip.matrix {
            println!("matrix:   {:.0} GMAC/s {:?} to {:?}", rate.gmacs, rate.inputs, rate.sums);
        }
        for kinds in chip.staging.chunk_by(|a, b| a.values == b.values) {
            let ratios: Vec<_> =
                kinds.iter().map(|staging| format!("{:.2} at {}", staging.time_ratio, staging.reads)).collect();
            println!(
                "staging:  {:?} data read through a copy in threadgroup memory takes this share of the direct time: {} reads per value",
                kinds[0].values,
                ratios.join(", ")
            );
        }
        println!(
            "balance:  {:.1} FLOP/byte fp32, {:.1} fp16; kernels below it are limited by memory",
            chip.fp32_gflops / chip.read_gbs,
            chip.fp16_gflops / chip.read_gbs
        );
        if let Some(kernel) = &self.kernel {
            println!(
                "kernel:   {:.2} FLOP/byte, limited by {}: at most {:.0} GFLOP/s, at least {:.3} ms",
                kernel.flops_per_byte,
                match kernel.bound {
                    Bound::Compute => "arithmetic",
                    Bound::Memory => "memory",
                },
                kernel.attainable_gflops,
                kernel.fastest_ms
            );
        }
        for disturbance in self.disturbances.iter().flatten() {
            println!("warning:  the ceilings may be too low: {disturbance}");
        }
        if let Some(achieved) = self.achieved_pct {
            println!("achieved: {achieved:.1}% of the limit");
        }
    }

    /// The roofline of `precision`, with the kernel below it.
    fn draw(
        &self,
        precision: Precision,
    ) -> Canvas {
        let chip = &self.chip;
        let notes = self.notes();
        let mut canvas = Canvas::new(BOTTOM + 4 + notes.len());
        let (peak, label) = match precision {
            Precision::Fp32 => (chip.fp32_gflops, "FP32"),
            Precision::Fp16 => (chip.fp16_gflops, "FP16"),
        };
        let (unit, gflops) = if peak >= 1000.0 {
            ("TFLOPS", 1000.0)
        } else {
            ("GFLOPS", 1.0)
        };
        let rate = |value: f64| significant(value / gflops, 3);
        let achieved =
            self.kernel.as_ref().zip(self.achieved_pct).map(|(kernel, pct)| kernel.attainable_gflops * pct / 100.0);
        let ratio = self.kernel.as_ref().map(|kernel| kernel.flops_per_byte);
        let axes = self.axes(peak, ratio, achieved);

        canvas.text(1, 1, Ink::Strong, &chip.device);
        canvas.text_before(
            LEFT + WIDTH,
            1,
            Ink::Faint,
            &format!(
                "{} GB/s  ·  {} {unit} FP32  ·  {} FP16",
                significant(chip.read_gbs, 3),
                rate(chip.fp32_gflops),
                rate(chip.fp16_gflops)
            ),
        );
        let ridge = axes.column(peak / chip.read_gbs);
        let fp32_row =
            (precision == Precision::Fp16).then(|| axes.row(chip.fp32_gflops)).filter(|row| *row > axes.row(peak));
        for x in 0..WIDTH {
            let exponent = axes.ratios.0 + x as f64 / (WIDTH - 1) as f64 * (axes.ratios.1 - axes.ratios.0);
            let roof = peak.min(chip.read_gbs * exponent.exp2());
            let paint = if x < ridge {
                Paint::Blue
            } else {
                Paint::Green
            };
            let eighths = axes.eighths(roof);
            canvas.column(LEFT + x, BOTTOM, eighths, paint);
            if let Some(row) = fp32_row
                && eighths / 8 > BOTTOM - row
            {
                canvas.text(LEFT + x, row, Ink::Text, "╌");
            }
        }
        canvas.text_before(LEFT + ridge - 1, BOTTOM, Ink::Text, "Memory bound");
        canvas.text_before(LEFT + WIDTH - 1, BOTTOM, Ink::Text, "Compute bound");
        canvas.text_before(LEFT + WIDTH - 1, axes.row(peak), Ink::Strong, label);
        if let Some(row) = fp32_row {
            canvas.text_before(LEFT + WIDTH, row, Ink::Text, " FP32 ");
        }

        canvas.text_before(LEFT - 1, TOP - 1, Ink::Faint, unit);
        for exponent in (-4..=12).step_by(2).map(f64::from) {
            let tick = exponent.exp2();
            if (axes.rates.0..axes.rates.1).contains(&(tick * gflops).log2()) {
                canvas.text_before(LEFT - 1, axes.row(tick * gflops), Ink::Faint, &tick.to_string());
            }
            if (axes.ratios.0..=axes.ratios.1).contains(&exponent) {
                let text = tick.to_string();
                let x = (LEFT + axes.column(tick)).saturating_sub(text.len() / 2).min(LEFT + WIDTH - text.len());
                canvas.text(x, BOTTOM + 1, Ink::Faint, &text);
            }
        }
        canvas.text(LEFT + 21, BOTTOM + 2, Ink::Faint, "FLOP per byte of memory read");

        if let Some(kernel) = &self.kernel {
            let x = LEFT + axes.column(kernel.flops_per_byte);
            let limit = axes.row(kernel.attainable_gflops);
            canvas.text_before(x, limit - 1, Ink::Strong, &format!("Limit {}", rate(kernel.attainable_gflops)));
            canvas.text(x, limit, Ink::Strong, "○");
            if let Some(achieved) = achieved {
                let row = axes.row(achieved);
                for between in limit + 1..row {
                    canvas.text(x, between, Ink::Strong, "┆");
                }
                canvas.text(x, row, Ink::Strong, "●");
                let text = format!("Your kernel {}", rate(achieved));
                if x + 2 + text.len() < LEFT + WIDTH {
                    canvas.text(x + 2, row, Ink::Strong, &text);
                } else {
                    canvas.text_before(x - 1, row, Ink::Strong, &text);
                }
            }
        }
        for (y, (ink, note)) in notes.iter().enumerate() {
            canvas.text(1, BOTTOM + 4 + y, *ink, note);
        }
        canvas
    }

    /// Ranges that show the ridge and the kernel.
    fn axes(
        &self,
        peak: f64,
        ratio: Option<f64>,
        achieved: Option<f64>,
    ) -> Axes {
        let ratio = ratio.map(f64::log2);
        let ridge = (peak / self.chip.read_gbs).log2();
        let first = ratio.map_or(-2.0, |ratio| ratio.floor().min(-2.0));
        let last = (first + (ridge - first) / (1.0 - COMPUTE_SHARE)).max(ratio.unwrap_or(first)).ceil().max(8.0);
        let lowest = self.chip.read_gbs * first.exp2();
        Axes {
            ratios: (first, last),
            rates: (achieved.map_or(lowest, |achieved| achieved.min(lowest)).log2() - 1.0, peak.log2()),
        }
    }

    fn notes(&self) -> Vec<(Ink, String)> {
        let chip = &self.chip;
        let mut notes = Vec::new();
        if let Some(kernel) = &self.kernel {
            if let Some(achieved) = self.achieved_pct {
                notes.push((Ink::Strong, format!("Your kernel reaches {achieved:.0}% of what this chip allows.")));
            }
            let bound = match kernel.bound {
                Bound::Compute => "Arithmetic",
                Bound::Memory => "Memory",
            };
            notes.push((
                Ink::Text,
                format!("{bound} limits it. The fastest possible time is {} ms.", significant(kernel.fastest_ms, 3)),
            ));
        } else {
            notes.push((Ink::Text, "To see your kernel here, add --flops, --dram-bytes and --gpu-ms.".to_owned()));
        }
        notes.push((Ink::Text, String::new()));
        let name = |number: Number| format!("{number:?}").to_uppercase();
        for rate in &chip.matrix {
            let (inputs, sums) = (name(rate.inputs), name(rate.sums));
            notes.push((Ink::Faint, format!("Matrix units   {:.0} GMAC/s {inputs} to {sums}", rate.gmacs)));
        }
        for kinds in chip.staging.chunk_by(|a, b| a.values == b.values) {
            let paying = kinds.iter().find(|staging| staging.time_ratio < 1.0);
            let advice = paying.map_or_else(
                || format!("not worth it up to {} reads per value", Staging::READS[Staging::READS.len() - 1]),
                |staging| format!("pays off from {} reads per value on", staging.reads),
            );
            notes.push((Ink::Faint, format!("Staging        {} data: {advice}", name(kinds[0].values))));
        }
        for (index, disturbance) in self.disturbances.iter().flatten().enumerate() {
            if index == 0 {
                notes.push((Ink::Warning, "▲ These limits may be too low:".to_owned()));
            }
            notes.push((Ink::Warning, format!("  {disturbance}")));
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        cli::roofline_report::RooflineReport,
        roofline::{ChipLimits, Precision, Work},
    };

    fn draw(
        precision: Precision,
        kernel: Option<(f64, f64)>,
    ) -> String {
        let chip = ChipLimits {
            device: "Test chip".to_owned(),
            fp32_gflops: 16000.0,
            fp16_gflops: 32000.0,
            read_gbs: 600.0,
            copy_gbs: 500.0,
            matrix: Vec::new(),
            staging: Vec::new(),
        };
        let limit = kernel.map(|(flops_per_byte, _)| {
            chip.kernel(&Work {
                flops: flops_per_byte,
                dram_bytes: 1.0,
                precision,
            })
            .unwrap()
        });
        RooflineReport {
            chip,
            kernel: limit,
            achieved_pct: kernel.map(|(_, pct)| pct),
            disturbances: None,
        }
        .draw(precision)
        .to_string()
    }

    #[test]
    fn shows_every_kernel_and_its_limit() {
        for precision in [Precision::Fp32, Precision::Fp16] {
            for ratio in [1e-4, 0.25, 16.0, 40.0, 256.0, 1e6] {
                for achieved_pct in [0.01, 40.0, 90.0, 1e6] {
                    let drawn = draw(precision, Some((ratio, achieved_pct)));
                    assert!(drawn.contains("Your kernel ") && drawn.contains('●'), "{ratio} {achieved_pct}");
                    assert!(drawn.contains("Limit "), "{ratio} {achieved_pct}");
                }
            }
        }
    }

    #[test]
    fn draws_the_chip_without_a_kernel() {
        let drawn = draw(Precision::Fp16, None);
        assert!(drawn.contains("Test chip") && drawn.contains("--dram-bytes"));
        assert!(!drawn.contains('○'));
    }
}
