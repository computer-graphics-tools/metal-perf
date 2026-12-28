/// Two-sided 95% Student's t for 1, 2, ... degrees of freedom. More degrees use the last, slightly wide value.
const STUDENT_T_95: [f64; 20] = [
    12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160, 2.145, 2.131, 2.120,
    2.110, 2.101, 2.093, 2.086,
];

pub fn median(sorted: &[f64]) -> f64 {
    match sorted.len() {
        0 => f64::NAN,
        length if length % 2 == 1 => sorted[length / 2],
        length => (sorted[length / 2 - 1] + sorted[length / 2]) / 2.0,
    }
}

pub fn quantile(
    sorted: &[f64],
    fraction: f64,
) -> f64 {
    match sorted.len() {
        0 => f64::NAN,
        length => sorted[((length as f64 * fraction) as usize).min(length - 1)],
    }
}

pub fn geometric_mean(values: &[f64]) -> f64 {
    (values.iter().map(|value| value.ln()).sum::<f64>() / values.len() as f64).exp()
}

/// 95% confidence interval of the geometric mean, from Student's t on the logarithms. Needs two or more values.
pub fn geometric_mean_interval(values: &[f64]) -> Option<(f64, f64)> {
    let degrees = values.len().checked_sub(1).filter(|&degrees| degrees > 0)?;
    let logs: Vec<f64> = values.iter().map(|value| value.ln()).collect();
    let mean = logs.iter().sum::<f64>() / logs.len() as f64;
    let variance = logs.iter().map(|log| (log - mean).powi(2)).sum::<f64>() / degrees as f64;
    let critical = STUDENT_T_95[(degrees - 1).min(STUDENT_T_95.len() - 1)];
    let half_width = critical * (variance / logs.len() as f64).sqrt();
    Some(((mean - half_width).exp(), (mean + half_width).exp()))
}

#[cfg(test)]
mod tests {
    use crate::apple::statistics::{geometric_mean, geometric_mean_interval, median, quantile};

    #[test]
    fn summarises_samples_and_truncates() {
        let sorted = [1.0, 2.0, 3.0, 4.0, 10.0];
        assert_eq!(median(&sorted), 3.0);
        assert_eq!(median(&sorted[..4]), 2.5);
        assert_eq!(quantile(&sorted, 0.1), 1.0);
        assert_eq!(quantile(&sorted, 0.9), 10.0);
        assert!((geometric_mean(&[2.0, 8.0]) - 4.0).abs() < 1e-12);
        let (low, high) = geometric_mean_interval(&[0.9, 1.0, 1.1, 1.0]).unwrap();
        assert!((low - 0.8752).abs() < 1e-3 && (high - 1.1368).abs() < 1e-3, "{low} {high}");
        assert_eq!(geometric_mean_interval(&[1.0]), None);
        assert!(median(&[]).is_nan());
    }
}
