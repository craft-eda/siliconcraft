//! Reading a constraint file: at most [`CAP`] bytes of UTF-8 TOML (`BLK0001` to `BLK0003`);
//! then the format and version (`BLK0006`), so a file of another format or version is named as
//! such before its keys are judged; every key of every table is one the format has (`BLK0004`,
//! with its place); then the types (`BLK0005`). The reader never panics on the content
//! and allocates by the size of the text, never by a number in it.

use std::io::Read as _;
use std::path::Path;

use toml::{Table, Value};

use crate::model::{Constraints, FORMAT, VERSION, keys};
use crate::{Diag, codes};

/// The largest constraint file read, in bytes.
pub const CAP: u64 = 16 << 20;

impl Constraints {
    /// Reads and parses a constraint file.
    ///
    /// # Errors
    ///
    /// `BLK0001` to `BLK0006`.
    pub fn read(path: &Path) -> Result<Constraints, Diag> {
        let err = |e: &dyn std::fmt::Display| {
            Diag::new(codes::READ, format!("cannot read {}: {e}", path.display()))
        };
        let f = std::fs::File::open(path).map_err(|e| err(&e))?;
        let meta = f.metadata().map_err(|e| err(&e))?;
        if !meta.is_file() {
            return Err(err(&"not a regular file"));
        }
        if meta.len() > CAP {
            return Err(too_large(path, meta.len()));
        }
        let mut bytes = Vec::new();
        f.take(CAP + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| err(&e))?;
        if bytes.len() as u64 > CAP {
            return Err(too_large(path, bytes.len() as u64));
        }
        let text = String::from_utf8(bytes).map_err(|e| err(&e))?;
        Constraints::parse(&text)
    }

    /// Parses the text of a constraint file.
    ///
    /// # Errors
    ///
    /// `BLK0003` to `BLK0006`.
    pub fn parse(text: &str) -> Result<Constraints, Diag> {
        let table: Table = toml::from_str(text)
            .map_err(|e: toml::de::Error| Diag::new(codes::SYNTAX, located(text, &e)))?;
        // A format and version that are given with their types and are not ours; a missing or
        // mistyped one is left to the type check.
        let format = table.get("format").and_then(Value::as_str);
        let version = table.get("version").and_then(Value::as_integer);
        if let (Some(f), Some(v)) = (format, version)
            && (f != FORMAT || v != i64::from(VERSION))
        {
            return Err(Diag::new(
                codes::FORMAT,
                format!(
                    "the file is format `{}` version {v}; this reader reads `{FORMAT}` version {VERSION}",
                    clip(f)
                ),
            ));
        }
        check_keys(&table)?;
        toml::from_str(text)
            .map_err(|e: toml::de::Error| Diag::new(codes::VALUE, located(text, &e)))
    }
}

fn too_large(path: &Path, n: u64) -> Diag {
    Diag::new(
        codes::TOO_LARGE,
        format!(
            "{} has {n} bytes, more than the cap of {CAP}",
            path.display()
        ),
    )
}

/// The message of a TOML error with its line and column (1-based), on one line.
#[allow(clippy::naive_bytecount, reason = "once, for the message of an error")]
fn located(text: &str, e: &toml::de::Error) -> String {
    let msg = e.message().trim().replace('\n', " ");
    match e.span() {
        Some(s) => {
            let before = &text.as_bytes()[..s.start.min(text.len())];
            let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
            let col = before.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
            format!("line {line}, column {col}: {msg}")
        }
        None => msg,
    }
}

/// At most 80 characters of a text of the file, for a message.
pub(crate) fn clip(s: &str) -> String {
    let mut out: String = s.chars().take(80).flat_map(char::escape_default).collect();
    if s.chars().count() > 80 {
        out.push_str("...");
    }
    out
}

/// Checks that every key of every table is one the format has.
fn check_keys(t: &Table) -> Result<(), Diag> {
    known(t, keys::TOP, "the top level")?;
    for (key, keys_of) in [
        ("master", keys::MASTER),
        ("block", keys::BLOCK),
        ("blockage", keys::BLOCKAGE),
        ("macro_rule", keys::MACRO_RULE),
        ("macro_array", keys::MACRO_ARRAY),
    ] {
        for (i, item) in tables(t.get(key)) {
            let place = format!("{key}[{i}]");
            known(item, keys_of, &place)?;
            if let Some(Value::Table(r)) = item.get("routing") {
                // A closed block takes no capacities.
                let keys_of = if r.get("policy").and_then(Value::as_str) == Some("closed") {
                    &keys::ROUTING[..1]
                } else {
                    keys::ROUTING
                };
                known(r, keys_of, &format!("{place}.routing"))?;
            }
            if key == "macro_array" {
                for (k, is) in tables(item.get("island")) {
                    known(is, keys::ISLAND, &format!("{place}.island[{k}]"))?;
                }
            }
        }
    }
    Ok(())
}

/// The tables of an array of tables, with their index; other values are left to the type
/// check.
fn tables(v: Option<&Value>) -> impl Iterator<Item = (usize, &Table)> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, v)| v.as_table().map(|t| (i, t)))
}

fn known(t: &Table, keys: &[&str], place: &str) -> Result<(), Diag> {
    match t.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(Diag::new(
            codes::UNKNOWN_KEY,
            format!(
                "{place} has the key `{}`, which the format does not have; it has: {}",
                clip(k),
                keys.join(", ")
            ),
        )),
        None => Ok(()),
    }
}
