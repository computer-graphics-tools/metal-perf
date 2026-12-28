use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{self, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Deserializer, Value};

use crate::apple::profile::Error;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_IDLE_SECONDS: &str = "3600";
const BATCH_CHUNK_SIZE: usize = 128;

pub struct Session {
    id: String,
    owned: bool,
    deadline: Instant,
}

impl Session {
    pub fn open(
        trace: &Path,
        deadline: Instant,
    ) -> Result<Self, Error> {
        let output = gpudebug_until(
            [
                OsStr::new("-q"),
                OsStr::new("--timeout"),
                // Reaps the session if this process is killed before `Drop` closes it.
                OsStr::new(SESSION_IDLE_SECONDS),
                OsStr::new("-t"),
                trace.as_os_str(),
                OsStr::new("-c"),
                OsStr::new("list"),
            ],
            deadline,
            "opening gpudebug session",
        )?;
        let id = parse_session_id(&output).ok_or(Error::NoSession(output))?;
        Ok(Self {
            id,
            owned: true,
            deadline,
        })
    }

    pub fn attach(
        id: String,
        deadline: Instant,
    ) -> Self {
        Self {
            id,
            owned: false,
            deadline,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_owned(&self) -> bool {
        self.owned
    }

    pub fn into_kept_id(mut self) -> String {
        self.owned = false;
        self.id.clone()
    }

    pub fn close(mut self) -> Result<(), Error> {
        self.owned = false;
        terminate_id(&self.id)
    }

    pub fn wait_until_ready(&self) -> Result<(), Error> {
        loop {
            let listing = gpudebug_until(["-l"], self.deadline, "gpudebug session listing")?;
            let row = listing.lines().find_map(|line| {
                let mut words = line.split_whitespace();
                (words.next() == Some(self.id.as_str())).then(|| words.collect::<Vec<_>>())
            });
            match row {
                None => return Err(Error::SessionMissing(self.id.clone())),
                Some(words) if words.contains(&"ready") => return Ok(()),
                Some(words) if words.contains(&"error") => return Err(Error::SessionFailed(self.id.clone())),
                Some(_) => pause(self.deadline, "the trace to load")?,
            }
        }
    }

    /// Profiles the replay and embeds the result in the trace. The session that ran the profile exposes only the
    /// memory counter groups; `load` in a new session exposes all of them.
    pub fn profile_into_trace(&self) -> Result<(), Error> {
        let output = match self.execute(&[], "profile run --embed --gpu-state high --exec serial", false, "profile run")
        {
            Ok(output) => output,
            Err(Error::Failed {
                output,
                ..
            }) if is_profiler_lock_error(&output) => return Err(Error::ProfilerLocked(output)),
            Err(error) => return Err(error),
        };
        if is_profiler_lock_error(&output) {
            return Err(Error::ProfilerLocked(output));
        }
        if !output.contains("Profile data collected") {
            return Err(Error::ProfileFailed(output));
        }
        Ok(())
    }

    /// Loads the profile embedded in the trace and waits for the performance tree.
    pub fn load_profile(&self) -> Result<(), Error> {
        let output = self.execute(&[], "profile load", false, "profile load")?;
        if !output.contains("Profile data loaded") {
            return Err(Error::ProfileFailed(output));
        }
        loop {
            let ready = self.list(&["performance", "commands"]).is_ok_and(|listing| {
                listing["children"].as_array().is_some_and(|rows| rows.iter().any(|row| row["name"] == "disp0"))
            });
            if ready {
                return Ok(());
            }
            pause(self.deadline, "the performance tree")?;
        }
    }

    pub fn list(
        &self,
        path: &[&str],
    ) -> Result<Value, Error> {
        self.json(path, "list --all")
    }

    pub fn json(
        &self,
        path: &[&str],
        command: &str,
    ) -> Result<Value, Error> {
        let mut results = self.batch_json(&[(path, command)])?;
        results.pop().ok_or_else(|| Error::UnexpectedJson {
            command: command.to_owned(),
            expected: 1,
            found: 0,
            output: String::new(),
        })
    }

    pub fn batch_json(
        &self,
        queries: &[(&[&str], &str)],
    ) -> Result<Vec<Value>, Error> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let mut answers = Vec::with_capacity(queries.len());
        for chunk in queries.chunks(BATCH_CHUNK_SIZE) {
            answers.extend(self.batch_chunk(chunk)?);
        }
        Ok(answers)
    }

    pub fn batch_json_best_effort(
        &self,
        queries: &[(&[&str], &str)],
    ) -> Result<Vec<Option<Value>>, Error> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let mut results = Vec::with_capacity(queries.len());
        for chunk in queries.chunks(BATCH_CHUNK_SIZE) {
            match self.batch_chunk(chunk) {
                Ok(values) => results.extend(values.into_iter().map(Some)),
                Err(Error::Failed {
                    ..
                })
                | Err(Error::UnexpectedJson {
                    ..
                }) => {
                    for &(path, command) in chunk {
                        match self.json(path, command) {
                            Ok(value) => results.push(Some(value)),
                            Err(Error::Failed {
                                ..
                            }) => results.push(None),
                            Err(error) => return Err(error),
                        }
                    }
                },
                Err(error) => return Err(error),
            }
        }
        Ok(results)
    }

    fn batch_chunk(
        &self,
        chunk: &[(&[&str], &str)],
    ) -> Result<Vec<Value>, Error> {
        let mut script = Vec::new();
        for &(path, command) in chunk {
            writeln!(script, "go /").map_err(Error::Io)?;
            for node in path {
                writeln!(script, "go {node}").map_err(Error::Io)?;
            }
            writeln!(script, "{command}").map_err(Error::Io)?;
        }
        writeln!(script, "exit").map_err(Error::Io)?;

        let output = run_program_until(
            "gpudebug",
            ["-s", self.id.as_str(), "-q", "--json"],
            Some(&script),
            self.deadline,
            "gpudebug batch query",
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{stdout}{stderr}");
        let errors = collect_error_lines(&combined);
        if !output.status.success() || !errors.is_empty() {
            let summary = chunk.first().map_or_else(String::new, |(_, command)| (*command).to_owned());
            return Err(Error::Failed {
                arguments: format!("-s {} -q --json (batch of {}: {summary})", self.id, chunk.len()),
                output: if errors.is_empty() {
                    combined
                } else {
                    errors.join("; ")
                },
            });
        }

        let parsed = parse_json_objects(&stdout)?;
        extract_batch_answers(chunk, parsed, &stdout)
    }

    pub fn fetch(
        &self,
        path: &[&str],
        name: &str,
        destination: &Path,
    ) -> Result<(), Error> {
        if destination.to_string_lossy().contains(char::is_whitespace) {
            let staging = std::env::temp_dir().join(format!("metal-perf-{}-{name}.json", process::id()));
            if staging.to_string_lossy().contains(char::is_whitespace) {
                return Err(Error::PathWithSpace(staging));
            }
            self.execute(path, &format!("fetch {name} --out {}", staging.display()), false, "counter fetch")?;
            let moved = fs::copy(&staging, destination).and_then(|_| fs::remove_file(&staging));
            return moved.map_err(|source| Error::Write {
                path: destination.to_owned(),
                source,
            });
        }
        self.execute(path, &format!("fetch {name} --out {}", destination.display()), false, "counter fetch")?;
        Ok(())
    }

    pub fn fetch_heatmap_top100(
        &self,
        path: &[&str],
        cost_type: &str,
    ) -> Result<Option<Value>, Error> {
        let staging_dir = std::env::temp_dir().join(format!("metal-perf-hm-{}", process::id()));
        if staging_dir.to_string_lossy().contains(char::is_whitespace) {
            return Err(Error::PathWithSpace(staging_dir));
        }
        let _ = fs::remove_dir_all(&staging_dir);
        fs::create_dir_all(&staging_dir).map_err(|source| Error::Write {
            path: staging_dir.clone(),
            source,
        })?;

        let result = self.run_heatmap_fetch(path, cost_type, &staging_dir);
        let _ = fs::remove_dir_all(&staging_dir);
        result
    }

    fn run_heatmap_fetch(
        &self,
        path: &[&str],
        cost_type: &str,
        staging_dir: &Path,
    ) -> Result<Option<Value>, Error> {
        let mut arguments = vec![
            "-s".to_owned(),
            self.id.clone(),
            "-q".to_owned(),
            "--json".to_owned(),
            "-o".to_owned(),
            staging_dir.to_string_lossy().into_owned(),
            "-c".to_owned(),
            "go /".to_owned(),
        ];
        for node in path {
            arguments.push("-c".to_owned());
            arguments.push(format!("go {node}"));
        }
        arguments.push("-c".to_owned());
        arguments.push(format!("fetch {cost_type}"));

        let stdout = match gpudebug_until(&arguments, self.deadline, "heatmap fetch") {
            Ok(stdout) => stdout,
            Err(Error::Failed {
                ..
            }) => return Ok(None),
            Err(error) => return Err(error),
        };

        let objects = parse_json_objects(&stdout)?;
        let expected = path.len() + 2;
        if objects.len() != expected {
            return Err(Error::UnexpectedJson {
                command: format!("fetch {cost_type}"),
                expected,
                found: objects.len(),
                output: stdout,
            });
        }
        let Some(response) = objects.last() else {
            return Ok(None);
        };
        let mut top100_path = response["files"].as_array().into_iter().flatten().find_map(|file| {
            let path_str = file["path"].as_str()?;
            path_str.ends_with("_top100.json").then(|| PathBuf::from(path_str))
        });
        if top100_path.is_none() {
            top100_path = find_top100_in_dir(staging_dir)?;
        }
        let Some(top100_path) = top100_path else {
            return Ok(None);
        };
        let bytes = fs::read(&top100_path).map_err(|source| Error::Read {
            path: top100_path.clone(),
            source,
        })?;
        let parsed: Value = serde_json::from_slice(&bytes).map_err(|source| Error::Parse {
            path: top100_path,
            source,
        })?;
        Ok(Some(parsed))
    }

    fn execute(
        &self,
        path: &[&str],
        command: &str,
        json: bool,
        what: &'static str,
    ) -> Result<String, Error> {
        let mut commands = vec!["go /".to_owned()];
        commands.extend(path.iter().map(|node| format!("go {node}")));
        commands.push(command.to_owned());
        let mut arguments = vec!["-s".to_owned(), self.id.clone(), "-q".to_owned()];
        if json {
            arguments.push("--json".to_owned());
        }
        for command in commands {
            arguments.push("-c".to_owned());
            arguments.push(command);
        }
        gpudebug_until(&arguments, self.deadline, what)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.owned {
            let _ = terminate_id(&self.id);
        }
    }
}

fn terminate_id(id: &str) -> Result<(), Error> {
    gpudebug_until(["--terminate", id], Instant::now() + TERMINATE_TIMEOUT, "terminating gpudebug session").map(drop)
}

fn is_profiler_lock_error(output: &str) -> bool {
    output.contains("Failed to start GPU profiling session")
}

fn find_top100_in_dir(directory: &Path) -> Result<Option<PathBuf>, Error> {
    let entries = fs::read_dir(directory).map_err(|source| Error::Read {
        path: directory.to_owned(),
        source,
    })?;
    for entry in entries {
        let path = entry
            .map_err(|source| Error::Read {
                path: directory.to_owned(),
                source,
            })?
            .path();
        if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with("_top100.json")) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn parse_session_id(output: &str) -> Option<String> {
    for (index, _) in output.match_indices("Session ") {
        let tail = &output[index + "Session ".len()..];
        let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty() {
            return Some(digits);
        }
    }
    None
}

fn collect_error_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("error:") || (trimmed.starts_with("gpudebug") && trimmed.contains("> error:")) {
                Some(trimmed)
            } else {
                None
            }
        })
        .collect()
}

fn parse_json_objects(stdout: &str) -> Result<Vec<Value>, Error> {
    let mut values = Vec::new();
    let mut position = 0;
    while position < stdout.len() {
        let Some(relative) = stdout[position..].find('{') else {
            break;
        };
        let start = position + relative;
        let mut stream = Deserializer::from_str(&stdout[start..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(value)) => {
                values.push(value);
                position = start + stream.byte_offset();
            },
            Some(Err(error)) => return Err(Error::Json(error)),
            None => break,
        }
    }
    Ok(values)
}

fn extract_batch_answers(
    chunk: &[(&[&str], &str)],
    parsed: Vec<Value>,
    raw_output: &str,
) -> Result<Vec<Value>, Error> {
    let expected: usize = chunk.iter().map(|(path, _)| path.len() + 2).sum();
    if parsed.len() != expected {
        let command = chunk.first().map_or_else(String::new, |(_, command)| (*command).to_owned());
        return Err(Error::UnexpectedJson {
            command,
            expected,
            found: parsed.len(),
            output: raw_output.to_owned(),
        });
    }
    let mut answers = Vec::with_capacity(chunk.len());
    let mut iter = parsed.into_iter();
    for &(path, command) in chunk {
        for _ in 0..=path.len() {
            if iter.next().is_none() {
                return Err(Error::UnexpectedJson {
                    command: command.to_owned(),
                    expected,
                    found: answers.len(),
                    output: raw_output.to_owned(),
                });
            }
        }
        let answer = iter.next().ok_or_else(|| Error::UnexpectedJson {
            command: command.to_owned(),
            expected,
            found: answers.len(),
            output: raw_output.to_owned(),
        })?;
        answers.push(answer);
    }
    Ok(answers)
}

fn gpudebug_until(
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    deadline: Instant,
    what: &'static str,
) -> Result<String, Error> {
    let arguments: Vec<_> = arguments.into_iter().map(|argument| argument.as_ref().to_owned()).collect();
    let output = run_program_until("gpudebug", &arguments, None, deadline, what)?;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let errors = collect_error_lines(&text);
    if !output.status.success() || !errors.is_empty() {
        let joined = arguments.iter().map(|argument| argument.to_string_lossy()).collect::<Vec<_>>().join(" ");
        return Err(Error::Failed {
            arguments: joined,
            output: if errors.is_empty() {
                text
            } else {
                errors.join("; ")
            },
        });
    }
    Ok(text)
}

fn run_program_until(
    program: &str,
    arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    stdin_bytes: Option<&[u8]>,
    deadline: Instant,
    what: &'static str,
) -> Result<Output, Error> {
    if Instant::now() >= deadline {
        return Err(Error::Timeout(what));
    }
    let mut cmd = Command::new(program);
    cmd.args(arguments).stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(Error::Spawn)?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    if let Some(bytes) = stdin_bytes {
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Io(io::Error::other("missing child stdin pipe")));
        };
        if let Err(err) = stdin.write_all(bytes).and_then(|()| stdin.flush()) {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Io(err));
        }
        drop(stdin);
    }

    let status = loop {
        match child.try_wait().map_err(Error::Io)? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Timeout(what));
            },
            None => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                thread::sleep(POLL_INTERVAL.min(remaining));
            },
        }
    };

    let stdout = stdout_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn pause(
    deadline: Instant,
    what: &'static str,
) -> Result<(), Error> {
    if Instant::now() >= deadline {
        return Err(Error::Timeout(what));
    }
    thread::sleep(POLL_INTERVAL);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::json;

    use crate::apple::profile::{
        Error,
        session::{
            collect_error_lines, extract_batch_answers, is_profiler_lock_error, parse_json_objects, parse_session_id,
            run_program_until,
        },
    };

    #[test]
    fn parses_session_id_without_regex() {
        assert_eq!(parse_session_id("Session 42 created.\n"), Some("42".to_owned()));
        assert_eq!(parse_session_id("Session abc\nSession 108 ready"), Some("108".to_owned()));
        assert_eq!(parse_session_id("no session here"), None);
    }

    #[test]
    fn parses_prompted_and_pretty_json_streams() {
        let stdout = concat!(
            "gpudebug> {\"root\":true}\n",
            "gpudebug performance/shaders> {\n",
            "  \"text\": \"braces } inside { string\",\n",
            "  \"count\": 3\n",
            "}\n",
            "gpudebug performance/shaders> Session 7 kept alive.\n"
        );
        let parsed = parse_json_objects(stdout).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], json!({"root": true}));
        assert_eq!(parsed[1]["count"], 3);
    }

    #[test]
    fn extracts_batch_answers_by_path_depth() {
        let queries: [(&[&str], &str); 2] = [(&["performance", "shaders"], "info comp0 --all"), (&[], "list --all")];
        let parsed = vec![
            json!({"step": "root0"}),
            json!({"step": "perf"}),
            json!({"step": "shaders"}),
            json!({"answer": "comp0_info"}),
            json!({"step": "root1"}),
            json!({"answer": "root_list"}),
        ];
        let answers = extract_batch_answers(&queries, parsed, "").unwrap();
        assert_eq!(answers, vec![json!({"answer": "comp0_info"}), json!({"answer": "root_list"})]);

        let err = extract_batch_answers(&queries, vec![json!({})], "bad").unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedJson {
                expected: 6,
                found: 1,
                ..
            }
        ));
    }

    #[test]
    fn detects_plain_and_prompted_error_lines() {
        let text = "{\"ok\":\"error: inside json\"}\ngpudebug commands> error: unknown node\nerror: failed\n";
        let errors = collect_error_lines(text);
        assert_eq!(errors, vec!["gpudebug commands> error: unknown node", "error: failed"]);
    }

    #[test]
    fn enforces_subprocess_timeout_and_detects_profiler_lock() {
        assert!(is_profiler_lock_error("error: Failed to start GPU profiling session (busy)"));
        assert!(!is_profiler_lock_error("Profile data collected"));

        let err =
            run_program_until("sh", ["-c", "sleep 5"], None, Instant::now() + Duration::from_millis(150), "sleep test")
                .unwrap_err();
        assert!(matches!(err, Error::Timeout("sleep test")));
    }
}
