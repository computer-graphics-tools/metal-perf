use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};

use crate::apple::profile::{Error, directory::EncoderShadersEntry, session::Session};

#[derive(Debug, Clone)]
pub enum ProfileSource {
    Trace {
        path: PathBuf,
        /// The trace already holds an embedded profile.
        skip_profile: bool,
    },
    /// Id of an open `gpudebug` session whose profile is loaded. It is left open.
    Session(String),
}

/// Replays a trace with `gpudebug` and saves its timelines, counters and compiler statistics. A zero limit means all.
#[derive(Debug, Clone)]
pub struct ProfileRequest {
    pub source: ProfileSource,
    /// Must be new or empty.
    pub out: PathBuf,
    /// Fetch compiler statistics for this many of the costliest shaders.
    pub top: usize,
    pub max_dispatches: usize,
    /// Fetch cost and divergence heatmaps of this many dispatches. Here zero means none.
    pub heatmaps: usize,
    /// Counter groups to fetch. Empty means every group in the trace.
    pub groups: Vec<String>,
    /// Leave the session this run creates open.
    pub keep_open: bool,
    pub timeout: Duration,
}

impl ProfileRequest {
    pub fn run(
        &self,
        progress: &dyn Fn(&str),
    ) -> Result<(), Error> {
        let occupied = fs::read_dir(&self.out).is_ok_and(|mut entries| entries.next().is_some());
        if occupied {
            return Err(Error::OutputNotEmpty(self.out.clone()));
        }
        let deadline = Instant::now() + self.timeout;
        let session = match &self.source {
            ProfileSource::Session(id) => {
                let session = Session::attach(id.clone(), deadline);
                session.wait_until_ready()?;
                session
            },
            ProfileSource::Trace {
                path: trace,
                skip_profile,
            } => {
                // Counters are embedded by one session and read by another: the session that ran the profile
                // shows only the memory groups, so occupancy, limiters and the Neural Accelerator need a reload.
                if !skip_profile {
                    let profiler = Session::open(trace, deadline)?;
                    progress(&format!(
                        "session {}: profiling (serial execution, high GPU performance state)",
                        profiler.id()
                    ));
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
        };
        progress(&format!("session {}", session.id()));
        let result = self.collect(&session, progress);
        if session.is_owned() && !self.keep_open {
            let terminated = session.close();
            return result.and(terminated);
        }
        let id = session.into_kept_id();
        progress(&format!("session {id} left open; close it with `gpudebug --terminate {id}`"));
        result
    }

    fn collect(
        &self,
        session: &Session,
        progress: &dyn Fn(&str),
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
        progress(&format!("fetching {} shader timelines", timeline_names.len()));
        for name in &timeline_names {
            let destination = self.out.join(format!("shader__{name}.json"));
            session.fetch(&["performance", "timeline", "shaders"], name, &destination)?;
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
            .map(|(index, (encoder, listing))| EncoderShadersEntry::from_listing(index, encoder, listing.as_ref()))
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
            progress(&format!("fetching counter group {group} ({} counters)", counters.len()));
            for counter in &counters {
                let destination = counters_directory.join(format!("{group}__{counter}.json"));
                session.fetch(&path, counter, &destination)?;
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
        let missing = dispatches.len() - dispatch_counters.len();
        if missing > 0 {
            progress(&format!("warning: no counters for {missing} of {} dispatches", dispatches.len()));
        }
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

pub fn child_names(listing: &Value) -> Vec<String> {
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
