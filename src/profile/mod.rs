//! Batched `gpudebug` trace profiling, `.prof` timeline/counter loading, and M5 causal diagnostics.

mod directory;
mod session;

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use clap::Args;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::{
    profile::{
        directory::{CausalDiagnosis, CounterSeries, EncoderShadersEntry, ProfileDirectory, ShaderGroup},
        session::Session,
    },
    statistics::truncate,
};

const NAME_WIDTH: usize = 140;
const COLUMN_WIDTH: usize = 18;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run gpudebug (it ships with Xcode 27 and later)")]
    Spawn(#[source] io::Error),
    #[error("gpudebug {arguments} failed: {output}")]
    Failed {
        arguments: String,
        output: String,
    },
    #[error("gpudebug did not report a session id: {0}")]
    NoSession(String),
    #[error("session {0} is not listed by `gpudebug -l`")]
    SessionMissing(String),
    #[error("session {0} entered the error state")]
    SessionFailed(String),
    #[error("profiling did not complete: {0}")]
    ProfileFailed(String),
    #[error("GPU profiler lock is busy (close other gpudebug/Xcode profiling sessions; check `gpudebug -l`): {0}")]
    ProfilerLocked(String),
    #[error("timed out waiting for {0}; raise --timeout")]
    Timeout(&'static str),
    #[error("`{command}` returned {found} JSON documents, expected {expected}: {output}")]
    UnexpectedJson {
        command: String,
        expected: usize,
        found: usize,
        output: String,
    },
    #[error("gpudebug cannot write to {0}: its command parser splits paths at spaces")]
    PathWithSpace(PathBuf),
    #[error("a trace path is required unless --session is specified")]
    MissingTrace,
    #[error("gpudebug I/O failed")]
    Io(#[source] io::Error),
    #[error("invalid JSON from gpudebug")]
    Json(#[from] serde_json::Error),
    #[error("could not read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not parse {path}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("{path} has an unexpected layout: {reason}")]
    Layout {
        path: PathBuf,
        reason: &'static str,
    },
    #[error("{0} holds no shader__*.json timelines; run `metal-perf profile` first")]
    NoShaders(PathBuf),
    #[error("{0} holds no dispatch_counters.json; re-run `metal-perf profile` to collect per-dispatch counters")]
    NoDispatchCounters(PathBuf),
    #[error("encoder {index} does not exist; the profile has {count}")]
    NoEncoder {
        index: usize,
        count: usize,
    },
    #[error("a shader group must look like label=regex: {0}")]
    GroupSyntax(String),
    #[error("invalid regex")]
    Regex(#[from] regex::Error),
}

#[derive(Debug, Args)]
pub struct ProfileArgs {
    /// The .gputrace to replay
    #[arg(required_unless_present = "session", conflicts_with = "session")]
    trace: Option<PathBuf>,
    /// Output directory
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
    /// Fetch cost and divergence _top100.json heatmaps for the top N dispatches into heatmaps.json (0 = off)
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

impl ProfileArgs {
    pub fn run(&self) -> Result<(), Error> {
        let deadline = Instant::now() + Duration::from_secs(self.timeout);
        let session = match (&self.session, &self.trace) {
            (Some(id), _) => {
                let session = Session::attach(id.clone(), deadline);
                session.wait_until_ready()?;
                session
            },
            (None, Some(trace)) => {
                // Counters are embedded by one session and read by another: the session that ran the profile
                // shows only the memory groups, so occupancy, limiters and the Neural Accelerator need a reload.
                if !self.skip_profile {
                    let profiler = Session::open(trace, deadline)?;
                    eprintln!("session {}: profiling (serial execution, high GPU performance state)", profiler.id());
                    let profiled = profiler.wait_until_ready().and_then(|()| profiler.profile_into_trace());
                    let terminated = profiler.close();
                    profiled?;
                    terminated?;
                }
                let session = Session::open(trace, deadline)?;
                session.wait_until_ready()?;
                session.load_profile()?;
                session
            },
            (None, None) => return Err(Error::MissingTrace),
        };
        eprintln!("session {}", session.id());
        let result = self.collect(&session);
        if session.is_owned() && !self.keep_open {
            let terminated = session.close();
            return result.and(terminated);
        }
        let id = session.into_kept_id();
        eprintln!("session {id} left open; close it with `gpudebug --terminate {id}`");
        result
    }

    fn collect(
        &self,
        session: &Session,
    ) -> Result<(), Error> {
        let counters_directory = self.out.join("counters");
        fs::create_dir_all(&counters_directory).map_err(|source| Error::Write {
            path: counters_directory.clone(),
            source,
        })?;

        let mut root_queries: Vec<(&[&str], &str)> = vec![
            (&["performance", "timeline", "encoders"], "list --all"),
            (&["performance", "timeline", "shaders"], "list --all"),
            (&["performance", "shaders"], "list --all"),
            (&["performance", "commands"], "list --all"),
        ];
        if self.groups.is_empty() {
            root_queries.push((&["performance", "timeline", "counters"], "list --all"));
        }
        let mut root_results = session.batch_json(&root_queries)?.into_iter();
        let next_root = |iter: &mut std::vec::IntoIter<Value>| {
            iter.next().ok_or_else(|| Error::UnexpectedJson {
                command: "list --all".to_owned(),
                expected: root_queries.len(),
                found: 0,
                output: String::new(),
            })
        };
        let encoders = next_root(&mut root_results)?;
        let timeline_shaders = next_root(&mut root_results)?;
        let shaders = next_root(&mut root_results)?;
        let commands = next_root(&mut root_results)?;
        let timeline_counters = if self.groups.is_empty() {
            Some(next_root(&mut root_results)?)
        } else {
            None
        };

        write_json(&self.out.join("timeline_encoders.json"), &encoders)?;
        write_json(&self.out.join("timeline_shaders.json"), &timeline_shaders)?;
        write_json(&self.out.join("shaders.json"), &shaders)?;

        let timeline_names = child_names(&timeline_shaders);
        eprintln!("fetching {} shader timelines", timeline_names.len());
        let mut comp_to_shader = HashMap::new();
        for name in &timeline_names {
            let destination = self.out.join(format!("shader__{name}.json"));
            if !destination.exists() {
                session.fetch(&["performance", "timeline", "shaders"], name, &destination)?;
            }
            if let Ok(bytes) = fs::read(&destination)
                && let Ok(parsed) = serde_json::from_slice::<Value>(&bytes)
                && let Some(shader_name) = parsed["name"].as_str()
            {
                comp_to_shader.insert(name.clone(), shader_name.to_owned());
            }
        }

        let encoder_names = child_names(&encoders);
        let encoder_paths: Vec<[&str; 5]> = encoder_names
            .iter()
            .map(|name| ["performance", "timeline", "encoders", name.as_str(), "shaders"])
            .collect();
        let encoder_queries: Vec<(&[&str], &str)> =
            encoder_paths.iter().map(|path| (path.as_slice(), "list --all")).collect();
        let encoder_listings = session.batch_json_best_effort(&encoder_queries)?;
        let encoder_shaders: Vec<EncoderShadersEntry> = encoder_names
            .iter()
            .zip(encoder_listings)
            .enumerate()
            .map(|(index, (encoder, listing))| {
                let ids = listing.as_ref().map(child_names).unwrap_or_default();
                let shader_names: Vec<String> = ids.iter().filter_map(|id| comp_to_shader.get(id).cloned()).collect();
                EncoderShadersEntry {
                    index: Some(index),
                    encoder: encoder.clone(),
                    ids: Some(ids),
                    shaders: (!shader_names.is_empty()).then_some(shader_names),
                }
            })
            .collect();
        let encoder_shaders_value = serde_json::to_value(&encoder_shaders)?;
        write_json(&self.out.join("encoder_shaders.json"), &encoder_shaders_value)?;

        let shader_limit = if self.top == 0 {
            usize::MAX
        } else {
            self.top
        };
        let shader_rows: Vec<&Value> =
            shaders["children"].as_array().into_iter().flatten().take(shader_limit).collect();
        let stat_cmds: Vec<(Value, String)> = shader_rows
            .iter()
            .filter_map(|row| {
                let name = row["name"].as_str()?;
                Some((row["values"][0]["value"].clone(), format!("info {name} --all")))
            })
            .collect();
        let stat_queries: Vec<(&[&str], &str)> =
            stat_cmds.iter().map(|(_, cmd)| (&["performance", "shaders"][..], cmd.as_str())).collect();
        let stat_infos = session.batch_json(&stat_queries)?;
        let statistics: Vec<Value> = stat_cmds
            .into_iter()
            .zip(stat_infos)
            .map(|((function, _), info)| json!({ "shader": function, "statistics": info }))
            .collect();
        write_json(&self.out.join("compiler_statistics.json"), &Value::Array(statistics))?;

        let groups = match timeline_counters {
            Some(ref listing) => child_names(listing),
            None => self.groups.clone(),
        };
        let group_paths: Vec<[&str; 4]> =
            groups.iter().map(|group| ["performance", "timeline", "counters", group.as_str()]).collect();
        let group_queries: Vec<(&[&str], &str)> =
            group_paths.iter().map(|path| (path.as_slice(), "list --all")).collect();
        let group_listings = session.batch_json(&group_queries)?;
        for (group, listing) in groups.iter().zip(group_listings) {
            let path = ["performance", "timeline", "counters", group.as_str()];
            let counters = child_names(&listing);
            eprintln!("fetching counter group {group} ({} counters)", counters.len());
            for counter in &counters {
                let destination = counters_directory.join(format!("{group}__{counter}.json"));
                if !destination.exists() {
                    session.fetch(&path, counter, &destination)?;
                }
            }
        }

        let dispatch_limit = if self.max_dispatches == 0 {
            usize::MAX
        } else {
            self.max_dispatches
        };
        let dispatches = dispatch_rows(&commands, dispatch_limit);
        let dispatch_paths: Vec<[&str; 5]> = dispatches
            .iter()
            .map(|&(name, _)| ["performance", "commands", name, "counters", "compute_kernel"])
            .collect();
        let dispatch_queries: Vec<(&[&str], &str)> =
            dispatch_paths.iter().map(|path| (path.as_slice(), "list --all")).collect();
        let dispatch_results = session.batch_json_best_effort(&dispatch_queries)?;
        let dispatch_counters: Vec<Value> = dispatches
            .iter()
            .zip(dispatch_results)
            .filter_map(|(&(name, summary), counters)| {
                counters.map(|counters| {
                    json!({
                        "dispatch": name,
                        "summary": summary,
                        "counters": counters,
                    })
                })
            })
            .collect();
        write_json(&self.out.join("dispatch_counters.json"), &Value::Array(dispatch_counters))?;

        if self.heatmaps > 0 {
            let mut heatmaps = Vec::new();
            for (name, summary) in dispatch_rows(&commands, self.heatmaps) {
                let path = ["performance", "commands", name, "heatmap", "compute"];
                let mut maps = Map::new();
                for cost_type in ["cost", "divergence"] {
                    if let Some(top100) = session.fetch_heatmap_top100(&path, cost_type)? {
                        maps.insert(cost_type.to_owned(), top100);
                    }
                }
                if !maps.is_empty() {
                    heatmaps.push(json!({
                        "dispatch": name,
                        "summary": summary,
                        "heatmaps": maps,
                    }));
                }
            }
            write_json(&self.out.join("heatmaps.json"), &Value::Array(heatmaps))?;
        }

        eprintln!("wrote {}", self.out.display());
        Ok(())
    }
}

fn dispatch_rows(
    commands: &Value,
    limit: usize,
) -> Vec<(&str, &Value)> {
    commands["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row["name"].as_str()?;
            name.starts_with("disp").then_some((name, &row["values"]))
        })
        .take(limit)
        .collect()
}

fn child_names(listing: &Value) -> Vec<String> {
    listing["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["name"].as_str().map(str::to_owned))
        .collect()
}

fn write_json(
    path: &Path,
    value: &Value,
) -> Result<(), Error> {
    fs::write(path, serde_json::to_vec(value)?).map_err(|source| Error::Write {
        path: path.to_owned(),
        source,
    })
}

#[derive(Debug, Args)]
pub struct ShadersArgs {
    /// Directory written by `metal-perf profile`
    directory: PathBuf,
    /// Shaders listed per encoder in plain-text mode (0 = all)
    #[arg(long, default_value_t = 25)]
    top: usize,
    /// Emit untruncated JSON for all encoders and shaders (including compiler statistics)
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct ShadersJsonReport<'a> {
    encoders: Vec<EncoderShadersReport<'a>>,
}

#[derive(Serialize)]
struct EncoderShadersReport<'a> {
    index: usize,
    name: String,
    begin_ns: Option<i64>,
    end_ns: Option<i64>,
    duration_ns: i64,
    kick_idle_gap_before_ns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    overlap_before_ns: Option<i64>,
    interval_span_ns: i64,
    summed_intervals_ns: i64,
    merged_intervals: usize,
    shaders: Vec<ShaderSummaryReport<'a>>,
}

#[derive(Serialize)]
struct ShaderSummaryReport<'a> {
    shader: String,
    total_ns: i64,
    share_pct: f64,
    intervals: usize,
    mean_interval_us: f64,
    compiler_statistics: Option<&'a Value>,
}

impl ShadersArgs {
    pub fn run(&self) -> Result<(), Error> {
        let profile = ProfileDirectory::load(&self.directory)?;
        if self.json {
            let encoders = profile
                .segments()
                .iter()
                .enumerate()
                .map(|(index, segment)| {
                    let (encoder, name, duration, span, busy) = segment_metrics(&profile, index, segment);
                    let shaders = aggregate_segment_shaders(segment)
                        .into_iter()
                        .map(|(shader, total_ns, intervals)| ShaderSummaryReport {
                            compiler_statistics: profile.compiler_statistics(&shader),
                            shader,
                            total_ns,
                            share_pct: 100.0 * total_ns as f64 / busy.max(1) as f64,
                            intervals,
                            mean_interval_us: total_ns as f64 / intervals as f64 / 1e3,
                        })
                        .collect();
                    EncoderShadersReport {
                        index,
                        name,
                        begin_ns: encoder.map(|enc| enc.begin_ns),
                        end_ns: encoder.map(|enc| enc.end_ns),
                        duration_ns: duration,
                        kick_idle_gap_before_ns: encoder.and_then(|enc| enc.kick_idle_gap_before_ns),
                        overlap_before_ns: encoder.and_then(|enc| enc.overlap_before_ns),
                        interval_span_ns: span,
                        summed_intervals_ns: busy,
                        merged_intervals: segment.len(),
                        shaders,
                    }
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&ShadersJsonReport {
                    encoders,
                })?
            );
            return Ok(());
        }

        let limit = if self.top == 0 {
            usize::MAX
        } else {
            self.top
        };
        for (index, segment) in profile.segments().iter().enumerate() {
            let (encoder, name, duration, span, busy) = segment_metrics(&profile, index, segment);
            let gap_suffix = encoder
                .and_then(|enc| {
                    enc.kick_idle_gap_before_ns
                        .filter(|&gap| gap > 0)
                        .map(|gap| format!(", kick gap {:.3} ms", gap as f64 / 1e6))
                        .or_else(|| {
                            enc.overlap_before_ns
                                .filter(|&overlap| overlap > 0)
                                .map(|overlap| format!(", overlap {:.3} ms", overlap as f64 / 1e6))
                        })
                })
                .unwrap_or_default();
            println!(
                "\n=== {name}: encoder {:.2} ms, interval span {:.2} ms, summed intervals {:.2} ms, merged intervals {}{gap_suffix}",
                duration as f64 / 1e6,
                span as f64 / 1e6,
                busy as f64 / 1e6,
                segment.len()
            );
            for (shader, total, count) in aggregate_segment_shaders(segment).into_iter().take(limit) {
                let statistics = profile.compiler_statistics(&shader).map_or_else(String::new, |statistics| {
                    format!(
                        "regs {:>3} spill {:>3}  ",
                        text(&statistics["Temp registers"]),
                        text(&statistics["Spilled bytes"])
                    )
                });
                println!(
                    "  {:8.3} ms {:5.1}%  intervals={count:<4}  mean interval {:9.1} us  {statistics}{}",
                    total as f64 / 1e6,
                    100.0 * total as f64 / busy.max(1) as f64,
                    total as f64 / count as f64 / 1e3,
                    truncate(&shader, NAME_WIDTH)
                );
            }
        }
        Ok(())
    }
}

fn segment_metrics<'a>(
    profile: &'a ProfileDirectory,
    index: usize,
    segment: &[directory::ShaderInterval],
) -> (Option<&'a directory::Encoder>, String, i64, i64, i64) {
    let busy: i64 = segment.iter().map(|interval| interval.end_ns - interval.begin_ns).sum();
    let span = segment.last().zip(segment.first()).map_or(0, |(last, first)| last.end_ns - first.begin_ns);
    let encoder = profile.encoder(index);
    let name = encoder.map_or_else(|| format!("segment {index}"), |enc| enc.name.clone());
    let duration = encoder.map_or(0, |enc| enc.end_ns - enc.begin_ns);
    (encoder, name, duration, span, busy)
}

fn aggregate_segment_shaders(segment: &[directory::ShaderInterval]) -> Vec<(String, i64, usize)> {
    let mut totals: HashMap<&str, (i64, usize)> = HashMap::new();
    for interval in segment {
        let total = totals.entry(interval.shader.as_str()).or_default();
        total.0 += interval.end_ns - interval.begin_ns;
        total.1 += 1;
    }
    let mut shaders: Vec<(String, i64, usize)> =
        totals.into_iter().map(|(shader, (total, count))| (shader.to_owned(), total, count)).collect();
    shaders.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    shaders
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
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
    #[arg(long = "group", required_unless_present_any = ["dispatches", "json"])]
    groups: Vec<ShaderGroup>,
    /// Print per-dispatch compute_kernel counters from dispatch_counters.json instead of timeline averages
    #[arg(long)]
    dispatches: bool,
    /// Regex over group/counter names [default: every fetched counter]
    #[arg(long)]
    counters: Option<Regex>,
    /// Measured GPU read bandwidth ceiling in GB/s for >=88% roofline saturation masking
    #[arg(long)]
    peak_bw_gbs: Option<f64>,
    /// Emit structured JSON with sample counts and M5 causal bottleneck diagnosis
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct CountersJsonReport {
    encoders: Vec<EncoderCountersReport>,
}

#[derive(Serialize)]
struct EncoderCountersReport {
    encoder_index: usize,
    encoder_name: String,
    groups: Vec<GroupCountersReport>,
}

#[derive(Serialize)]
struct GroupCountersReport {
    label: String,
    intervals: usize,
    counters: Vec<CounterValueReport>,
    diagnosis: CausalDiagnosis,
}

#[derive(Serialize)]
struct CounterValueReport {
    name: String,
    unit: Option<String>,
    mean: Option<f64>,
    samples: usize,
}

impl CountersArgs {
    pub fn run(&self) -> Result<(), Error> {
        let profile = ProfileDirectory::load(&self.directory)?;
        if self.dispatches {
            let dispatches = profile.dispatch_counters()?;
            if self.json {
                let filtered = filter_dispatch_counters(&dispatches, self.counters.as_ref());
                println!("{}", serde_json::to_string_pretty(&filtered)?);
            } else {
                print!("{}", format_dispatch_counters(&dispatches, self.counters.as_ref()));
            }
            return Ok(());
        }

        let encoder_indices: Vec<usize> = if self.all_encoders {
            if profile.encoder_count() == 0 {
                return Err(Error::NoEncoder {
                    index: 0,
                    count: 0,
                });
            }
            (0..profile.encoder_count()).collect()
        } else {
            if profile.encoder(self.encoder).is_none() {
                return Err(Error::NoEncoder {
                    index: self.encoder,
                    count: profile.encoder_count(),
                });
            }
            vec![self.encoder]
        };

        let groups = if self.groups.is_empty() {
            vec![ShaderGroup::all()?]
        } else {
            self.groups.clone()
        };

        let all_counters = profile.counters()?;
        let visible_counters: Vec<&(String, CounterSeries)> = all_counters
            .iter()
            .filter(|(name, _)| self.counters.as_ref().is_none_or(|pattern| pattern.is_match(name)))
            .collect();

        if self.json {
            let encoders = encoder_indices
                .into_iter()
                .filter_map(|index| {
                    let encoder = profile.encoder(index)?;
                    let group_reports = groups
                        .iter()
                        .map(|group| {
                            let spans = profile.encoder_spans(index, &group.pattern);
                            let diagnosis = CausalDiagnosis::analyze(&spans, &all_counters, self.peak_bw_gbs);
                            let counters = visible_counters
                                .iter()
                                .map(|(name, series)| {
                                    let (mean, samples) = series.window_mean(&spans);
                                    CounterValueReport {
                                        name: name.clone(),
                                        unit: series.unit.clone(),
                                        mean: mean.is_finite().then_some(mean),
                                        samples,
                                    }
                                })
                                .collect();
                            GroupCountersReport {
                                label: group.label.clone(),
                                intervals: spans.len(),
                                counters,
                                diagnosis,
                            }
                        })
                        .collect();
                    Some(EncoderCountersReport {
                        encoder_index: index,
                        encoder_name: encoder.name.clone(),
                        groups: group_reports,
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&CountersJsonReport {
                    encoders,
                })?
            );
            return Ok(());
        }

        let width = visible_counters.iter().map(|(name, _)| name.len()).max().unwrap_or(8).max(10);
        let unit_width = visible_counters
            .iter()
            .filter_map(|(_, series)| series.unit.as_deref())
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(11);

        for (pos, &index) in encoder_indices.iter().enumerate() {
            if pos > 0 {
                println!();
            }
            let Some(encoder) = profile.encoder(index) else {
                continue;
            };
            let columns: Vec<Vec<(f64, f64)>> =
                groups.iter().map(|group| profile.encoder_spans(index, &group.pattern)).collect();

            println!("encoder {index}: {}", encoder.name);
            println!(
                "interval counts are merged shader intervals; values are mean (samples); units are from capture metadata"
            );
            let header: String = groups
                .iter()
                .map(|group| format!("{:>COLUMN_WIDTH$}", truncate(&group.label, COLUMN_WIDTH - 1)))
                .collect();
            println!("{:width$} {:unit_width$}{header}", "counter", "unit");
            let intervals: String = columns.iter().map(|spans| format!("{:>COLUMN_WIDTH$}", spans.len())).collect();
            println!("{:width$} {:unit_width$}{intervals}", "intervals", "");
            for &(name, series) in &visible_counters {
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
            for (group, spans) in groups.iter().zip(&columns) {
                let diagnosis = CausalDiagnosis::analyze(spans, &all_counters, self.peak_bw_gbs);
                println!("{}", format_diagnosis(&group.label, &diagnosis));
            }
        }
        Ok(())
    }
}

fn format_diagnosis(
    label: &str,
    diagnosis: &CausalDiagnosis,
) -> String {
    let mut parts = vec![
        format!("action={}", diagnosis.causal_action),
        format!("mean_interval={:.1}us", diagnosis.mean_interval_us),
        format!("max_samples={}", diagnosis.max_samples),
    ];
    if let Some(read_bw) = diagnosis.read_bw_gbs {
        if let Some(pct) = diagnosis.bw_roofline_pct {
            let sat = if diagnosis.bw_saturated {
                ", saturated"
            } else {
                ""
            };
            parts.push(format!("read_bw={read_bw:.1}GB/s ({pct:.1}% peak{sat})"));
        } else {
            parts.push(format!("read_bw={read_bw:.1}GB/s"));
        }
    }
    if let Some(occ) = diagnosis.occupancy_pct {
        parts.push(format!("occupancy={occ:.1}%"));
    }
    if let Some(cause) = diagnosis.omu_dominant_cause {
        parts.push(format!("omu_cause={cause}"));
    }
    if let Some(spill) = diagnosis.stack_spill_read_gbs.filter(|&bw| bw > 0.0) {
        parts.push(format!("stack_spill_read={spill:.2}GB/s"));
    }
    if let Some((ref name, val)) = diagnosis.primary_limiter {
        parts.push(format!("limiter={name}:{val:.1}%"));
    }
    format!("diagnosis [{label}]: {}", parts.join(" "))
}

fn filter_dispatch_counters(
    data: &Value,
    filter: Option<&Regex>,
) -> Value {
    let Some(filter) = filter else {
        return data.clone();
    };
    let entries: Vec<Value> = data
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let mut updated = entry.clone();
            if let Some(children) = entry["counters"]["children"].as_array() {
                let kept: Vec<Value> = children
                    .iter()
                    .filter(|row| row["name"].as_str().is_some_and(|name| filter.is_match(name)))
                    .cloned()
                    .collect();
                if let Some(counters_obj) = updated.get_mut("counters").and_then(Value::as_object_mut) {
                    counters_obj.insert("children".to_owned(), Value::Array(kept));
                }
            }
            updated
        })
        .collect();
    Value::Array(entries)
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

    use crate::profile::{filter_dispatch_counters, format_dispatch_counters};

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

        let filtered = filter_dispatch_counters(&payload, filter.as_ref());
        assert_eq!(filtered[0]["counters"]["children"].as_array().map(Vec::len), Some(1));
    }
}
