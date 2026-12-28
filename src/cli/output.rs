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
