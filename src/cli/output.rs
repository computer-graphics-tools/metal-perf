use serde::Serialize;

#[cfg(target_os = "macos")]
use crate::apple::host::Host;
/// Only macOS describes the machine so far.
#[cfg(not(target_os = "macos"))]
type Host = ();

/// Version of the JSON layout. Raise it when a field changes its meaning or goes away.
const SCHEMA: u32 = 1;

#[derive(Serialize)]
pub struct Envelope<'a, T> {
    meta: Meta<'a>,
    result: &'a T,
}

#[derive(Serialize)]
struct Meta<'a> {
    schema: u32,
    version: &'static str,
    command: &'a str,
    host: Option<Host>,
}

impl<'a, T: Serialize> Envelope<'a, T> {
    pub fn new(
        command: &'a str,
        result: &'a T,
    ) -> Self {
        Self {
            meta: Meta {
                schema: SCHEMA,
                version: env!("CARGO_PKG_VERSION"),
                command,
                #[cfg(target_os = "macos")]
                host: Some(Host::detect()),
                #[cfg(not(target_os = "macos"))]
                host: None,
            },
            result,
        }
    }
}

/// Prints `{"meta": …, "result": …}`.
pub fn print_json(
    command: &str,
    result: &impl Serialize,
) -> Result<(), serde_json::Error> {
    println!("{}", serde_json::to_string_pretty(&Envelope::new(command, result))?);
    Ok(())
}

/// `value` with about `digits` significant digits, but never without its whole part.
pub fn significant(
    value: f64,
    digits: usize,
) -> String {
    let whole = if value == 0.0 {
        1
    } else {
        value.abs().log10().floor() as isize + 1
    };
    let decimals = digits.saturating_add_signed(-whole);
    format!("{value:.decimals$}")
}

#[cfg(test)]
mod tests {
    use crate::cli::output::significant;

    #[test]
    fn keeps_significant_digits() {
        let texts = [0.0123, 1.689, 31.71, 593.2, 16040.0, 0.0].map(|value| significant(value, 3));
        assert_eq!(texts, ["0.0123", "1.69", "31.7", "593", "16040", "0.00"]);
    }
}
