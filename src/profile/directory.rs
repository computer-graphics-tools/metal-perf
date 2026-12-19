use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    str::FromStr,
};

use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::profile::{Error, ShaderSummaryReport, child_names};

const SPLIT_TOLERANCE_NS: i64 = 50;
const GIB_TO_GB: f64 = 1.073_741_824;

#[derive(Debug, Clone, Serialize)]
pub struct Encoder {
    pub name: String,
    pub begin_ns: i64,
    pub end_ns: i64,
    pub kick_idle_gap_before_ns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap_before_ns: Option<i64>,
}

impl Encoder {
    fn from_row(row: &Value) -> Option<Self> {
        let values = row["values"].as_array()?;
        let name = values.first()?["value"].as_str()?.trim_matches('"').to_owned();
        Some(Self {
            name,
            begin_ns: values.get(1)?["value"].as_i64()?,
            end_ns: values.get(2)?["value"].as_i64()?,
            kick_idle_gap_before_ns: None,
            overlap_before_ns: None,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Interval {
    pub begin_ns: i64,
    pub end_ns: i64,
}

#[derive(Deserialize)]
pub struct ShaderTimeline {
    pub name: String,
    pub intervals: Vec<Interval>,
}

fn merged_intervals(intervals: &mut [Interval]) -> Vec<Interval> {
    intervals.sort_by_key(|interval| interval.begin_ns);
    let mut merged: Vec<Interval> = Vec::with_capacity(intervals.len());
    for &interval in intervals.iter() {
        match merged.last_mut() {
            Some(last) if (interval.begin_ns - last.end_ns).abs() < SPLIT_TOLERANCE_NS => {
                last.end_ns = interval.end_ns;
            },
            _ => merged.push(interval),
        }
    }
    merged
}

#[derive(Clone, Debug)]
pub struct ShaderInterval {
    pub begin_ns: i64,
    pub end_ns: i64,
    pub shader: String,
    timeline: usize,
}

#[derive(Deserialize)]
pub struct CounterSample {
    pub t: f64,
    pub v: f64,
}

#[derive(Deserialize)]
pub struct CounterSeries {
    pub unit: Option<String>,
    pub samples: Vec<CounterSample>,
}

impl CounterSeries {
    pub fn window_mean(
        &self,
        spans: &[(f64, f64)],
    ) -> (f64, usize) {
        let mut sum = 0.0;
        let mut count = 0;
        for &(begin, end) in spans {
            let first = self.samples.partition_point(|sample| sample.t < begin);
            let last = self.samples.partition_point(|sample| sample.t <= end);
            for sample in &self.samples[first..last.max(first)] {
                sum += sample.v;
                count += 1;
            }
        }
        (
            if count == 0 {
                f64::NAN
            } else {
                sum / count as f64
            },
            count,
        )
    }
}

#[derive(Clone, Debug)]
pub struct ShaderGroup {
    pub label: String,
    pub pattern: Regex,
}

impl ShaderGroup {
    pub fn all() -> Result<Self, Error> {
        Ok(Self {
            label: "all".to_owned(),
            pattern: Regex::new(".*")?,
        })
    }
}

impl FromStr for ShaderGroup {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (label, pattern) = text.split_once('=').ok_or_else(|| Error::GroupSyntax(text.to_owned()))?;
        if label.is_empty() {
            return Err(Error::GroupSyntax(text.to_owned()));
        }
        Ok(Self {
            label: label.to_owned(),
            pattern: Regex::new(pattern)?,
        })
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EncoderShadersEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    pub encoder: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shaders: Option<Vec<String>>,
}

impl EncoderShadersEntry {
    pub fn from_listing(
        index: usize,
        encoder: &str,
        listing: Option<&Value>,
    ) -> Self {
        // The encoder's compN IDs restart at zero. Read the names from that same listing.
        let names: Vec<String> = listing
            .and_then(|row| row["children"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|row| row["values"][0]["value"].as_str().map(str::to_owned))
            .collect();
        Self {
            index: Some(index),
            encoder: encoder.to_owned(),
            ids: Some(listing.map(child_names).unwrap_or_default()),
            shaders: (!names.is_empty()).then_some(names),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CausalDiagnosis {
    pub mean_interval_us: f64,
    pub max_samples: usize,
    pub aliased: bool,
    pub read_bw_gbs: Option<f64>,
    pub write_bw_gbs: Option<f64>,
    pub bw_roofline_pct: Option<f64>,
    pub bw_saturated: bool,
    pub occupancy_pct: Option<f64>,
    pub omu_target_pct: Option<f64>,
    pub omu_dominant_cause: Option<&'static str>,
    pub nax_utilization_pct: Option<f64>,
    pub nax_limiter_pct: Option<f64>,
    pub nax_stall_pct: Option<f64>,
    pub stack_spill_read_gbs: Option<f64>,
    pub primary_limiter: Option<(String, f64)>,
    pub causal_action: &'static str,
}

impl CausalDiagnosis {
    pub fn analyze(
        spans: &[(f64, f64)],
        counters: &[(String, CounterSeries)],
        peak_bw_gbs: Option<f64>,
    ) -> Self {
        let mean_interval_us = if spans.is_empty() {
            0.0
        } else {
            spans.iter().map(|&(begin, end)| (end - begin).max(0.0)).sum::<f64>() / spans.len() as f64 / 1e3
        };

        let mut max_samples = 0usize;
        let mut read_bw_gbs = None;
        let mut write_bw_gbs = None;
        let mut stack_spill_read_gbs = None;
        let mut stack_read_pct = None;
        let mut occupancy_pct = None;
        let mut omu_target_pct = None;
        let mut nax_utilization_pct = None;
        let mut nax_limiter_pct = None;
        let mut primary_limiter: Option<(String, f64)> = None;
        let mut reg_influence: Option<f64> = None;
        let mut l1_influence: Option<f64> = None;
        let mut mem_influence: Option<f64> = None;

        for (name, series) in counters {
            let (mean, count) = series.window_mean(spans);
            max_samples = max_samples.max(count);
            if !mean.is_finite() {
                continue;
            }
            let metric = name.rsplit_once('/').map_or(name.as_str(), |(_, tail)| tail);
            let unit = series.unit.as_deref();
            match metric {
                "gpu_read_bandwidth" => read_bw_gbs = Some(to_si_gbs(mean, unit)),
                "gpu_write_bandwidth" => write_bw_gbs = Some(to_si_gbs(mean, unit)),
                "stack_l1_read_bandwidth" => stack_spill_read_gbs = Some(to_si_gbs(mean, unit)),
                "stack_l1_read_accesses" if unit == Some("Percentage of Total L1 Read Accesses") => {
                    stack_read_pct = Some(mean);
                },
                "kernel_occupancy" => occupancy_pct = Some(mean),
                "occupancy_manager_target" => omu_target_pct = Some(mean),
                "neural_accelerator_utilization" => nax_utilization_pct = Some(mean),
                "neural_accelerator_limiter" => nax_limiter_pct = Some(mean),
                "register_pressure_influence" => reg_influence = Some(mean),
                "register_pressure_influence_normalized" => {
                    if reg_influence.is_none() {
                        reg_influence = Some(mean);
                    }
                },
                "l1_cache_pressure_influence" | "l1_pressure_influence" => l1_influence = Some(mean),
                "l1_cache_pressure_influence_normalized" | "l1_pressure_influence_normalized" => {
                    if l1_influence.is_none() {
                        l1_influence = Some(mean);
                    }
                },
                "memory_request_stalls_influence" => mem_influence = Some(mean),
                "memory_request_stalls_influence_normalized" if mem_influence.is_none() => {
                    mem_influence = Some(mean);
                },
                _ => {},
            }
            if metric.ends_with("_limiter") && primary_limiter.as_ref().is_none_or(|(_, current)| mean > *current) {
                primary_limiter = Some((name.clone(), mean));
            }
        }

        let aliased = max_samples < 3 || mean_interval_us < 20.0;
        let bw_roofline_pct = match (read_bw_gbs, peak_bw_gbs) {
            (Some(read), Some(peak)) if peak > 0.0 => Some(read / peak * 100.0),
            _ => None,
        };
        let bw_saturated = bw_roofline_pct.is_some_and(|pct| pct >= 88.0);
        let omu_dominant_cause = [
            ("register_pressure", reg_influence),
            ("l1_cache_pressure", l1_influence),
            ("memory_request_stalls", mem_influence),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.filter(|v| *v > 0.0).map(|v| (label, v)))
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(label, _)| label);

        let nax_stall_pct = match (nax_limiter_pct, nax_utilization_pct) {
            (Some(limiter), Some(util)) => Some((limiter - util).max(0.0)),
            _ => None,
        };

        let mut diagnosis = Self {
            mean_interval_us,
            max_samples,
            aliased,
            read_bw_gbs,
            write_bw_gbs,
            bw_roofline_pct,
            bw_saturated,
            occupancy_pct,
            omu_target_pct,
            omu_dominant_cause,
            nax_utilization_pct,
            nax_limiter_pct,
            nax_stall_pct,
            stack_spill_read_gbs,
            primary_limiter,
            causal_action: "",
        };
        diagnosis.causal_action = diagnosis.decide_causal_action(stack_read_pct);
        diagnosis
    }

    fn decide_causal_action(
        &self,
        stack_read_pct: Option<f64>,
    ) -> &'static str {
        if self.aliased {
            return "aliased_inspect_dispatches";
        }
        if self.bw_saturated {
            return "roofline_saturated_reduce_bytes";
        }
        // Even kernels with no ordinary spills can read the stack. Keep the measured
        // bandwidth but don't rank sub-1% L1 traffic ahead of the other limiters.
        if self.stack_spill_read_gbs.is_some_and(|bw| bw > 0.0) && stack_read_pct.is_none_or(|pct| pct >= 1.0) {
            return "eliminate_stack_spills";
        }
        let omu_throttled = self.omu_target_pct.is_some_and(|target| target < 100.0)
            || (self.omu_target_pct.is_none() && self.occupancy_pct.is_some_and(|occ| occ < 50.0));
        if omu_throttled && let Some(cause) = self.omu_dominant_cause {
            return match cause {
                "register_pressure" => "reduce_register_pressure",
                "l1_cache_pressure" => "reduce_l1_cache_pressure",
                "memory_request_stalls" => "reduce_memory_stalls",
                _ => "inspect_occupancy_manager",
            };
        }
        if self.nax_stall_pct.is_some_and(|stall| stall >= 15.0)
            || (self.nax_utilization_pct.is_some_and(|util| util > 0.0 && util < 40.0)
                && self.nax_limiter_pct.is_some_and(|limiter| limiter < 50.0))
        {
            return "unstarve_nax_operand_prep";
        }
        if let Some((limiter_name, limiter_val)) = &self.primary_limiter {
            if *limiter_val <= 0.0 {
                return "no_dominant_bottleneck";
            }
            let lower = limiter_name.to_ascii_lowercase();
            if lower.contains("instruction_throughput")
                || lower.contains("shader_core")
                || lower.contains("alu")
                || lower.contains("f16")
                || lower.contains("f32")
            {
                return "reduce_instruction_issue";
            }
            if lower.contains("last_level_cache")
                || lower.contains("l1_cache")
                || lower.contains("l2")
                || lower.contains("mmu")
                || lower.contains("address_generation")
            {
                return "optimize_cache_or_locality";
            }
            if lower.contains("launch") {
                return "reduce_launch_overhead";
            }
            return "inspect_primary_limiter";
        }
        if self.read_bw_gbs.is_some() || self.occupancy_pct.is_some() {
            return "no_dominant_bottleneck";
        }
        "insufficient_counters"
    }
}

fn to_si_gbs(
    value: f64,
    unit: Option<&str>,
) -> f64 {
    let uses_decimal_gb = unit.is_some_and(|text| {
        let lower = text.to_ascii_lowercase();
        lower.contains("gb") && !lower.contains("gib")
    });
    if uses_decimal_gb {
        value
    } else {
        value * GIB_TO_GB
    }
}

pub struct ProfileDirectory {
    path: PathBuf,
    encoders: Vec<Encoder>,
    segments: Vec<Vec<ShaderInterval>>,
    aligned_to_encoder_time: bool,
    compiler_statistics: Vec<Option<Value>>,
}

impl ProfileDirectory {
    pub fn load(path: &Path) -> Result<Self, Error> {
        let encoders_path = path.join("timeline_encoders.json");
        let listing: Value = read_json(&encoders_path)?;
        let mut encoders = listing["children"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Encoder::from_row)
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Layout {
                path: encoders_path,
                reason: "an encoder row lacks a name, begin or end",
            })?;

        for index in 1..encoders.len() {
            let delta = encoders[index].begin_ns - encoders[index - 1].end_ns;
            encoders[index].kick_idle_gap_before_ns = Some(delta.max(0));
            encoders[index].overlap_before_ns = (delta < 0).then_some(-delta);
        }

        let mut timelines: Vec<ShaderTimeline> = Vec::new();
        let mut ids = Vec::new();
        for entry in list_directory(path)? {
            if entry.extension().is_some_and(|ext| ext == "json")
                && let Some(id) = entry.file_stem().and_then(|s| s.to_str()).and_then(|s| s.strip_prefix("shader__"))
            {
                ids.push(id.to_owned());
                timelines.push(read_json(&entry)?);
            }
        }
        if timelines.is_empty() {
            return Err(Error::NoShaders(path.to_owned()));
        }

        let compiler_statistics = timeline_statistics(path, &ids, &timelines)?;
        let encoder_shaders_path = path.join("encoder_shaders.json");
        let (segments, aligned_to_encoder_time) = if encoder_shaders_path.exists() {
            let entries: Vec<EncoderShadersEntry> = read_json(&encoder_shaders_path)?;
            (align_with_encoder_shaders(&encoders, &timelines, &entries), true)
        } else {
            let mut intervals: Vec<ShaderInterval> = timelines
                .into_iter()
                .enumerate()
                .flat_map(|(timeline, mut item)| {
                    let shader = item.name;
                    merged_intervals(&mut item.intervals).into_iter().map(move |interval| ShaderInterval {
                        begin_ns: interval.begin_ns,
                        end_ns: interval.end_ns,
                        shader: shader.clone(),
                        timeline,
                    })
                })
                .collect();
            if intervals.is_empty() {
                return Err(Error::NoShaders(path.to_owned()));
            }
            intervals.sort_by_key(|interval| interval.begin_ns);
            (split_at_largest_gaps(intervals, encoders.len()), false)
        };

        Ok(Self {
            path: path.to_owned(),
            encoders,
            segments,
            aligned_to_encoder_time,
            compiler_statistics,
        })
    }

    pub fn segments(&self) -> &[Vec<ShaderInterval>] {
        &self.segments
    }

    pub fn encoder(
        &self,
        index: usize,
    ) -> Option<&Encoder> {
        self.encoders.get(index)
    }

    pub fn encoder_count(&self) -> usize {
        self.encoders.len()
    }

    pub fn shader_summaries<'a>(
        &'a self,
        segment: &'a [ShaderInterval],
        busy: i64,
    ) -> Vec<ShaderSummaryReport<'a>> {
        let mut totals = BTreeMap::new();
        for interval in segment {
            let entry = totals.entry(interval.timeline).or_insert_with(|| ShaderSummaryReport {
                shader: &interval.shader,
                compiler_statistics: self.compiler_statistics[interval.timeline].as_ref(),
                ..Default::default()
            });
            entry.intervals += 1;
            entry.total_ns += interval.end_ns - interval.begin_ns;
        }
        let mut shaders: Vec<_> = totals.into_values().collect();
        for shader in &mut shaders {
            shader.mean_interval_us = shader.total_ns as f64 / shader.intervals as f64 / 1e3;
            shader.share_pct = 100.0 * shader.total_ns as f64 / busy.max(1) as f64;
        }
        shaders.sort_by_key(|shader| (Reverse(shader.total_ns), shader.shader));
        shaders
    }

    pub fn encoder_spans(
        &self,
        encoder_index: usize,
        pattern: &Regex,
    ) -> Vec<(f64, f64)> {
        let Some(encoder) = self.encoders.get(encoder_index) else {
            return Vec::new();
        };
        let Some(segment) = self.segments.get(encoder_index) else {
            return Vec::new();
        };
        let offset = if self.aligned_to_encoder_time {
            0.0
        } else {
            segment.first().map_or(0.0, |first| (encoder.begin_ns - first.begin_ns) as f64)
        };
        segment
            .iter()
            .filter(|interval| pattern.is_match(&interval.shader))
            .map(|interval| (interval.begin_ns as f64 + offset, interval.end_ns as f64 + offset))
            .collect()
    }

    pub fn counters(&self) -> Result<Vec<(String, CounterSeries)>, Error> {
        let directory = self.path.join("counters");
        let mut counters = Vec::new();
        for path in list_directory(&directory)? {
            let Some(stem) = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
                continue;
            };
            if path.extension().is_some_and(|extension| extension == "json") {
                let mut series: CounterSeries = read_json(&path)?;
                series.samples.sort_by(|left, right| left.t.total_cmp(&right.t));
                counters.push((stem.replacen("__", "/", 1), series));
            }
        }
        counters.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(counters)
    }

    pub fn dispatch_counters(&self) -> Result<Value, Error> {
        let path = self.path.join("dispatch_counters.json");
        if !path.exists() {
            return Err(Error::NoDispatchCounters(self.path.clone()));
        }
        read_json(&path)
    }
}

fn pipeline_key(row: &Value) -> Option<(&str, &str)> {
    let values = &row["values"];
    Some((values[0]["value"].as_str()?, values[1]["value"].as_str()?))
}

fn timeline_statistics(
    path: &Path,
    ids: &[String],
    timelines: &[ShaderTimeline],
) -> Result<Vec<Option<Value>>, Error> {
    let stats_path = path.join("compiler_statistics.json");
    if !stats_path.exists() {
        return Ok(vec![None; ids.len()]);
    }
    let stats: Vec<Value> = read_json(&stats_path)?;
    let listing = |name: &str| {
        let file = path.join(name);
        if file.exists() {
            read_json(&file)
        } else {
            Ok(Value::Null)
        }
    };
    // gpudebug orders the compiler list by cost and the timeline by start time.
    // The local compN labels can differ for the same pipeline.
    let compiled = listing("shaders.json")?;
    let timed = listing("timeline_shaders.json")?;
    let mut by_pipeline = HashMap::new();
    let rows = compiled["children"].as_array().into_iter().flatten().filter(|row| row["name"].is_string());
    for (index, row) in rows.enumerate() {
        if let Some(key) = pipeline_key(row) {
            by_pipeline.entry(key).and_modify(|slot| *slot = None).or_insert(stats.get(index));
        }
    }
    let mut by_id = HashMap::new();
    for row in timed["children"].as_array().into_iter().flatten() {
        if let (Some(id), Some(key)) = (row["name"].as_str(), pipeline_key(row)) {
            by_id.insert(id, key);
        }
    }
    Ok(ids
        .iter()
        .zip(timelines)
        .map(|(id, timeline)| {
            let row = if let Some(key) = by_id.get(id.as_str()) {
                by_pipeline.get(key).copied().flatten()?
            } else {
                if timelines.iter().filter(|other| other.name == timeline.name).count() != 1 {
                    return None;
                }
                let mut matches = stats.iter().filter(|row| row["shader"] == timeline.name);
                let row = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                row
            };
            (row["shader"] == timeline.name).then(|| row["statistics"].clone())
        })
        .collect())
}

fn align_with_encoder_shaders(
    encoders: &[Encoder],
    timelines: &[ShaderTimeline],
    entries: &[EncoderShadersEntry],
) -> Vec<Vec<ShaderInterval>> {
    let mut segments = vec![Vec::new(); encoders.len()];
    if encoders.is_empty() {
        return segments;
    }

    let entry_by_index: HashMap<usize, &EncoderShadersEntry> =
        entries.iter().filter_map(|entry| entry.index.map(|index| (index, entry))).collect();
    let entry_by_name: HashMap<&str, &EncoderShadersEntry> =
        entries.iter().map(|entry| (entry.encoder.as_str(), entry)).collect();
    let listings: Vec<_> = encoders
        .iter()
        .enumerate()
        .map(|(index, encoder)| {
            entry_by_index
                .get(&index)
                .copied()
                .or_else(|| entry_by_name.get(encoder.name.as_str()).copied())
                .or_else(|| (entries.len() == encoders.len()).then(|| &entries[index]))
        })
        .collect();

    let Some(first) = timelines.iter().flat_map(|item| &item.intervals).map(|span| span.begin_ns).min() else {
        return segments;
    };
    // Keep absolute multi-encoder timestamps. Older captures may use a separate shader clock.
    let offset = if encoders.len() > 1 && encoders.iter().any(|enc| (enc.begin_ns..enc.end_ns).contains(&first)) {
        0
    } else {
        let anchor = listings.iter().position(|entry| {
            entry.is_some_and(|entry| {
                entry.ids.as_ref().is_some_and(|ids| !ids.is_empty())
                    || entry.shaders.as_ref().is_some_and(|names| !names.is_empty())
            })
        });
        encoders[anchor.unwrap_or(0)].begin_ns - first
    };

    for (index, timeline) in timelines.iter().enumerate() {
        // Old profiles derived names from local IDs. Use names only to break ties between overlapping windows.
        let named: Vec<_> = listings
            .iter()
            .map(|entry| entry.and_then(|e| e.shaders.as_ref()).is_some_and(|names| names.contains(&timeline.name)))
            .collect();
        let mut windows = vec![Vec::new(); encoders.len()];
        for interval in &timeline.intervals {
            let begin_ns = interval.begin_ns + offset;
            let end_ns = interval.end_ns + offset;
            let mid = begin_ns + (end_ns - begin_ns) / 2;
            let target = encoders.iter().enumerate().max_by_key(|&(index, enc)| {
                // A zero-duration event still belongs to one half-open encoder window.
                let overlap = end_ns.max(begin_ns + 1).min(enc.end_ns) - begin_ns.max(enc.begin_ns);
                let center = enc.begin_ns + (enc.end_ns - enc.begin_ns) / 2;
                (overlap, named[index], Reverse(mid.abs_diff(center)))
            });
            if let Some((index, _)) = target {
                windows[index].push(Interval {
                    begin_ns,
                    end_ns,
                });
            }
        }
        for (segment, mut intervals) in segments.iter_mut().zip(windows) {
            segment.extend(merged_intervals(&mut intervals).into_iter().map(|interval| ShaderInterval {
                begin_ns: interval.begin_ns,
                end_ns: interval.end_ns,
                shader: timeline.name.clone(),
                timeline: index,
            }));
        }
    }
    for segment in &mut segments {
        segment.sort_by_key(|interval| interval.begin_ns);
    }
    segments
}

fn split_at_largest_gaps(
    intervals: Vec<ShaderInterval>,
    count: usize,
) -> Vec<Vec<ShaderInterval>> {
    if count <= 1 || intervals.len() < 2 {
        return vec![intervals];
    }
    let mut gaps: Vec<(i64, usize)> =
        intervals.windows(2).enumerate().map(|(index, pair)| (pair[1].begin_ns - pair[0].end_ns, index)).collect();
    gaps.sort_by(|left, right| right.cmp(left));
    let mut cuts: Vec<usize> = gaps.into_iter().take(count - 1).map(|(_, index)| index + 1).collect();
    cuts.sort_unstable();
    let mut segments = Vec::with_capacity(count);
    let mut rest = intervals;
    for cut in cuts.into_iter().rev() {
        segments.push(rest.split_off(cut));
    }
    segments.push(rest);
    segments.reverse();
    segments
}

fn list_directory(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let read = |source| Error::Read {
        path: path.to_owned(),
        source,
    };
    fs::read_dir(path).map_err(read)?.map(|entry| entry.map(|entry| entry.path()).map_err(read)).collect()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let bytes = fs::read(path).map_err(|source| Error::Read {
        path: path.to_owned(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| Error::Parse {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, process};

    use serde_json::json;

    use crate::profile::directory::{
        CausalDiagnosis, CounterSample, CounterSeries, Encoder, EncoderShadersEntry, Interval, ProfileDirectory,
        ShaderInterval, ShaderTimeline, align_with_encoder_shaders, merged_intervals, split_at_largest_gaps,
    };

    fn series(
        unit: Option<&str>,
        samples: &[(f64, f64)],
    ) -> CounterSeries {
        CounterSeries {
            unit: unit.map(str::to_owned),
            samples: samples
                .iter()
                .map(|&(t, v)| CounterSample {
                    t,
                    v,
                })
                .collect(),
        }
    }

    #[test]
    fn splits_the_timeline_at_the_largest_gaps() {
        let shader = "kernel".to_owned();
        let intervals = [(0, 10), (12, 20), (500, 510), (511, 520), (9000, 9010)]
            .map(|(begin_ns, end_ns)| ShaderInterval {
                begin_ns,
                end_ns,
                shader: shader.clone(),
                timeline: 0,
            })
            .to_vec();
        let segments = split_at_largest_gaps(intervals, 3);
        let lengths: Vec<usize> = segments.iter().map(Vec::len).collect();
        assert_eq!(lengths, [2, 2, 1]);
        assert_eq!(segments[1][0].begin_ns, 500);
    }

    #[test]
    fn merges_intervals_less_than_50_ns_apart() {
        let mut intervals = [
            Interval {
                begin_ns: 1000,
                end_ns: 1500,
            },
            Interval {
                begin_ns: 0,
                end_ns: 400,
            },
            Interval {
                begin_ns: 420,
                end_ns: 900,
            },
        ];
        assert_eq!(
            merged_intervals(&mut intervals),
            vec![
                Interval {
                    begin_ns: 0,
                    end_ns: 900,
                },
                Interval {
                    begin_ns: 1000,
                    end_ns: 1500,
                },
            ]
        );
    }

    #[test]
    fn averages_samples_inside_the_spans() {
        let series = CounterSeries {
            unit: Some("Count".to_owned()),
            samples: (0..10)
                .map(|index| CounterSample {
                    t: index as f64 * 10.0,
                    v: index as f64,
                })
                .collect(),
        };
        assert_eq!(series.window_mean(&[(10.0, 30.0), (85.0, 95.0)]), (3.75, 4));
        let (mean, count) = series.window_mean(&[(1.0, 2.0)]);
        assert!(mean.is_nan());
        assert_eq!(count, 0);
    }

    #[test]
    fn preserves_capture_units_and_missing_status() {
        let series: CounterSeries =
            serde_json::from_str(r#"{"unit":"GiB / Second","samples":[{"t":10,"v":2},{"t":20,"v":4}]}"#).unwrap();
        assert_eq!(series.unit.as_deref(), Some("GiB / Second"));
        assert_eq!(series.window_mean(&[(10.0, 20.0)]), (3.0, 2));
        let missing: CounterSeries = serde_json::from_str(r#"{"samples":[]}"#).unwrap();
        assert_eq!(missing.unit, None);
    }

    #[test]
    fn detects_aps_nyquist_aliasing() {
        let few_samples = vec![(
            "instruction_throughput/instruction_throughput_limiter".to_owned(),
            series(Some("%"), &[(10.0, 80.0), (30.0, 82.0)]),
        )];
        let diag_few = CausalDiagnosis::analyze(&[(0.0, 50_000.0)], &few_samples, Some(500.0));
        assert!(diag_few.aliased);
        assert_eq!(diag_few.max_samples, 2);
        assert_eq!(diag_few.causal_action, "aliased_inspect_dispatches");

        let short_kernel = vec![(
            "instruction_throughput/instruction_throughput_limiter".to_owned(),
            series(Some("%"), &[(1.0, 75.0), (5.0, 75.0), (10.0, 75.0), (15.0, 75.0)]),
        )];
        let diag_short = CausalDiagnosis::analyze(&[(0.0, 18_000.0)], &short_kernel, Some(500.0));
        assert!(diag_short.aliased);
        assert!(diag_short.mean_interval_us < 20.0);
        assert_eq!(diag_short.causal_action, "aliased_inspect_dispatches");
    }

    #[test]
    fn masks_saturated_kernels_at_or_above_88_percent_bandwidth() {
        let counters = vec![
            (
                "bandwidth/gpu_read_bandwidth".to_owned(),
                series(Some("GiB / Second"), &[(10.0, 100.0), (30.0, 100.0), (50.0, 100.0)]),
            ),
            (
                "l1_read_bandwidth/stack_l1_read_bandwidth".to_owned(),
                series(Some("GiB/s"), &[(10.0, 4.0), (30.0, 4.0), (50.0, 4.0)]),
            ),
            (
                "instruction_throughput/instruction_throughput_limiter".to_owned(),
                series(Some("%"), &[(10.0, 70.0), (30.0, 70.0), (50.0, 70.0)]),
            ),
        ];
        // 100 GiB/s * 1.073741824 = 107.374 GB/s -> 89.48% of 120.0 GB/s (>= 88%)
        let diag = CausalDiagnosis::analyze(&[(0.0, 60_000.0)], &counters, Some(120.0));
        assert!(!diag.aliased);
        assert!(diag.bw_saturated);
        assert!(diag.bw_roofline_pct.is_some_and(|pct| pct >= 88.0));
        assert_eq!(diag.causal_action, "roofline_saturated_reduce_bytes");
    }

    #[test]
    fn ranks_stack_reads_by_their_share_of_l1_accesses() {
        let mut counters = vec![
            (
                "bandwidth/gpu_read_bandwidth".to_owned(),
                series(Some("GiB / Second"), &[(10.0, 40.0), (30.0, 40.0), (50.0, 40.0)]),
            ),
            (
                "l1_read_bandwidth/stack_l1_read_bandwidth".to_owned(),
                series(Some("GiB/s"), &[(10.0, 2.5), (30.0, 2.5), (50.0, 2.5)]),
            ),
            ("occupancy/kernel_occupancy".to_owned(), series(Some("%"), &[(10.0, 30.0), (30.0, 30.0), (50.0, 30.0)])),
            (
                "occupancy_manager/occupancy_manager_target".to_owned(),
                series(Some("%"), &[(10.0, 60.0), (30.0, 60.0), (50.0, 60.0)]),
            ),
            (
                "occupancy_target_influences/register_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 80.0), (30.0, 80.0), (50.0, 80.0)]),
            ),
            (
                "instruction_throughput/instruction_throughput_limiter".to_owned(),
                series(Some("%"), &[(10.0, 90.0), (30.0, 90.0), (50.0, 90.0)]),
            ),
        ];
        let diag = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
        assert!(!diag.aliased);
        assert!(!diag.bw_saturated);
        assert!(diag.stack_spill_read_gbs.is_some_and(|bw| bw > 0.0));
        assert_eq!(diag.causal_action, "eliminate_stack_spills");
        for (share, expected) in [(0.00554, "reduce_register_pressure"), (1.0, "eliminate_stack_spills")] {
            counters.push((
                "l1_cache_reads/stack_l1_read_accesses".to_owned(),
                series(Some("Percentage of Total L1 Read Accesses"), &[(10.0, share), (30.0, share), (50.0, share)]),
            ));
            let measured = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
            assert_eq!(measured.stack_spill_read_gbs, diag.stack_spill_read_gbs);
            assert_eq!(measured.causal_action, expected);
            counters.pop();
        }
    }

    #[test]
    fn identifies_omu_dominant_cause() {
        let counters = vec![
            ("occupancy/kernel_occupancy".to_owned(), series(Some("%"), &[(10.0, 45.0), (30.0, 45.0), (50.0, 45.0)])),
            (
                "occupancy_manager/occupancy_manager_target".to_owned(),
                series(Some("%"), &[(10.0, 62.0), (30.0, 62.0), (50.0, 62.0)]),
            ),
            (
                "occupancy_target_influences/register_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 20.0), (30.0, 20.0), (50.0, 20.0)]),
            ),
            (
                "occupancy_target_influences/l1_cache_pressure_influence".to_owned(),
                series(Some("%"), &[(10.0, 75.0), (30.0, 75.0), (50.0, 75.0)]),
            ),
            (
                "occupancy_target_influences/memory_request_stalls_influence".to_owned(),
                series(Some("%"), &[(10.0, 15.0), (30.0, 15.0), (50.0, 15.0)]),
            ),
        ];
        let diag = CausalDiagnosis::analyze(&[(0.0, 80_000.0)], &counters, Some(500.0));
        assert_eq!(diag.omu_dominant_cause, Some("l1_cache_pressure"));
        assert_eq!(diag.causal_action, "reduce_l1_cache_pressure");
    }

    #[test]
    fn keeps_intervals_separate_across_encoders_and_same_named_timelines() {
        let encoders = [(0, 100), (100, 200), (100, 200)].map(|(begin_ns, end_ns)| Encoder {
            name: "compute".to_owned(),
            begin_ns,
            end_ns,
            kick_idle_gap_before_ns: None,
            overlap_before_ns: None,
        });
        let entries = [(0, "gemm"), (1, "gemm"), (2, "other")].map(|(index, name)| {
            let listing = json!({ "children": [{ "name": "comp0", "values": [{"value": name}] }] });
            EncoderShadersEntry::from_listing(index, "compute", Some(&listing))
        });
        let timelines = [vec![(70, 100), (100, 120)], vec![(120, 150)]].map(|spans| ShaderTimeline {
            name: "gemm".to_owned(),
            intervals: spans
                .into_iter()
                .map(|(begin_ns, end_ns)| Interval {
                    begin_ns,
                    end_ns,
                })
                .collect(),
        });
        let segments = align_with_encoder_shaders(&encoders, &timelines, &entries);
        assert_eq!(segments[0].len(), 1);
        assert_eq!(segments[0][0].begin_ns, 70);
        assert_eq!(segments[1].len(), 2);
        assert_eq!(segments[1][0].begin_ns, 100);
        assert_eq!(segments[1][1].begin_ns, 120);
        assert_ne!(segments[1][0].timeline, segments[1][1].timeline);
        assert!(segments[2].is_empty());
    }

    #[test]
    fn aligns_empty_encoder_without_shifting_subsequent_encoders() {
        let root: PathBuf = std::env::temp_dir().join(format!("metal-perf-test-align-{}", process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        fs::write(
            root.join("timeline_encoders.json"),
            serde_json::to_vec(&json!({
                "children": [
                    { "name": "ce0", "values": [{ "value": "\"enc0\"" }, { "value": 0 }, { "value": 40_000 }] },
                    { "name": "ce1", "values": [{ "value": "\"enc1\"" }, { "value": 50_000 }, { "value": 53_000 }] },
                    { "name": "ce2", "values": [{ "value": "\"enc2\"" }, { "value": 70_000 }, { "value": 120_000 }] }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        fs::write(
            root.join("encoder_shaders.json"),
            serde_json::to_vec(&json!([
                { "encoder": "enc0", "ids": ["comp0"], "shaders": ["k0"] },
                { "encoder": "enc1", "ids": [], "shaders": [] },
                { "encoder": "enc2", "ids": ["comp0"], "shaders": ["k0"] }
            ]))
            .unwrap(),
        )
        .unwrap();

        fs::write(
            root.join("shader__comp0.json"),
            serde_json::to_vec(&json!({
                "name": "k0",
                "intervals": [{ "begin_ns": 1_000_000, "end_ns": 1_035_000 }]
            }))
            .unwrap(),
        )
        .unwrap();

        fs::write(
            root.join("shader__comp50.json"),
            serde_json::to_vec(&json!({
                "name": "k2",
                "intervals": [{ "begin_ns": 1_072_000, "end_ns": 1_118_000 }]
            }))
            .unwrap(),
        )
        .unwrap();

        let pipeline = |name, state| json!({ "name": name, "values": [{"value": "k0"}, {"value": state}] });
        for (file, rows) in [
            ("timeline_shaders.json", [pipeline("comp0", "@cps0"), pipeline("comp1", "@cps1")]),
            ("shaders.json", [pipeline("comp0", "@cps1"), pipeline("comp1", "@cps0")]),
        ] {
            fs::write(root.join(file), json!({"children": rows}).to_string()).unwrap();
        }
        fs::write(
            root.join("shader__comp1.json"),
            r#"{"name":"k0","intervals":[{"begin_ns":1035000,"end_ns":1039000}]}"#,
        )
        .unwrap();
        fs::write(
            root.join("compiler_statistics.json"),
            r#"[{"shader":"k0","statistics":{"regs":90}},{"shader":"k0","statistics":{"regs":96}}]"#,
        )
        .unwrap();
        let dir = ProfileDirectory::load(&root).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert_eq!(dir.encoder_count(), 3);
        assert_eq!(dir.encoder(1).unwrap().kick_idle_gap_before_ns, Some(10_000));
        assert_eq!(dir.encoder(2).unwrap().kick_idle_gap_before_ns, Some(17_000));
        let shaders = dir.shader_summaries(&dir.segments()[0], 39_000);
        assert_eq!(shaders.len(), 2);
        assert_eq!(shaders[0].compiler_statistics.unwrap()["regs"], 96);
        assert_eq!(shaders[1].compiler_statistics.unwrap()["regs"], 90);
        assert!(dir.segments()[1].is_empty());
        assert_eq!(dir.segments()[2].len(), 1);
        assert_eq!(dir.segments()[0][0].shader, "k0");
        assert_eq!(dir.segments()[2][0].shader, "k2");
        assert_eq!(dir.segments()[2][0].begin_ns, 72_000);
    }
}
