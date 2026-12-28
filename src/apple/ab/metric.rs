use regex::Regex;

use crate::apple::ab::Error;

/// Extracts numbers from log lines with a regex that has one capture group.
#[derive(Debug, Clone)]
pub struct Metric(Regex);

impl Metric {
    pub fn new(pattern: &str) -> Result<Self, Error> {
        let pattern = Regex::new(pattern)?;
        match pattern.captures_len() {
            2 => Ok(Self(pattern)),
            groups => Err(Error::MetricGroups(groups - 1)),
        }
    }

    pub fn samples(
        &self,
        text: &str,
    ) -> Vec<f64> {
        text.lines()
            .filter_map(|line| {
                let value = self.0.captures(line)?.get(1)?.as_str();
                if value.contains(',') && !is_valid_grouped_number(value) {
                    return None;
                }
                value.replace(',', "").parse().ok()
            })
            .collect()
    }
}

fn is_valid_grouped_number(value: &str) -> bool {
    let body = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (mantissa, exp) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e)),
        None => (body, None),
    };
    if let Some(exp_str) = exp {
        let digits = exp_str.strip_prefix(['+', '-']).unwrap_or(exp_str);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (mantissa, None),
    };
    if let Some(frac) = frac_part
        && !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let mut parts = int_part.split(',');
    let Some(first) = parts.next() else {
        return false;
    };
    if !(1..=3).contains(&first.len()) || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 0usize;
    for group in parts {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 1
}

#[cfg(test)]
mod tests {
    use crate::apple::ab::{Error, Metric};

    #[test]
    fn extracts_grouped_and_plain_numbers() {
        let metric = Metric::new(r"^time (\S+)$").unwrap();
        assert_eq!(
            metric.samples("time 8,802\ntime 1,234,567.25\ntime -1,234e2\ntime 1.25\ntime .5"),
            vec![8802.0, 1234567.25, -123400.0, 1.25, 0.5],
        );
        assert!(metric.samples("time 1,23\ntime 1234,567\ntime 1.2,345\ntime 1,234e1,2").is_empty());
        assert!(matches!(Metric::new("a(b)(c)"), Err(Error::MetricGroups(2))));
    }
}
