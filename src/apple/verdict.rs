use serde::Serialize;

use crate::apple::statistics::{geometric_mean, geometric_mean_interval};

/// Fewer paired rounds than this cannot separate a gain from run-to-run noise.
const MIN_PAIRS: usize = 4;
/// Slowdown (%) a change that deletes code may measure and still be kept.
const DELETION_TOLERANCE_PCT: f64 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Keep,
    Reject,
    /// The measurement cannot support a decision: too few pairs, too much noise, or throttled runs.
    Inconclusive,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Reject => "reject",
            Self::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AcceptanceRule {
    pub higher_is_better: bool,
    pub delta_loc: isize,
    pub lambda_pct: f64,
    pub min_gain_pct: f64,
    pub allow_throttling: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Evaluation {
    pub j_base: f64,
    pub j_cand: f64,
    pub gain_pct: f64,
    /// 95% confidence interval of `gain_pct` over the paired rounds.
    pub gain_interval_pct: Option<(f64, f64)>,
    pub loc_penalty_pct: f64,
    pub net_gain_pct: f64,
    pub verdict: Verdict,
}

impl AcceptanceRule {
    /// Judges finite, positive `candidate / baseline` ratios. `throttled` is `None` when the chip does not report it.
    pub fn evaluate(
        &self,
        pair_ratios: &[f64],
        throttled: Option<bool>,
    ) -> Evaluation {
        let ratio = geometric_mean(pair_ratios);
        let loc_penalty_pct = self.lambda_pct * (self.delta_loc.max(0) as f64) / 100.0;
        let penalty_factor = 1.0 + loc_penalty_pct / 100.0;
        let j_cand = if self.higher_is_better {
            penalty_factor / ratio
        } else {
            ratio * penalty_factor
        };
        let gain_pct = self.gain_pct(ratio);
        let gain_interval_pct = geometric_mean_interval(pair_ratios).map(|(low, high)| {
            let (first, second) = (self.gain_pct(low), self.gain_pct(high));
            (first.min(second), first.max(second))
        });
        let trusted = pair_ratios.len() >= MIN_PAIRS && (self.allow_throttling || throttled == Some(false));
        let verdict = match gain_interval_pct {
            Some((low, high)) if trusted => self.decide(gain_pct, low, high, loc_penalty_pct),
            _ => Verdict::Inconclusive,
        };
        Evaluation {
            j_base: 1.0,
            j_cand,
            gain_pct,
            gain_interval_pct,
            loc_penalty_pct,
            net_gain_pct: gain_pct - loc_penalty_pct,
            verdict,
        }
    }

    fn gain_pct(
        &self,
        ratio: f64,
    ) -> f64 {
        if self.higher_is_better {
            (ratio - 1.0) * 100.0
        } else {
            (1.0 - ratio) * 100.0
        }
    }

    fn decide(
        &self,
        gain_pct: f64,
        low_pct: f64,
        high_pct: f64,
        loc_penalty_pct: f64,
    ) -> Verdict {
        let proven_gain = gain_pct >= self.min_gain_pct && low_pct > loc_penalty_pct;
        // A deletion needs no gain, only proof that it costs less than the smallest gain worth having.
        let deletes_code = self.delta_loc < 0;
        let harmless = gain_pct >= -DELETION_TOLERANCE_PCT && low_pct > -self.min_gain_pct;
        if proven_gain || (deletes_code && harmless) {
            return Verdict::Keep;
        }
        let needed_pct = if deletes_code {
            -DELETION_TOLERANCE_PCT
        } else {
            self.min_gain_pct.max(loc_penalty_pct)
        };
        if high_pct < needed_pct {
            Verdict::Reject
        } else {
            Verdict::Inconclusive
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::apple::verdict::{AcceptanceRule, Verdict};

    const RULE: AcceptanceRule = AcceptanceRule {
        higher_is_better: false,
        delta_loc: 0,
        lambda_pct: 0.15,
        min_gain_pct: 1.0,
        allow_throttling: false,
    };

    /// Four pairs whose geometric mean is close to `ratio`.
    fn steady(ratio: f64) -> [f64; 4] {
        [ratio * 0.999, ratio * 1.001, ratio * 0.9995, ratio * 1.0005]
    }

    fn verdict(
        rule: AcceptanceRule,
        ratios: &[f64],
    ) -> Verdict {
        rule.evaluate(ratios, Some(false)).verdict
    }

    #[test]
    fn judges_time_ratios() {
        assert_eq!(verdict(RULE, &steady(0.95)), Verdict::Keep);
        assert_eq!(verdict(RULE, &steady(1.03)), Verdict::Reject);
        assert_eq!(verdict(RULE, &steady(0.998)), Verdict::Reject);
        // Mean gain is 5%, but the pairs disagree about its sign.
        assert_eq!(verdict(RULE, &[0.80, 1.10, 0.85, 1.08]), Verdict::Inconclusive);
        assert_eq!(verdict(RULE, &steady(0.95)[..3]), Verdict::Inconclusive);
        assert_eq!(verdict(RULE, &[0.95]), Verdict::Inconclusive);
    }

    #[test]
    fn judges_throughput_ratios() {
        let rule = AcceptanceRule {
            higher_is_better: true,
            ..RULE
        };
        assert_eq!(verdict(rule, &steady(1.05)), Verdict::Keep);
        assert_eq!(verdict(rule, &steady(0.95)), Verdict::Reject);
    }

    #[test]
    fn throttled_or_unknown_runs_decide_nothing() {
        let fast = steady(0.95);
        assert_eq!(RULE.evaluate(&fast, Some(true)).verdict, Verdict::Inconclusive);
        assert_eq!(RULE.evaluate(&fast, None).verdict, Verdict::Inconclusive);
        let hot = AcceptanceRule {
            allow_throttling: true,
            ..RULE
        };
        assert_eq!(hot.evaluate(&fast, Some(true)).verdict, Verdict::Keep);
        assert_eq!(hot.evaluate(&fast, None).verdict, Verdict::Keep);
    }

    #[test]
    fn weighs_code_size() {
        let sized = |delta_loc| AcceptanceRule {
            delta_loc,
            ..RULE
        };
        let small = sized(432).evaluate(&steady(0.9799), Some(false));
        assert_eq!(small.verdict, Verdict::Keep);
        assert!((small.loc_penalty_pct - 0.648).abs() < 1e-9);
        // A 1.2% gain does not cover the 1.5% penalty for 1000 lines.
        assert_eq!(verdict(sized(1000), &steady(0.988)), Verdict::Reject);
        assert_eq!(verdict(sized(-25), &steady(1.001)), Verdict::Keep);
        assert_eq!(verdict(sized(-25), &steady(1.02)), Verdict::Reject);
    }
}
