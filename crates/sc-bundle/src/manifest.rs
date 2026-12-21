//! Reading and writing the JSON manifest of a part.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::column::{ColumnEntry, io_err};
use crate::{Diag, Hash, codes};

/// A manifest larger than this is refused before it is read (the column data lives in the
/// column files, so a manifest is small; the block table is the largest part of it).
pub const MANIFEST_CAP: u64 = 256 << 20;

/// Reads and parses a manifest, and returns it with the blake3 hash of its bytes.
pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> Result<(T, Hash), Diag> {
    crate::column::regular_file(path)?;
    let f = std::fs::File::open(path).map_err(|e| io_err(path, "cannot open", &e))?;
    let size = f
        .metadata()
        .map_err(|e| io_err(path, "cannot stat", &e))?
        .len();
    if size > MANIFEST_CAP {
        return Err(Diag::new(
            codes::MANIFEST,
            format!(
                "{} has {size} bytes, more than the cap of {MANIFEST_CAP}",
                path.display()
            ),
        ));
    }
    let mut bytes = Vec::new();
    f.take(MANIFEST_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_err(path, "cannot read", &e))?;
    let value: T = serde_json::from_slice(&bytes)
        .map_err(|e| Diag::new(codes::MANIFEST, format!("{}: {e}", path.display())))?;
    Ok((value, *blake3::hash(&bytes).as_bytes()))
}

/// Writes a manifest under a temporary name and renames it into place; returns the hash
/// of the bytes written.
pub(crate) fn write<T: Serialize>(path: &Path, value: &T) -> Result<Hash, Diag> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| Diag::new(codes::MANIFEST, format!("{}: {e}", path.display())))?;
    bytes.push(b'\n');
    let tmp = path.with_extension("json.part");
    {
        use std::io::Write as _;
        let mut f = std::fs::File::create(&tmp).map_err(|e| io_err(&tmp, "cannot create", &e))?;
        f.write_all(&bytes)
            .map_err(|e| io_err(&tmp, "cannot write", &e))?;
        f.sync_all().map_err(|e| io_err(&tmp, "cannot sync", &e))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| io_err(path, "cannot rename to", &e))?;
    Ok(*blake3::hash(&bytes).as_bytes())
}

/// Checks the format name and version of a part.
pub(crate) fn check_format(
    path: &Path,
    format: &str,
    version: u32,
    want_format: &str,
    want_version: u32,
) -> Result<(), Diag> {
    if format != want_format || version != want_version {
        return Err(Diag::new(
            codes::FORMAT,
            format!(
                "{} is {} v{version}, expected {want_format} v{want_version}",
                path.display(),
                crate::column::clip(format)
            ),
        ));
    }
    Ok(())
}

/// Checks that a set of written columns has the required ones and only known ones, with
/// the dtypes of the format.
pub(crate) fn check_columns(
    columns: &BTreeMap<String, ColumnEntry>,
    spec: &[(&str, &str, bool)],
) -> Result<(), Diag> {
    for (name, dtype, required) in spec {
        match columns.get(*name) {
            None if *required => {
                return Err(Diag::new(
                    codes::COLUMN_MISSING,
                    format!("required column `{name}` is missing"),
                ));
            }
            Some(e) if e.dtype != *dtype => {
                return Err(Diag::new(
                    codes::COLUMN_DTYPE,
                    format!(
                        "column `{name}` is {}, expected {dtype}",
                        crate::column::clip(&e.dtype)
                    ),
                ));
            }
            _ => {}
        }
    }
    for name in columns.keys() {
        if !spec.iter().any(|(n, _, _)| n == name) {
            return Err(Diag::new(
                codes::COLUMN_UNKNOWN,
                format!(
                    "column `{}` is not a column of this format",
                    crate::column::clip(name)
                ),
            ));
        }
    }
    Ok(())
}

/// The length of a listed column, or `None`.
pub(crate) fn len_of(columns: &BTreeMap<String, ColumnEntry>, name: &str) -> Option<u64> {
    columns.get(name).map(|e| e.len)
}

/// A length check: `got` must be `want`.
pub(crate) fn expect_len(name: &str, got: u64, want: u64) -> Result<u64, Diag> {
    if got == want {
        Ok(want)
    } else {
        Err(Diag::new(
            codes::COLUMN_LENGTH,
            format!("column `{name}` has {got} values, the part counts give {want}"),
        ))
    }
}
