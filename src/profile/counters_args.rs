use std::path::PathBuf;

use clap::Args;
use regex::Regex;
use serde_json::Value;

use crate::{
    profile::{Error, profile_directory::ProfileDirectory, shader_group::ShaderGroup},
    text::truncate,
};

const COLUMN_WIDTH: usize = 18;

#[derive(Debug, Args)]
pub struct CountersArgs {
    /// Directory written by `metal-perf profile`
    directory: PathBuf,
    /// Encoder index, in timeline order
    #[arg(long, default_value_t = 0)]
    encoder: usize,
    /// Column of shader timeline intervals as label=regex over shader names; repeat for more columns
    #[arg(long = "group", required_unless_present = "dispatches")]
    groups: Vec<ShaderGroup>,
    /// Print per-dispatch compute_kernel counters from dispatch_counters.json instead of timeline averages
    #[arg(long)]
    dispatches: bool,
    /// Regex over group/counter names [default: every fetched counter]
    #[arg(long)]
    counters: Option<Regex>,
}

impl CountersArgs {
    pub fn run(&self) -> Result<(), Error> {
        let profile = ProfileDirectory::load(&self.directory)?;
        if self.dispatches {
            let dispatches = profile.dispatch_counters()?;
            print!("{}", format_dispatch_counters(&dispatches, self.counters.as_ref()));
            return Ok(());
        }
        let no_encoder = || Error::NoEncoder {
            index: self.encoder,
            count: profile.encoder_count(),
        };
        let encoder = profile.encoder(self.encoder).ok_or_else(no_encoder)?;
        let segment =
            profile.segments().get(self.encoder).filter(|segment| !segment.is_empty()).ok_or_else(no_encoder)?;
        let offset = (encoder.begin_ns - segment[0].begin_ns) as f64;
        let columns: Vec<Vec<(f64, f64)>> = self
            .groups
            .iter()
            .map(|group| {
                segment
                    .iter()
                    .filter(|interval| group.pattern.is_match(&interval.shader))
                    .map(|interval| (interval.begin_ns as f64 + offset, interval.end_ns as f64 + offset))
                    .collect()
            })
            .collect();
        let counters: Vec<_> = profile
            .counters()?
            .into_iter()
            .filter(|(name, _)| self.counters.as_ref().is_none_or(|pattern| pattern.is_match(name)))
            .collect();
        let width = counters.iter().map(|(name, _)| name.len()).max().unwrap_or(8).max(10);
        let unit_width =
            counters.iter().filter_map(|(_, series)| series.unit.as_deref()).map(str::len).max().unwrap_or(0).max(11);

        println!("encoder {}: {}", self.encoder, encoder.name);
        println!(
            "interval counts are merged shader intervals; values are mean (samples); units are from capture metadata"
        );
        let header: String = self
            .groups
            .iter()
            .map(|group| format!("{:>COLUMN_WIDTH$}", truncate(&group.label, COLUMN_WIDTH - 1)))
            .collect();
        println!("{:width$} {:unit_width$}{header}", "counter", "unit");
        let intervals: String = columns.iter().map(|spans| format!("{:>COLUMN_WIDTH$}", spans.len())).collect();
        println!("{:width$} {:unit_width$}{intervals}", "intervals", "");
        for (name, series) in &counters {
            let values: String = columns
                .iter()
                .map(|spans| {
                    let (mean, count) = series.window_mean(spans);
                    let value = format!("{mean:.1} ({count})");
                    format!("{value:>COLUMN_WIDTH$}")
                })
                .collect();
            let unit = series.unit.as_deref().filter(|unit| !unit.is_empty()).unwrap_or("unavailable");
            println!("{name:width$} {unit:unit_width$}{values}");
        }
        Ok(())
    }
}

fn format_dispatch_counters(
    data: &Value,
    filter: Option<&Regex>,
) -> String {
    let mut out = String::from(
        "note: per-dispatch compute_kernel counters from gpudebug; GEMM instruction counts can be scaled (compare relatively)\n",
    );
    for entry in data.as_array().into_iter().flatten() {
        let dispatch = entry["dispatch"].as_str().unwrap_or("unknown");
        let summary_parts: Vec<String> = entry["summary"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| match &item["value"] {
                Value::String(s) => Some(s.trim_matches('"').to_owned()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect();
        out.push_str(&format!("\n=== {dispatch}: {} ===\n", summary_parts.join(" | ")));
        for row in entry["counters"]["children"].as_array().into_iter().flatten() {
            let name = row["name"].as_str().unwrap_or("");
            if filter.is_some_and(|re| !re.is_match(name)) {
                continue;
            }
            let vals: Vec<String> = row["values"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| match &item["value"] {
                    Value::String(s) => Some(s.trim_matches('"').to_owned()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect();
            out.push_str(&format!("  {name}: {}\n", vals.join(" | ")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use regex::Regex;
    use serde_json::json;

    use crate::profile::counters_args::format_dispatch_counters;

    #[test]
    fn formats_and_filters_dispatch_counters() {
        let payload = json!([
            {
                "dispatch": "disp0",
                "summary": [{"value": "\"gemm_kernel\""}, {"value": 12.5}],
                "counters": {
                    "children": [
                        {"name": "kernel_invocations", "values": [{"value": 1024}]},
                        {"name": "alu_instructions", "values": [{"value": 4096}]}
                    ]
                }
            }
        ]);
        let filter = Regex::new("invocations").ok();
        let text = format_dispatch_counters(&payload, filter.as_ref());
        assert!(text.contains("=== disp0: gemm_kernel | 12.5 ==="));
        assert!(text.contains("kernel_invocations: 1024"));
        assert!(!text.contains("alu_instructions"));
    }
}
