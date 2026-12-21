//! The result part (`sc.place.result` v1): placed positions, metrics and optional files.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::column::{
    ColumnEntry, ColumnWriter, Dtype, Registry, check_name, clip, hex, io_err, parse_hex, read_req,
};
use crate::floorplan::Floorplan;
use crate::manifest::{self, expect_len, len_of};
use crate::netlist::Netlist;
use crate::{Diag, Hash, codes};

/// The format name of the result part.
pub const RESULT_FORMAT: &str = "sc.place.result";
/// The format version of the result part.
pub const RESULT_VERSION: u32 = 1;
/// The manifest file name of the result part.
pub const RESULT_FILE: &str = "result.json";

/// The columns of the result part.
pub const RESULT_COLUMNS: &[(&str, &str, bool)] = &[("pos_x", "i32", true), ("pos_y", "i32", true)];

/// An extra file of a result (a picture, a trace).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// The file name in the part directory.
    pub file: String,
    /// The blake3 hash, hex.
    pub blake3: String,
    /// The size in bytes.
    pub bytes: u64,
}

/// The `trace` of a result manifest: the name of a file under `files`, or the file entry
/// itself (`{ file, blake3, bytes }`), which then counts as a file of that name.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum TraceRef {
    Name(String),
    Entry(FileEntry),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultManifest {
    format: String,
    version: u32,
    netlist: String,
    floorplan: String,
    metrics: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trace: Option<TraceRef>,
    #[serde(default)]
    files: BTreeMap<String, FileEntry>,
    columns: BTreeMap<String, ColumnEntry>,
}

/// A result part read into memory, checked.
pub struct PlaceResult {
    dir: PathBuf,
    hash: Hash,
    netlist: Hash,
    floorplan: Hash,
    metrics: serde_json::Map<String, serde_json::Value>,
    trace: Option<String>,
    files: BTreeMap<String, FileEntry>,
    pos_x: Vec<i32>,
    pos_y: Vec<i32>,
}

/// The manifest of a result part without its columns.
#[derive(Clone, Debug)]
pub struct ResultInfo {
    /// The hash of the netlist part it belongs to.
    pub netlist: Hash,
    /// The hash of the floorplan part it belongs to.
    pub floorplan: Hash,
    /// The blake3 hash of `result.json`.
    pub hash: Hash,
    /// The node count (the length of `pos_x`).
    pub nodes: u64,
    /// The column table (file, dtype, length and hash of each column), to bound the part by
    /// before it is opened.
    pub columns: BTreeMap<String, ColumnEntry>,
}

impl PlaceResult {
    /// Reads and checks the manifest of the result part in `dir` (format, column table, part
    /// hashes); no column is read.
    ///
    /// # Errors
    ///
    /// A manifest that is not valid.
    pub fn read_info(dir: &Path) -> Result<ResultInfo, Diag> {
        let path = dir.join(RESULT_FILE);
        let (m, hash): (ResultManifest, Hash) = manifest::read(&path)?;
        manifest::check_format(&path, &m.format, m.version, RESULT_FORMAT, RESULT_VERSION)?;
        manifest::check_columns(&m.columns, RESULT_COLUMNS)?;
        Ok(ResultInfo {
            netlist: parse_hex(&m.netlist, "result.netlist")?,
            floorplan: parse_hex(&m.floorplan, "result.floorplan")?,
            hash,
            nodes: len_of(&m.columns, "pos_x").unwrap_or(0),
            columns: m.columns,
        })
    }

    /// Opens and checks the result part in `dir` (columns; the extra files are checked
    /// when read with [`PlaceResult::read_file`]).
    ///
    /// # Errors
    ///
    /// Any code of this crate.
    pub fn open(dir: &Path) -> Result<PlaceResult, Diag> {
        let path = dir.join(RESULT_FILE);
        let (m, hash): (ResultManifest, Hash) = manifest::read(&path)?;
        manifest::check_format(&path, &m.format, m.version, RESULT_FORMAT, RESULT_VERSION)?;
        manifest::check_columns(&m.columns, RESULT_COLUMNS)?;
        let nodes = len_of(&m.columns, "pos_x").unwrap_or(0);
        let (pos_x, pos_y) = rayon::join(
            || read_req::<i32>(dir, &m.columns, "pos_x", nodes),
            || read_req::<i32>(dir, &m.columns, "pos_y", nodes),
        );
        let (pos_x, pos_y) = (pos_x?, pos_y?);
        let mut files = m.files;
        let trace = match m.trace {
            None => None,
            Some(TraceRef::Name(t)) => {
                if !files.contains_key(&t) {
                    return Err(Diag::new(
                        codes::MANIFEST_VALUE,
                        format!("trace `{}` is not listed under `files`", clip(&t)),
                    ));
                }
                Some(t)
            }
            Some(TraceRef::Entry(e)) => {
                let name = e.file.clone();
                match files.get(&name) {
                    Some(f) if *f != e => {
                        return Err(Diag::new(
                            codes::MANIFEST_VALUE,
                            format!(
                                "trace `{}` differs from the file of that name under `files`",
                                clip(&name)
                            ),
                        ));
                    }
                    Some(_) => {}
                    None => {
                        files.insert(name.clone(), e);
                    }
                }
                Some(name)
            }
        };
        for f in files.values() {
            check_name(&f.file)?;
            parse_hex(&f.blake3, &format!("file `{}`", clip(&f.file)))?;
        }
        Ok(PlaceResult {
            dir: dir.to_path_buf(),
            hash,
            netlist: parse_hex(&m.netlist, "result.netlist")?,
            floorplan: parse_hex(&m.floorplan, "result.floorplan")?,
            metrics: m.metrics,
            trace,
            files,
            pos_x,
            pos_y,
        })
    }

    /// Checks that this result belongs to `n` and `f`.
    ///
    /// # Errors
    ///
    /// [`codes::PART_MISMATCH`], [`codes::COLUMN_LENGTH`].
    pub fn check_parts(&self, n: &Netlist, f: &Floorplan) -> Result<(), Diag> {
        if self.netlist != n.manifest_hash() || self.floorplan != f.manifest_hash() {
            return Err(Diag::new(
                codes::PART_MISMATCH,
                "result names another netlist or floorplan part",
            ));
        }
        expect_len("pos_x", self.pos_x.len() as u64, n.nodes() as u64).map(|_| ())
    }

    /// Reads an extra file and checks its size and hash.
    ///
    /// # Errors
    ///
    /// [`codes::NO_FILE`] for an unknown name, [`codes::FILE_SIZE`], [`codes::COLUMN_HASH`],
    /// [`codes::IO`]. The allocation is the size the manifest gives, checked against the file.
    pub fn read_file(&self, name: &str) -> Result<Vec<u8>, Diag> {
        let e = self.files.get(name).ok_or_else(|| {
            Diag::new(
                codes::NO_FILE,
                format!("no file `{}` in the result", clip(name)),
            )
        })?;
        let path = self.dir.join(&e.file);
        let size = crate::column::regular_file(&path)?;
        if size != e.bytes {
            return Err(Diag::new(
                codes::FILE_SIZE,
                format!("file `{name}` has {size} bytes, the manifest {}", e.bytes),
            ));
        }
        let n = usize::try_from(size).map_err(|_| {
            Diag::new(
                codes::COUNT_RANGE,
                format!("file `{name}` is too large for this host"),
            )
        })?;
        let mut f = std::fs::File::open(&path).map_err(|x| io_err(&path, "cannot open", &x))?;
        let mut bytes = vec![0u8; n];
        f.read_exact(&mut bytes)
            .map_err(|x| io_err(&path, "cannot read", &x))?;
        let mut probe = [0u8; 1];
        if f.read(&mut probe)
            .map_err(|x| io_err(&path, "cannot read", &x))?
            != 0
        {
            return Err(Diag::new(
                codes::FILE_SIZE,
                format!("file `{name}` grew while it was read"),
            ));
        }
        if hex(blake3::hash(&bytes).as_bytes()) != e.blake3 {
            return Err(Diag::new(
                codes::COLUMN_HASH,
                format!("file `{name}` does not have its manifest hash"),
            ));
        }
        Ok(bytes)
    }

    /// The blake3 hash of `result.json`.
    #[must_use]
    pub fn manifest_hash(&self) -> Hash {
        self.hash
    }
    /// The netlist part hash.
    #[must_use]
    pub fn netlist_hash(&self) -> Hash {
        self.netlist
    }
    /// The floorplan part hash.
    #[must_use]
    pub fn floorplan_hash(&self) -> Hash {
        self.floorplan
    }
    /// The metrics.
    #[must_use]
    pub fn metrics(&self) -> &serde_json::Map<String, serde_json::Value> {
        &self.metrics
    }
    /// The name of the trace file under `files`, if any.
    #[must_use]
    pub fn trace(&self) -> Option<&str> {
        self.trace.as_deref()
    }
    /// The extra files.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, FileEntry> {
        &self.files
    }
    /// Placed lower-left x per node.
    #[must_use]
    pub fn pos_x(&self) -> &[i32] {
        &self.pos_x
    }
    /// Placed lower-left y per node.
    #[must_use]
    pub fn pos_y(&self) -> &[i32] {
        &self.pos_y
    }
}

/// Writes a result part.
pub struct ResultWriter {
    dir: PathBuf,
    netlist: Hash,
    floorplan: Hash,
    registry: Registry,
    files: Mutex<BTreeMap<String, FileEntry>>,
}

impl ResultWriter {
    /// Starts a result part in `dir` for the given netlist and floorplan parts.
    ///
    /// # Errors
    ///
    /// [`codes::IO`].
    pub fn create(dir: &Path, netlist: Hash, floorplan: Hash) -> Result<ResultWriter, Diag> {
        std::fs::create_dir_all(dir).map_err(|e| io_err(dir, "cannot create", &e))?;
        Ok(ResultWriter {
            dir: dir.to_path_buf(),
            netlist,
            floorplan,
            registry: Arc::new(Mutex::new(BTreeMap::new())),
            files: Mutex::new(BTreeMap::new()),
        })
    }

    /// Starts column `name` of `len` values.
    ///
    /// # Errors
    ///
    /// [`codes::NAME`], [`codes::IO`].
    pub fn column<T: Dtype>(&self, name: &str, len: u64) -> Result<ColumnWriter<T>, Diag> {
        ColumnWriter::create(&self.dir, name, len, self.registry.clone())
    }

    /// Writes a whole column at once.
    ///
    /// # Errors
    ///
    /// As [`ColumnWriter::finish`].
    pub fn column_all<T: Dtype>(&self, name: &str, values: &[T]) -> Result<ColumnEntry, Diag> {
        crate::column::write_all(&self.dir, name, values, &self.registry)
    }

    /// Writes an extra file (a picture, a trace) under `name`.
    ///
    /// # Errors
    ///
    /// [`codes::NAME`], [`codes::RESERVED_NAME`] for a name of the part's own files,
    /// [`codes::IO`].
    pub fn put_file(&self, name: &str, bytes: &[u8]) -> Result<(), Diag> {
        check_name(name)?;
        let own = name == RESULT_FILE
            || Path::new(name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("part"))
            || RESULT_COLUMNS
                .iter()
                .any(|(c, _, _)| name == format!("{c}.bin"));
        if own {
            return Err(Diag::new(
                codes::RESERVED_NAME,
                format!("`{name}` is the name of a file of the result part itself"),
            ));
        }
        let path = self.dir.join(name);
        let tmp = self.dir.join(format!("{name}.part"));
        std::fs::write(&tmp, bytes).map_err(|e| io_err(&tmp, "cannot write", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io_err(&path, "cannot rename to", &e))?;
        let entry = FileEntry {
            file: name.to_owned(),
            blake3: hex(blake3::hash(bytes).as_bytes()),
            bytes: bytes.len() as u64,
        };
        self.files
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned(), entry);
        Ok(())
    }

    /// Checks the columns and writes `result.json`; returns its hash.
    ///
    /// # Errors
    ///
    /// [`codes::COLUMN_MISSING`], [`codes::COLUMN_LENGTH`], [`codes::MANIFEST_VALUE`],
    /// [`codes::IO`].
    pub fn finish(
        self,
        metrics: serde_json::Map<String, serde_json::Value>,
        trace: Option<String>,
    ) -> Result<Hash, Diag> {
        let columns = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        manifest::check_columns(&columns, RESULT_COLUMNS)?;
        expect_len(
            "pos_y",
            len_of(&columns, "pos_y").unwrap_or(0),
            len_of(&columns, "pos_x").unwrap_or(0),
        )?;
        let files = self
            .files
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(t) = &trace
            && !files.contains_key(t)
        {
            return Err(Diag::new(
                codes::MANIFEST_VALUE,
                format!("trace `{t}` was not written with put_file"),
            ));
        }
        let m = ResultManifest {
            format: RESULT_FORMAT.to_owned(),
            version: RESULT_VERSION,
            netlist: hex(&self.netlist),
            floorplan: hex(&self.floorplan),
            metrics,
            trace: trace.map(TraceRef::Name),
            files,
            columns,
        };
        manifest::write(&self.dir.join(RESULT_FILE), &m)
    }
}
