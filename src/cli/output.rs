use std::fmt::Display;

use serde::Serialize;

use crate::{cli::Error, host::Host};

/// Version of the JSON layout. Raise it when a field changes its meaning or goes away.
const SCHEMA: u32 = 1;

#[derive(Serialize)]
struct Envelope<'a, T> {
    meta: Meta<'a>,
    result: &'a T,
}

#[derive(Serialize)]
struct Meta<'a> {
    schema: u32,
    version: &'static str,
    command: &'a str,
    host: Host,
}

/// Prints `{"meta": …, "result": …}`.
pub fn print_json(
    command: &str,
    result: &impl Serialize,
) -> Result<(), Error> {
    println!("{}", serde_json::to_string_pretty(&envelope(command, result))?);
    Ok(())
}

/// Like [`print_json`], on one line.
pub fn print_json_line(
    command: &str,
    result: &impl Serialize,
) -> Result<(), Error> {
    println!("{}", serde_json::to_string(&envelope(command, result))?);
    Ok(())
}

pub fn progress(message: &str) {
    eprintln!("{message}");
}

pub fn or_unavailable(value: Option<impl Display>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| value.to_string())
}

pub fn number(
    value: Option<f64>,
    decimals: usize,
) -> String {
    or_unavailable(value.map(|value| format!("{value:.decimals$}")))
}

/// The start of `text`, at most `width` characters.
pub fn truncate(
    text: &str,
    width: usize,
) -> &str {
    text.char_indices().nth(width).map_or(text, |(end, _)| &text[..end])
}

fn envelope<'a, T>(
    command: &'a str,
    result: &'a T,
) -> Envelope<'a, T> {
    Envelope {
        meta: Meta {
            schema: SCHEMA,
            version: env!("CARGO_PKG_VERSION"),
            command,
            host: Host::detect(),
        },
        result,
    }
}

#[cfg(test)]
mod tests {
    use crate::cli::output::{number, truncate};

    #[test]
    fn formats_missing_and_long_values() {
        assert_eq!((number(Some(1.25), 1).as_str(), number(None, 1).as_str()), ("1.2", "n/a"));
        assert_eq!((truncate("µs-ok", 2), truncate("short", 10)), ("µs", "short"));
    }
}
