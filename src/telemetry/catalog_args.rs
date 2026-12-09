use clap::Args;
use regex::Regex;
use serde::Serialize;

use crate::telemetry::{
    Error,
    grc::{RawCounterGroup, load_catalog},
};

#[derive(Debug, Args)]
pub struct CatalogArgs {
    /// Regex filter applied to counter name, description, source, tag, or kind
    #[arg(long)]
    filter: Option<Regex>,
    /// Emit structured JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Serialize)]
struct CatalogSummary {
    source_mode: &'static str,
    live_grc_error: Option<String>,
    total_counters: usize,
    matched_counters: usize,
    groups: Vec<RawCounterGroup>,
}

impl CatalogArgs {
    pub fn run(&self) -> Result<(), Error> {
        let inventory = load_catalog()?;
        let total_counters: usize = inventory.groups.iter().flat_map(|g| &g.sources).map(|s| s.counters.len()).sum();

        let filtered: Vec<RawCounterGroup> = inventory
            .groups
            .into_iter()
            .map(|group| {
                let sources = group
                    .sources
                    .into_iter()
                    .map(|mut source| {
                        if let Some(re) = &self.filter {
                            let source_name = source.name.clone();
                            source.counters.retain(|c| {
                                re.is_match(&c.name)
                                    || re.is_match(&c.description)
                                    || re.is_match(c.kind)
                                    || re.is_match(&source_name)
                                    || c.tags.iter().any(|tag| re.is_match(tag))
                            });
                        }
                        source
                    })
                    .collect();
                RawCounterGroup {
                    name: group.name,
                    sources,
                }
            })
            .collect();

        let matched_counters: usize = filtered.iter().flat_map(|g| &g.sources).map(|s| s.counters.len()).sum();

        if self.json {
            let summary = CatalogSummary {
                source_mode: inventory.source_mode,
                live_grc_error: inventory.live_grc_error,
                total_counters,
                matched_counters,
                groups: filtered,
            };
            println!("{}", serde_json::to_string_pretty(&summary)?);
            return Ok(());
        }

        println!("source_mode:    {}", inventory.source_mode);
        if let Some(err) = &inventory.live_grc_error {
            println!("live_grc_error: {err}");
        }
        println!("total_counters: {total_counters}  matched_counters: {matched_counters}");
        for group in &filtered {
            println!("\n=== group {} ({} sources) ===", group.name, group.sources.len());
            for source in &group.sources {
                let triggers: Vec<&str> = source.triggers.iter().map(|t| t.name.as_str()).collect();
                println!(
                    "source {} (matched {}, triggers: [{}])",
                    source.name,
                    source.counters.len(),
                    triggers.join(", ")
                );
                for counter in source.counters.iter().take(120) {
                    let unit_tag = counter
                        .unit
                        .as_deref()
                        .filter(|u| !u.is_empty())
                        .map(|u| format!(" [{u}]"))
                        .unwrap_or_default();
                    if counter.description.is_empty() {
                        println!("  [{}]{unit_tag} {}", counter.kind, counter.name);
                    } else {
                        println!("  [{}]{unit_tag} {} — {}", counter.kind, counter.name, counter.description);
                    }
                }
                if source.counters.len() > 120 {
                    println!(
                        "  ... ({} more matched counters truncated in text view; use --json)",
                        source.counters.len() - 120
                    );
                }
            }
        }
        Ok(())
    }
}
