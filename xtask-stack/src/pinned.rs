//! The pinned gate-level designs of `bench/designs.toml`.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::pulp::kit_table::ManifestRef;

/// A clock the SDC of a pinned design creates.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub name: String,
    pub port: String,
    pub period_ns: f64,
}

/// The pin of the RTL of a pinned design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    dead_code,
    reason = "the entry is parsed whole; a test reads some fields and the rest is the pin of the source"
)]
pub struct SourcePin {
    pub repository: String,
    pub commit: String,
    /// The nix file that fetches it; it holds the same commit.
    pub nix: String,
    pub env: String,
    pub licence: String,
}

/// One entry of `bench/designs.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    dead_code,
    reason = "the entry is parsed whole; a test reads some fields and the rest is the pin of the source"
)]
pub struct Pinned {
    pub name: String,
    pub top: String,
    pub manifest: Option<ManifestRef>,
    /// The entry of the frontend corpus that runs the design through `read` and
    /// `elaborate` (`cargo xtask frontend corpus`). Its sources, top and parameters are
    /// those of the reference synthesis; a test checks it.
    pub frontend: Option<ManifestRef>,
    pub source: SourcePin,
    pub parameters: Vec<String>,
    pub sdc: String,
    pub clocks: Vec<Clock>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinnedFile {
    pub(crate) design: Vec<Pinned>,
}

/// The list of the pinned designs, relative to the workspace root.
pub(crate) const PINNED: &str = "bench/designs.toml";

/// The designs of `bench/designs.toml`.
///
/// # Errors
/// A file that cannot be read or parsed.
pub fn pinned_designs(root: &Path) -> Result<Vec<Pinned>> {
    let listed: PinnedFile = toml::from_str(
        &std::fs::read_to_string(root.join(PINNED))
            .with_context(|| format!("cannot read {PINNED}"))?,
    )
    .with_context(|| format!("bad {PINNED}"))?;
    Ok(listed.design)
}
