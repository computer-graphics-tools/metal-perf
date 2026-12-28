use std::path::Path;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::apple::profile::{
    Error, ShaderGroup,
    counter::CounterSeries,
    diagnosis::CausalDiagnosis,
    directory::{Encoder, ProfileDirectory},
};

#[derive(Debug, Clone, Serialize)]
pub struct ShadersReport {
    pub encoders: Vec<EncoderShaders>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EncoderShaders {
    pub index: usize,
    pub name: String,
    pub begin_ns: Option<i64>,
    pub end_ns: Option<i64>,
    pub duration_ns: Option<i64>,
    pub kick_idle_gap_before_ns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap_before_ns: Option<i64>,
    pub interval_span_ns: i64,
    pub summed_intervals_ns: i64,
    pub merged_intervals: usize,
    pub shaders: Vec<ShaderSummary>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ShaderSummary {
    pub shader: String,
    pub total_ns: i64,
    pub share_pct: f64,
    pub intervals: usize,
    pub mean_interval_us: f64,
    pub compiler_statistics: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct CountersRequest {
    /// Encoder index in timeline order. `None` means every encoder.
    pub encoder: Option<usize>,
    /// Groups of shaders to average over. Empty means one group of all shaders.
    pub groups: Vec<ShaderGroup>,
    /// Counters to list, by `group/counter` name. The diagnosis always uses all of them.
    pub counters: Option<Regex>,
    /// Measured peak read bandwidth, from [`bandwidth::measure`](crate::apple::bandwidth::measure).
    pub peak_bw_gbs: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CountersReport {
    pub encoders: Vec<EncoderCounters>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EncoderCounters {
    pub encoder_index: usize,
    pub encoder_name: String,
    pub groups: Vec<GroupCounters>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupCounters {
    pub label: String,
    pub intervals: usize,
    pub counters: Vec<CounterValue>,
    pub diagnosis: CausalDiagnosis,
}

#[derive(Debug, Clone, Serialize)]
pub struct CounterValue {
    pub name: String,
    pub unit: Option<String>,
    pub mean: Option<f64>,
    pub samples: usize,
}

impl ShadersReport {
    /// GPU time per encoder and shader from a directory that [`ProfileRequest`](crate::apple::profile::ProfileRequest) wrote.
    pub fn read(directory: &Path) -> Result<Self, Error> {
        let profile = ProfileDirectory::load(directory)?;
        let encoders = profile
            .segments()
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                let encoder = profile.encoder(index);
                let busy = segment.iter().map(|interval| interval.end_ns - interval.begin_ns).sum();
                EncoderShaders {
                    index,
                    name: encoder.map_or_else(|| format!("segment {index}"), |encoder| encoder.name.clone()),
                    begin_ns: encoder.map(|encoder| encoder.begin_ns),
                    end_ns: encoder.map(|encoder| encoder.end_ns),
                    duration_ns: encoder.map(|encoder| encoder.end_ns - encoder.begin_ns),
                    kick_idle_gap_before_ns: encoder.and_then(|encoder| encoder.kick_idle_gap_before_ns),
                    overlap_before_ns: encoder.and_then(|encoder| encoder.overlap_before_ns),
                    interval_span_ns: segment
                        .last()
                        .zip(segment.first())
                        .map_or(0, |(last, first)| last.end_ns - first.begin_ns),
                    summed_intervals_ns: busy,
                    merged_intervals: segment.len(),
                    shaders: profile.shader_summaries(segment, busy),
                }
            })
            .collect();
        Ok(Self {
            encoders,
        })
    }
}

impl CountersReport {
    pub fn read(
        directory: &Path,
        request: &CountersRequest,
    ) -> Result<Self, Error> {
        let profile = ProfileDirectory::load(directory)?;
        let missing = |index| Error::NoEncoder {
            index,
            count: profile.encoder_count(),
        };
        let indices = match request.encoder {
            Some(index) => index..index + 1,
            None => 0..profile.encoder_count().max(1),
        };
        let selected: Vec<(usize, &Encoder)> = indices
            .map(|index| profile.encoder(index).map(|encoder| (index, encoder)).ok_or_else(|| missing(index)))
            .collect::<Result<_, _>>()?;
        let everything = [ShaderGroup::all()?];
        let groups = if request.groups.is_empty() {
            &everything[..]
        } else {
            &request.groups
        };
        let series = profile.counters()?;
        let encoders = selected
            .into_iter()
            .map(|(index, encoder)| EncoderCounters {
                encoder_index: index,
                encoder_name: encoder.name.clone(),
                groups: groups
                    .iter()
                    .map(|group| GroupCounters::new(&profile, index, group, &series, request))
                    .collect(),
            })
            .collect();
        Ok(Self {
            encoders,
        })
    }
}

impl GroupCounters {
    fn new(
        profile: &ProfileDirectory,
        encoder: usize,
        group: &ShaderGroup,
        series: &[(String, CounterSeries)],
        request: &CountersRequest,
    ) -> Self {
        let spans = profile.encoder_spans(encoder, &group.pattern);
        let counters = series
            .iter()
            .filter(|(name, _)| request.counters.as_ref().is_none_or(|pattern| pattern.is_match(name)))
            .map(|(name, series)| {
                let (mean, samples) = series.window_mean(&spans);
                CounterValue {
                    name: name.clone(),
                    unit: series.unit.clone(),
                    mean,
                    samples,
                }
            })
            .collect();
        Self {
            label: group.label.clone(),
            intervals: spans.len(),
            counters,
            diagnosis: CausalDiagnosis::analyze(&spans, series, request.peak_bw_gbs),
        }
    }
}

/// Counters of single dispatches as `gpudebug` lists them, limited to the names that match `filter`.
pub fn dispatch_counters(
    directory: &Path,
    filter: Option<&Regex>,
) -> Result<Value, Error> {
    let mut dispatches = ProfileDirectory::load(directory)?.dispatch_counters()?;
    if let Some(filter) = filter {
        retain_counters(&mut dispatches, filter);
    }
    Ok(dispatches)
}

fn retain_counters(
    dispatches: &mut Value,
    filter: &Regex,
) {
    for dispatch in dispatches.as_array_mut().into_iter().flatten() {
        if let Some(counters) = dispatch.pointer_mut("/counters/children").and_then(Value::as_array_mut) {
            counters.retain(|row| row["name"].as_str().is_some_and(|name| filter.is_match(name)));
        }
    }
}

#[cfg(test)]
mod tests {
    use regex::Regex;
    use serde_json::json;

    use crate::apple::profile::report::retain_counters;

    #[test]
    fn filters_dispatch_counters() {
        let mut dispatches = json!([{
            "dispatch": "disp0",
            "counters": {"children": [{"name": "kernel_invocations"}, {"name": "alu_instructions"}]},
        }]);
        retain_counters(&mut dispatches, &Regex::new("invocations").unwrap());
        assert_eq!(dispatches[0]["counters"]["children"], json!([{"name": "kernel_invocations"}]));
    }
}
