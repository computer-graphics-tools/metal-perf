use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::apple::profile::{Error, collect::child_names, counter::CounterSeries, report::ShaderSummary};

const SPLIT_TOLERANCE_NS: i64 = 50;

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

    pub fn shader_summaries(
        &self,
        segment: &[ShaderInterval],
        busy: i64,
    ) -> Vec<ShaderSummary> {
        let mut totals = BTreeMap::new();
        for interval in segment {
            let entry = totals.entry(interval.timeline).or_insert_with(|| ShaderSummary {
                shader: interval.shader.clone(),
                compiler_statistics: self.compiler_statistics[interval.timeline].clone(),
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
        shaders.sort_by(|left, right| right.total_ns.cmp(&left.total_ns).then_with(|| left.shader.cmp(&right.shader)));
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

    use crate::apple::profile::directory::{
        Encoder, EncoderShadersEntry, Interval, ProfileDirectory, ShaderInterval, ShaderTimeline,
        align_with_encoder_shaders, merged_intervals, split_at_largest_gaps,
    };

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
        assert_eq!(shaders[0].compiler_statistics.as_ref().unwrap()["regs"], 96);
        assert_eq!(shaders[1].compiler_statistics.as_ref().unwrap()["regs"], 90);
        assert!(dir.segments()[1].is_empty());
        assert_eq!(dir.segments()[2].len(), 1);
        assert_eq!(dir.segments()[0][0].shader, "k0");
        assert_eq!(dir.segments()[2][0].shader, "k2");
        assert_eq!(dir.segments()[2][0].begin_ns, 72_000);
    }
}
