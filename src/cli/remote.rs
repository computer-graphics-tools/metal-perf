use std::process::{Command, ExitCode};

use crate::cli::Error;

/// Remote shells that SSH starts for one command often lack these.
const REMOTE_PATH: &str = "PATH=\"$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:$PATH\"";

/// Runs this command line on `host` instead. `metal-perf` must be installed there, and paths are paths there.
pub fn run(
    host: &str,
    arguments: &[String],
) -> Result<ExitCode, Error> {
    let status = Command::new("ssh").args(["--", host, &remote_command(arguments)]).status().map_err(Error::Ssh)?;
    Ok(status.code().and_then(|code| u8::try_from(code).ok()).map_or(ExitCode::FAILURE, ExitCode::from))
}

fn remote_command(arguments: &[String]) -> String {
    let mut words = vec![REMOTE_PATH.to_owned(), "metal-perf".to_owned()];
    let mut rest = arguments.iter();
    // Only the first `--host` is ours: a later one may belong to a command that `metal-perf` launches.
    let mut found = false;
    while let Some(argument) = rest.next() {
        if !found && argument == "--host" {
            rest.next();
            found = true;
        } else if !found && argument.starts_with("--host=") {
            found = true;
        } else {
            words.push(format!("'{}'", argument.replace('\'', r"'\''")));
        }
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use crate::cli::remote::{REMOTE_PATH, remote_command};

    #[test]
    fn quotes_arguments_and_drops_the_host() {
        let command = |arguments: &[&str]| {
            let owned: Vec<String> = arguments.iter().map(|&argument| argument.to_owned()).collect();
            remote_command(&owned).strip_prefix(REMOTE_PATH).unwrap().trim().to_owned()
        };
        assert_eq!(command(&["--host", "studio", "host", "--json"]), "metal-perf 'host' '--json'");
        assert_eq!(command(&["--host=studio", "air", "it's $x"]), r"metal-perf 'air' 'it'\''s $x'");
        assert_eq!(
            command(&["--host", "a", "telemetry", "run", "--", "ssh", "--host", "b"]),
            "metal-perf 'telemetry' 'run' '--' 'ssh' '--host' 'b'"
        );
    }
}
