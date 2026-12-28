use std::{path::PathBuf, time::Duration};

use clap::Args;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::{
    apple::profile::{
        CausalDiagnosis, CountersReport, CountersRequest, EncoderCounters, EncoderShaders, ProfileRequest,
        ProfileSource, ShaderGroup, ShadersReport, dispatch_counters,
    },
    cli::{
        apple::{
            Error,
            output::{progress, truncate},
        },
        output::print_json,
    },
};

const NAME_WIDTH: usize = 140;
const COLUMN_WIDTH: usize = 18;

#[derive(Debug, Args)]
pub struct ProfileArgs {
    /// The .gputrace to replay
    #[arg(required_unless_present = "session", conflicts_with = "session")]
    trace: Option<PathBuf>,
    /// Output directory; must be new or empty
    #[arg(long)]
    out: PathBuf,
    /// Use an open gpudebug session whose profile is loaded (`profile load`) instead of creating one; it is left open
    #[arg(long)]
    session: Option<String>,
    /// Skip `profile run` because the trace already holds an embedded profile
    #[arg(long, conflicts_with = "session")]
    skip_profile: bool,
    /// Fetch compiler statistics for this many of the costliest shaders (0 = all)
    #[arg(long, default_value_t = 0)]
    top: usize,
    /// Maximum dispatches to collect into dispatch_counters.json (0 = all)
    #[arg(long, default_value_t = 0)]
    max_dispatches: usize,
    /// Fetch cost and divergence heatmaps for the top N dispatches into heatmaps.json (0 = off)
    #[arg(long, default_value_t = 0)]
    heatmaps: usize,
    /// Counter groups to fetch [default: every group in the trace]
    #[arg(long, value_delimiter = ',')]
    groups: Vec<String>,
    /// Leave the session this command creates open
    #[arg(long)]
    keep_open: bool,
    /// Seconds to wait for the replayer, profiler, and counter queries
    #[arg(long, default_value_t = 300)]
    timeout: u64,
}

#[derive(Debug, Args)]
pub struct ShadersArgs {
    /// Directory written by `metal-perf profile`
    directory: PathBuf,
    /// Shaders listed per encoder in plain-text mode (0 = all)
    #[arg(long, default_value_t = 25)]
    top: usize,
    /// Emit JSON for all encoders and shaders, with compiler statistics
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct CountersArgs {
    /// Directory written by `metal-perf profile`
    directory: PathBuf,
    /// Encoder index, in timeline order
    #[arg(long, default_value_t = 0)]
    encoder: usize,
    /// Evaluate every encoder in timeline order
    #[arg(long)]
    all_encoders: bool,
    /// Column of shader timeline intervals as label=regex over shader names; repeat for more columns
    /// [default: one column of all shaders]
    #[arg(long = "group")]
    groups: Vec<ShaderGroup>,
    /// Print per-dispatch compute_kernel counters from dispatch_counters.json instead of timeline averages
    #[arg(long)]
    dispatches: bool,
    /// Regex over group/counter names [default: every fetched counter]
    #[arg(long)]
    counters: Option<Regex>,
    /// Measured GPU read bandwidth in GB/s, to recognize memory-bound kernels
    #[arg(long)]
    peak_bw_gbs: Option<f64>,
    /// Emit JSON with sample counts and the diagnosis
    #[arg(long)]
    json: bool,
}

impl ProfileArgs {
    pub fn run(self) -> Result<(), Error> {
        let source = match (self.session, self.trace) {
            (Some(session), _) => ProfileSource::Session(session),
            (None, trace) => ProfileSource::Trace {
                path: trace.unwrap_or_default(),
                skip_profile: self.skip_profile,
            },
        };
        let request = ProfileRequest {
            source,
            out: self.out,
            top: self.top,
            max_dispatches: self.max_dispatches,
            heatmaps: self.heatmaps,
            groups: self.groups,
            keep_open: self.keep_open,
            timeout: Duration::from_secs(self.timeout),
        };
        request.run(&progress)?;
        println!("wrote {}", request.out.display());
        Ok(())
    }
}

impl ShadersArgs {
    pub fn run(&self) -> Result<(), Error> {
        let report = ShadersReport::read(&self.directory)?;
        if self.json {
            return Ok(print_json("shaders", &report)?);
        }
        let limit = if self.top == 0 {
            usize::MAX
        } else {
            self.top
        };
        for encoder in &report.encoders {
            print_encoder(encoder, limit);
        }
        Ok(())
    }
}

impl CountersArgs {
    pub fn run(self) -> Result<(), Error> {
        if self.dispatches {
            let dispatches = dispatch_counters(&self.directory, self.counters.as_ref())?;
            if self.json {
                return Ok(print_json("counters", &dispatches)?);
            }
            print_dispatches(&dispatches);
            return Ok(());
        }
        let request = CountersRequest {
            encoder: (!self.all_encoders).then_some(self.encoder),
            groups: self.groups,
            counters: self.counters,
            peak_bw_gbs: self.peak_bw_gbs,
        };
        let report = CountersReport::read(&self.directory, &request)?;
        if self.json {
            return Ok(print_json("counters", &report)?);
        }
        for encoder in &report.encoders {
            print_counters(encoder);
        }
        Ok(())
    }
}

fn print_encoder(
    encoder: &EncoderShaders,
    limit: usize,
) {
    let ms = |nanoseconds: i64| nanoseconds as f64 / 1e6;
    let mut line = format!("\n=== {}:", encoder.name);
    if let Some(duration) = encoder.duration_ns {
        line += &format!(" encoder {:.2} ms,", ms(duration));
    }
    line += &format!(
        " interval span {:.2} ms, summed intervals {:.2} ms, merged intervals {}",
        ms(encoder.interval_span_ns),
        ms(encoder.summed_intervals_ns),
        encoder.merged_intervals
    );
    if let Some(overlap) = encoder.overlap_before_ns {
        line += &format!(", overlap {:.3} ms", ms(overlap));
    } else if let Some(gap) = encoder.kick_idle_gap_before_ns.filter(|&gap| gap > 0) {
        line += &format!(", kick gap {:.3} ms", ms(gap));
    }
    println!("{line}");
    for shader in encoder.shaders.iter().take(limit) {
        let statistics = shader.compiler_statistics.as_ref().map_or_else(String::new, |statistics| {
            format!("regs {:>3} spill {:>3}  ", text(&statistics["Temp registers"]), text(&statistics["Spilled bytes"]))
        });
        println!(
            "  {:8.3} ms {:5.1}%  intervals={:<4}  mean interval {:9.1} us  {statistics}{}",
            ms(shader.total_ns),
            shader.share_pct,
            shader.intervals,
            shader.mean_interval_us,
            truncate(&shader.shader, NAME_WIDTH)
        );
    }
}

fn print_counters(encoder: &EncoderCounters) {
    println!("encoder {}: {}", encoder.encoder_index, encoder.encoder_name);
    println!("interval counts are merged shader intervals; values are mean (samples); units are from capture metadata");
    let row = |name: &str, unit: &str, cells: Vec<String>| {
        let cells: String = cells.iter().map(|cell| format!("{cell:>COLUMN_WIDTH$}")).collect();
        println!("{name:60} {unit:24}{cells}");
    };
    let groups = &encoder.groups;
    row("counter", "unit", groups.iter().map(|group| truncate(&group.label, COLUMN_WIDTH - 1).to_owned()).collect());
    row("intervals", "", groups.iter().map(|group| group.intervals.to_string()).collect());
    for (index, counter) in groups.iter().flat_map(|group| &group.counters).take(groups[0].counters.len()).enumerate() {
        let cells = groups
            .iter()
            .map(|group| &group.counters[index])
            .map(|value| value.mean.map_or_else(|| "n/a".to_owned(), |mean| format!("{mean:.1} ({})", value.samples)))
            .collect();
        row(&counter.name, counter.unit.as_deref().unwrap_or("unavailable"), cells);
    }
    for group in groups {
        println!("diagnosis [{}]: {}", group.label, describe(&group.diagnosis));
    }
}

fn describe(diagnosis: &CausalDiagnosis) -> String {
    let mut parts = vec![
        format!("action={}", name(&diagnosis.causal_action)),
        format!("mean_interval={:.1}us", diagnosis.mean_interval_us),
        format!("max_samples={}", diagnosis.max_samples),
    ];
    if let Some(read) = diagnosis.read_bw_gbs {
        let share = diagnosis.bw_roofline_pct.map_or_else(String::new, |pct| {
            let saturated = if diagnosis.bw_saturated {
                ", saturated"
            } else {
                ""
            };
            format!(" ({pct:.1}% peak{saturated})")
        });
        parts.push(format!("read_bw={read:.1}GB/s{share}"));
    }
    if let Some(occupancy) = diagnosis.occupancy_pct {
        parts.push(format!("occupancy={occupancy:.1}%"));
    }
    if let Some(cause) = &diagnosis.omu_dominant_cause {
        parts.push(format!("omu_cause={}", name(cause)));
    }
    if let Some(spill) = diagnosis.stack_spill_read_gbs.filter(|&bandwidth| bandwidth > 0.0) {
        parts.push(format!("stack_spill_read={spill:.2}GB/s"));
    }
    if let Some((limiter, value)) = &diagnosis.primary_limiter {
        parts.push(format!("limiter={limiter}:{value:.1}%"));
    }
    parts.join(" ")
}

fn print_dispatches(dispatches: &Value) {
    println!(
        "note: per-dispatch compute_kernel counters from gpudebug; GEMM instruction counts can be scaled (compare \
         relatively)"
    );
    let values = |cells: &Value| {
        let cells: Vec<String> = cells.as_array().into_iter().flatten().map(|cell| text(&cell["value"])).collect();
        cells.join(" | ")
    };
    for dispatch in dispatches.as_array().into_iter().flatten() {
        println!("\n=== {}: {} ===", text(&dispatch["dispatch"]), values(&dispatch["summary"]));
        for row in dispatch["counters"]["children"].as_array().into_iter().flatten() {
            println!("  {}: {}", text(&row["name"]), values(&row["values"]));
        }
    }
}

/// The serialized name of an enum variant.
fn name(value: &impl Serialize) -> String {
    serde_json::to_value(value).map_or_else(|error| error.to_string(), |value| text(&value))
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), |text| text.trim_matches('"').to_owned())
}
