use std::collections::VecDeque;

use crate::{
    apple::{
        host::Host,
        telemetry::{TelemetryDelta, ThermalState},
    },
    cli::{
        apple::output::number,
        canvas::{Canvas, Ink, Paint},
    },
};

const LEFT: usize = 10;
/// Width of the bars and number of samples in the history.
const WIDTH: usize = 40;
const HEIGHT: usize = 11;
/// Temperature of a full bar.
const HOT_C: f64 = 100.0;
/// Memory traffic and power have no known ceiling, so their bars start at these and stretch to the highest value seen.
const SMALLEST_FULL_GBS: f64 = 60.0;
const SMALLEST_FULL_W: f64 = 10.0;

/// The live picture of `metal-perf telemetry watch`.
pub struct Dashboard {
    chip: Option<String>,
    gpu_use: VecDeque<Option<f64>>,
    highest_gbs: f64,
    highest_w: f64,
    is_shown: bool,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            chip: Host::detect().chip,
            gpu_use: VecDeque::with_capacity(WIDTH),
            highest_gbs: 0.0,
            highest_w: 0.0,
            is_shown: false,
        }
    }

    pub fn show(
        &mut self,
        telemetry: &TelemetryDelta,
    ) {
        let canvas = self.draw(telemetry);
        if self.is_shown {
            canvas.reprint();
        } else {
            canvas.print();
        }
        self.is_shown = true;
    }

    fn draw(
        &mut self,
        telemetry: &TelemetryDelta,
    ) -> Canvas {
        let (memory_gbs, power_w) = (telemetry.dram_total_gbs, telemetry.gpu_power_w);
        let temp_c = telemetry.smc.gpu_or_die_temp_c();
        let cores: Vec<f64> =
            telemetry.cpu.iter().flat_map(|cluster| &cluster.cores).filter_map(|core| core.active_pct).collect();
        let cpu_pct = (!cores.is_empty()).then(|| cores.iter().sum::<f64>() / cores.len() as f64);
        self.highest_gbs = self.highest_gbs.max(memory_gbs.unwrap_or(0.0));
        self.highest_w = self.highest_w.max(power_w.unwrap_or(0.0));
        if self.gpu_use.len() == WIDTH {
            self.gpu_use.pop_front();
        }
        self.gpu_use.push_back(telemetry.gpu_active_pct);

        let mut canvas = Canvas::new(HEIGHT);
        canvas.text(1, 1, Ink::Strong, self.chip.as_deref().unwrap_or("Unknown chip"));
        let (ink, state) = state(telemetry);
        canvas.text_before(Canvas::WIDTH - 2, 1, ink, &format!("● {state}"));

        let clock = format!("{} MHz", number(telemetry.gpu_freq_mhz, 0));
        let sensor = if telemetry.smc.gpu_temp_c.is_some() {
            "GPU"
        } else {
            "hottest sensor"
        };
        let bars = [
            ("GPU", telemetry.gpu_active_pct, 100.0, Paint::Green, "%", clock),
            (
                "Memory",
                memory_gbs,
                self.highest_gbs.max(SMALLEST_FULL_GBS),
                Paint::Blue,
                " GB/s",
                format!("highest {:.0}", self.highest_gbs),
            ),
            ("CPU", cpu_pct, 100.0, Paint::Purple, "%", format!("{} cores", cores.len())),
            (
                "Power",
                power_w,
                self.highest_w.max(SMALLEST_FULL_W),
                Paint::Coral,
                " W",
                format!("highest {:.0}", self.highest_w),
            ),
            ("Heat", temp_c, HOT_C, Paint::Pink, " °C", sensor.to_owned()),
        ];
        for (y, (name, value, full, paint, unit, detail)) in (3..).zip(bars) {
            let filled = (value.unwrap_or(0.0) / full * WIDTH as f64).round().clamp(0.0, WIDTH as f64) as usize;
            canvas.text(1, y, Ink::Text, name);
            canvas.text(LEFT, y, Ink::Paint(paint), &"▆".repeat(filled));
            canvas.text(LEFT + filled, y, Ink::Faint, &"▁".repeat(WIDTH - filled));
            canvas.text_before(62, y, Ink::Strong, &format!("{}{unit}", number(value, 0)));
            canvas.text(64, y, Ink::Faint, &detail);
        }
        canvas.text(1, 9, Ink::Text, "History");
        for (x, gpu_pct) in (LEFT..).zip(&self.gpu_use) {
            let eighths = (gpu_pct.unwrap_or(0.0) / 100.0 * 8.0).round() as usize;
            canvas.column(x, 9, eighths.min(8), Paint::Green);
        }
        canvas.text(64, 9, Ink::Faint, "GPU use");
        canvas
    }
}

fn state(telemetry: &TelemetryDelta) -> (Ink, String) {
    if telemetry.is_ready(None) {
        return (Ink::Good, "Ready to benchmark".to_owned());
    }
    let reason = if telemetry.cltm_throttled == Some(true) {
        "Throttled".to_owned()
    } else if telemetry.thermal_state != ThermalState::Nominal {
        format!("Thermal state {:?}", telemetry.thermal_state)
    } else {
        "GPU busy".to_owned()
    };
    (Ink::Warning, format!("{reason}, wait before you benchmark"))
}
