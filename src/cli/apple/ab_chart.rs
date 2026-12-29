use crate::{
    apple::{
        Verdict,
        ab::{ComparisonSummary, ReportSummary, VariantSummary},
    },
    cli::{
        apple::output::truncate,
        canvas::{Canvas, Ink},
        output::significant,
    },
};

const LONGEST_NAME: usize = 16;
/// Columns that a median takes at the right edge.
const VALUE_WIDTH: usize = 12;
/// Rows from one variant to the next.
const SPACING: usize = 2;
const FIRST_VARIANT: usize = 3;
const DIGITS: usize = 4;

/// Every run of every variant as a dot on one scale, with the verdicts below.
pub fn draw(summary: &ReportSummary) -> Canvas {
    let mut variants: Vec<&VariantSummary> = summary.variants.iter().collect();
    variants.sort_by_key(|variant| variant.name != summary.baseline);
    let axis = FIRST_VARIANT + SPACING * variants.len() - 1;
    let verdicts: Vec<_> = summary.comparisons.iter().flat_map(|comparison| describe(summary, comparison)).collect();
    let mut canvas = Canvas::new(axis + 5 + verdicts.len());

    let rounds = summary.comparisons.iter().map(|comparison| comparison.pair_ratios.len()).max().unwrap_or(0);
    canvas.text(1, 1, Ink::Strong, &format!("{rounds} paired rounds"));
    let (ink, throttling) = match (summary.any_cltm_throttled, summary.cltm_throttled_runs) {
        (Some(false), _) => (Ink::Faint, "GPU never throttled".to_owned()),
        (Some(true), runs) => (Ink::Warning, format!("GPU throttled in {runs} runs")),
        (None, _) => (Ink::Warning, "Throttling unknown".to_owned()),
    };
    canvas.text_before(Canvas::WIDTH - 2, 1, ink, &throttling);

    let names = variants.iter().map(|variant| variant.name.chars().count()).max().unwrap_or(0).min(LONGEST_NAME);
    let left = names + 4;
    let width = Canvas::WIDTH - 2 - VALUE_WIDTH - left;
    let medians = || variants.iter().flat_map(|variant| &variant.medians).copied();
    let (lowest, highest) = (medians().fold(f64::INFINITY, f64::min), medians().fold(f64::NEG_INFINITY, f64::max));
    let step = tick_step(lowest, highest);
    let (first, last) = ((lowest / step).floor() * step, (highest / step).ceil() * step);
    let column = |value: f64| left + ((value - first) / (last - first).max(step) * (width - 1) as f64).round() as usize;

    for (index, variant) in variants.iter().enumerate() {
        let y = FIRST_VARIANT + SPACING * index;
        let ink = summary
            .comparisons
            .iter()
            .find(|comparison| comparison.variant == variant.name)
            .map_or(Ink::Faint, |comparison| verdict_ink(comparison.verdict));
        canvas.text(1, y, Ink::Text, truncate(&variant.name, LONGEST_NAME));
        for &median in &variant.medians {
            canvas.text(column(median), y, ink, "●");
        }
        canvas.text_before(Canvas::WIDTH - 2, y, Ink::Strong, &significant(variant.overall_median, DIGITS));
    }
    canvas.text(left, axis, Ink::Faint, &"─".repeat(width));
    let decimals = (-step.log10().floor()).max(0.0) as usize;
    for tick in 0..=((last - first) / step).round() as usize {
        let value = first + tick as f64 * step;
        let text = format!("{value:.decimals$}");
        canvas.text(column(value) - text.len() / 2, axis + 1, Ink::Faint, &text);
    }
    for (y, (ink, text)) in (axis + 3..).zip(&verdicts) {
        canvas.text(1, y, *ink, text);
    }
    canvas.text(1, axis + 4 + verdicts.len(), Ink::Faint, "summary.json has every number.");
    canvas
}

fn verdict_ink(verdict: Verdict) -> Ink {
    match verdict {
        Verdict::Keep => Ink::Good,
        Verdict::Reject => Ink::Bad,
        Verdict::Inconclusive => Ink::Warning,
    }
}

fn describe(
    summary: &ReportSummary,
    comparison: &ComparisonSummary,
) -> Vec<(Ink, String)> {
    let verdict = match comparison.verdict {
        Verdict::Keep => "✓ Keep",
        Verdict::Reject => "✗ Reject",
        Verdict::Inconclusive => "? Undecided about",
    };
    let change = |gain_pct: f64| {
        format!(
            "{:.1}% {}",
            gain_pct.abs(),
            if gain_pct < 0.0 {
                "worse"
            } else {
                "better"
            }
        )
    };
    let mut lines = vec![(
        verdict_ink(comparison.verdict),
        format!("{verdict} {}: {} than {}", comparison.variant, change(comparison.gain_pct), comparison.baseline),
    )];
    if let Some((low, high)) = comparison.gain_interval_pct {
        lines.push((Ink::Text, format!("  95% sure that the gain is between {low:+.1}% and {high:+.1}%")));
    }
    if summary.delta_loc > 0 {
        let net = change(comparison.net_gain_pct);
        lines.push((Ink::Text, format!("  {net} after the price of {} added lines", summary.delta_loc)));
    }
    if let Some(energy) = comparison.energy_gain_pct {
        let direction = if energy < 0.0 {
            "more"
        } else {
            "less"
        };
        lines.push((Ink::Text, format!("  {:.1}% {direction} GPU energy", energy.abs())));
    }
    lines
}

/// The smallest of 1, 2, 5 and their multiples by ten that needs at most five steps from `lowest` to `highest`.
fn tick_step(
    lowest: f64,
    highest: f64,
) -> f64 {
    // Runs that all took the same time still need a scale.
    let span = (highest - lowest).max(highest.abs() * 1e-3).max(f64::MIN_POSITIVE);
    let rough = span / 5.0;
    let power = 10f64.powf(rough.log10().floor());
    [1.0, 2.0, 5.0, 10.0].map(|factor| factor * power).into_iter().find(|step| *step >= rough).unwrap_or(10.0 * power)
}

#[cfg(test)]
mod tests {
    use crate::cli::apple::ab_chart::tick_step;

    #[test]
    fn picks_round_steps() {
        let close = |range: (f64, f64), step: f64| (tick_step(range.0, range.1) / step - 1.0).abs() < 1e-9;
        assert!(close((1.58, 1.93), 0.1));
        assert!(close((100.0, 1000.0), 200.0));
        assert!(close((5.0, 5.0), 0.001));
    }
}
