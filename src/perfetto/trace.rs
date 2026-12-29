use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use crate::perfetto::{Error, Value, fields};

/// How long the recorder needs until its data sources deliver.
const START_UP: Duration = Duration::from_millis(1500);
const PACKET: u64 = 1;

/// Records a trace with the data sources of `config` while `work` runs.
pub fn record<T>(
    config: &str,
    work: impl FnOnce() -> T,
) -> Result<(Vec<u8>, T), Error> {
    let mut recorder = Command::new("perfetto")
        .args(["--txt", "-c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (Some(mut input), Some(mut output), Some(mut messages)) =
        (recorder.stdin.take(), recorder.stdout.take(), recorder.stderr.take())
    else {
        unreachable!("all three streams are piped");
    };
    input.write_all(config.as_bytes())?;
    drop(input);
    let trace = thread::spawn(move || {
        let mut trace = Vec::new();
        output.read_to_end(&mut trace).map(|_| trace)
    });
    let messages = thread::spawn(move || io::read_to_string(&mut messages));
    thread::sleep(START_UP);
    let result = work();
    // An interrupted recorder still writes what it has.
    Command::new("kill").args(["-INT", &recorder.id().to_string()]).stderr(Stdio::null()).status()?;
    recorder.wait()?;
    let trace = trace.join().expect("reading does not panic")?;
    if trace.is_empty() {
        return Err(Error::Empty(messages.join().expect("reading does not panic")?));
    }
    Ok((trace, result))
}

pub fn packets(trace: &[u8]) -> impl Iterator<Item = &[u8]> {
    fields(trace).filter(|(field, _)| *field == PACKET).filter_map(|(_, value)| Value::bytes(value))
}
