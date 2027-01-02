//! The inputs of a request and where they come from: a local file (sent to the store when the
//! store lacks it), an object already in the store (named by its blake3 hash), or an output of
//! a done job (`<job id>:<output>`, resolved from that job's `result.json`). Only local files
//! are ever sent; the other two are checked on the far side and cost one listing.
//!
//! An input that starts like a JSON object (see [`starts_like_object`]) is parsed as a stream
//! (at most [`DOC_CAP`] bytes): a JSON object with a string `format` and an integer `version`,
//! wherever the keys sit, is a document of a format. It is checked against the `accepts` of the
//! engine, and the files its `columns` name by hash belong to it: the columns of a local
//! manifest are sent with it (each hashed here first, so the store never holds a file under a
//! wrong hash), the columns of a stored manifest must be in the store. An input that starts like
//! a JSON object and is larger than the cap is `WRK0233`, one that does not parse is `WRK0241`;
//! neither is taken as a plain file. Any other input is a plain file. When the engine lists no
//! `accepts`, the note `WRK0240` says how each input was taken.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use serde_json::{Map, Value};

use crate::codes;
use crate::offload::config::{Engine, Host};
use crate::offload::job::{
    EngineId, FileRef, Hash, JobId, Limits, Request, Resources, clip, is_hex_hash,
};
use crate::offload::run::{Cursor, Phase, bad_request, outcome, probe, transport_error};
use crate::offload::store::{Store, hash_file};
use crate::pin::valid_name;

/// The largest input that is read as a document of a format, in bytes: the manifest cap of the
/// placement bundle (256 MiB). A document is parsed as a stream, keeping only `format`,
/// `version` and `columns`.
pub const DOC_CAP: u64 = 256 << 20;

/// The bytes at the start of a stored object that the listing returns, to decide whether it
/// starts like a JSON object.
pub const HEAD: usize = 4096;

/// True when `head`, the first bytes of an input, starts like a JSON object: its first two
/// bytes that are not white space are `{` and then `"` or `}`.
#[must_use]
pub fn starts_like_object(head: &[u8]) -> bool {
    let mut it = head.iter().filter(|b| !b.is_ascii_whitespace());
    it.next() == Some(&b'{') && matches!(it.next(), Some(b'"' | b'}'))
}

/// The top-level fields of a JSON object that the runner reads; the others are skipped while
/// parsing, wherever they sit.
#[derive(serde::Deserialize)]
struct DocHead {
    #[serde(default)]
    format: Option<Value>,
    #[serde(default)]
    version: Option<Value>,
    #[serde(default)]
    columns: Option<Value>,
}

/// Where an input comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A local file.
    Path(PathBuf),
    /// An object of the store of the host, by its hash.
    Stored(Hash),
    /// An output of a done job of the host.
    From {
        /// The job.
        job: JobId,
        /// The output name in its `result.json`.
        output: String,
    },
}

impl Source {
    /// How the source is written in messages and views.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Source::Path(p) => format!("path {}", p.display()),
            Source::Stored(h) => format!("blake3 {}", h.to_hex()),
            Source::From { job, output } => format!("from {job}:{output}"),
        }
    }
}

/// One input of a request: its name and where it comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputSpec {
    /// The name the engine knows it by.
    pub name: String,
    /// Where it comes from.
    pub source: Source,
}

/// What [`prepare`] found about one input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputInfo {
    /// The input name.
    pub name: String,
    /// [`Source::describe`].
    pub source: String,
    /// Its reference in the request.
    pub file: FileRef,
    /// `format vN` when it is a document of a format.
    pub format: Option<String>,
    /// The column files its manifest names.
    pub columns: usize,
}

/// A request ready to submit.
#[derive(Clone, Debug)]
pub struct Prepared {
    /// The request.
    pub request: Request,
    /// The local files to stage by hash: local inputs and the columns of local manifests.
    pub files: Vec<(Hash, PathBuf)>,
    /// The objects that must already be in the store: inputs by hash or from a job, and the
    /// columns of their manifests.
    pub stored: Vec<Hash>,
    /// One entry per input, in name order.
    pub inputs: Vec<InputInfo>,
    /// Notes for the user (`WRK0227`).
    pub notes: Vec<Diagnostic>,
}

/// A document of a format: the head of a bundle manifest or any JSON object with `format` and
/// `version`.
struct Doc {
    format: String,
    version: u64,
    /// The columns: key, file name, hash.
    columns: Vec<(String, Option<String>, Hash)>,
}

/// Reads an input that starts like a JSON object from `reader` (at most [`DOC_CAP`] bytes, as a
/// stream). `Ok(None)` when it is a JSON object without a string `format` and an integer
/// `version`; `WRK0241` when it is not valid JSON.
fn parse_doc(input: &str, reader: impl std::io::Read) -> Result<Option<Doc>, Diagnostic> {
    let r = std::io::BufReader::new(std::io::Read::take(reader, DOC_CAP));
    let head = serde_json::from_reader::<_, DocHead>(r).map_err(|e| {
        Diagnostic::new(
            codes::OFFLOAD_DOC_NOT_JSON,
            format!("input `{input}` starts like a JSON object and is not valid JSON: {e}"),
        )
    })?;
    let (Some(Value::String(format)), Some(version)) =
        (head.format, head.version.as_ref().and_then(Value::as_u64))
    else {
        return Ok(None);
    };
    let bad = |m: String| Diagnostic::new(codes::OFFLOAD_DOC_COLUMNS, m);
    let mut columns = Vec::new();
    if let Some(cols) = head.columns {
        let Value::Object(cols) = cols else {
            return Err(bad(format!(
                "input `{input}` is a `{}` document whose `columns` is not an object",
                clip(&format)
            )));
        };
        for (key, e) in cols {
            let h = e
                .get("blake3")
                .and_then(Value::as_str)
                .filter(|h| is_hex_hash(h));
            let Some(h) = h.and_then(|h| Hash::from_hex(h).ok()) else {
                return Err(bad(format!(
                    "column `{}` of input `{input}` has no `blake3` of 64 lower-case hex digits",
                    clip(&key)
                )));
            };
            let file = e.get("file").and_then(Value::as_str).map(str::to_owned);
            columns.push((key, file, h));
        }
    }
    Ok(Some(Doc {
        format,
        version,
        columns,
    }))
}

fn too_large(input: &str, bytes: u64) -> Diagnostic {
    Diagnostic::new(
        codes::OFFLOAD_DOC_TOO_LARGE,
        format!(
            "input `{input}` starts like a JSON object but has {bytes} bytes, more than the document cap of {DOC_CAP}"
        ),
    )
}

/// One object of the store as [`stat`] saw it.
struct Obj {
    bytes: u64,
    /// Its first bytes, at most the cap of the listing.
    head: Vec<u8>,
}

/// The script that describes objects of the store: `sh -c STAT sh <dir> <cap> <hash>...`.
/// Prints `none <hash>`, or `obj <hash> <size> <n>`, `n` bytes (the first `cap` bytes of the
/// object) and a line break.
const STAT: &str = r#"LC_ALL=C; export LC_ALL; d=$1; cap=$2; shift 2; for h in "$@"; do if [ -f "$d/$h" ]; then s=$(stat -c %s -- "$d/$h") || exit 1; c=$(head -c "$cap" -- "$d/$h"; echo x); c=${c%x}; echo "obj $h $s ${#c}"; printf '%s\n' "$c"; else echo "none $h"; fi; done"#;

/// Describes the objects `hashes` of the store of `host`, with their first `cap` bytes.
#[allow(
    clippy::many_single_char_names,
    reason = "the fields of one line of the script output"
)]
fn stat(host: &Host, hashes: &[Hash], cap: usize) -> Result<BTreeMap<[u8; 32], Obj>, Diagnostic> {
    let mut out = BTreeMap::new();
    if hashes.is_empty() {
        return Ok(out);
    }
    let store = Store::new(&host.root);
    let hex: Vec<String> = hashes.iter().map(|h| h.to_hex().to_string()).collect();
    let cap_s = cap.to_string();
    let mut argv: Vec<&str> = vec!["sh", "-c", STAT, "sh", store.dir(), &cap_s];
    argv.extend(hex.iter().map(String::as_str));
    let o = host.transport.exec(&argv)?;
    if !o.success() || o.truncated {
        return Err(transport_error(host, "describing objects of the store", &o));
    }
    let bad = |what: &str| {
        Diagnostic::new(
            codes::OFFLOAD_TRANSPORT,
            format!(
                "describing objects of the store on {} printed something unexpected: {}",
                host.transport.describe(),
                clip(what)
            ),
        )
    };
    let mut c = Cursor {
        b: &o.stdout,
        at: 0,
    };
    for (h, x) in hashes.iter().zip(&hex) {
        let l = c.line().ok_or_else(|| bad("a line is missing"))?;
        if l == format!("none {x}") {
            continue;
        }
        let f: Vec<&str> = l.split_whitespace().collect();
        let (bytes, n) = match f.as_slice() {
            ["obj", g, s, n] if *g == x => (
                s.parse::<u64>().map_err(|_| bad(l))?,
                n.parse::<usize>().map_err(|_| bad(l))?,
            ),
            _ => return Err(bad(l)),
        };
        let content = c.bytes(n).ok_or_else(|| bad("an object is cut short"))?;
        out.insert(
            *h.as_bytes(),
            Obj {
                bytes,
                head: content.to_vec(),
            },
        );
    }
    Ok(out)
}

fn not_in_store(host: &Host, what: &str, h: &Hash) -> Diagnostic {
    Diagnostic::new(
        codes::OFFLOAD_NOT_IN_STORE,
        format!(
            "{what}: the store of host `{}` has no object {}",
            host.alias,
            h.to_hex()
        ),
    )
}

/// Resolves `inputs` on `host` and builds the request for `engine`: local files are hashed,
/// inputs by hash and from a job are checked on the far side (one listing), documents of a
/// format are checked against the `accepts` of the engine, and the columns their manifests name
/// join the files to stage (local manifest) or the objects that must be stored (stored one).
///
/// # Errors
///
/// `WRK0218` for an input name outside `A-Z a-z 0-9 . _ -` or used twice, or a local input
/// that cannot be read; `WRK0215` for a job the host does not have, `WRK0223` for one that is
/// not done, `WRK0224` for an output it does not have; `WRK0222` for an object the store lacks;
/// `WRK0236` for a stored object of another size than its job states; `WRK0233` for an input
/// that starts like a JSON object and is larger than the document cap, `WRK0241` for one that
/// does not parse; `WRK0234` for a document with malformed `columns`; `WRK0207` for a copy of a
/// stored document that does not match its hash; `WRK0225` for a document the engine does not
/// accept; `WRK0226` for a local column file that does not match its manifest; and the errors
/// of the transport.
#[allow(
    clippy::many_single_char_names,
    reason = "the hash, size and content of each input"
)]
pub fn prepare(
    host: &Host,
    engine: &Engine,
    inputs: &[InputSpec],
    params: Map<String, Value>,
    limits: Limits,
    resources: Resources,
) -> Result<Prepared, Diagnostic> {
    check_names(inputs)?;
    let resolved = resolve(host, inputs)?;
    // One listing for every input that is not local, with the content of small ones.
    let remote: Vec<Hash> = inputs
        .iter()
        .zip(&resolved)
        .filter(|(i, _)| !matches!(i.source, Source::Path(_)))
        .map(|(_, r)| r.0)
        .collect();
    let objs = stat(host, &remote, HEAD)?;
    let mut files: Vec<(Hash, PathBuf)> = Vec::new();
    let mut stored: Vec<Hash> = Vec::new();
    let mut infos = Vec::with_capacity(inputs.len());
    let mut refs = BTreeMap::new();
    let mut unchecked = Vec::new();
    // Columns of stored manifests: (input, column key, hash).
    let mut deps: Vec<(String, String, Hash)> = Vec::new();
    for (i, (h, bytes, local_doc)) in inputs.iter().zip(resolved) {
        let name = &i.name;
        let (bytes, doc) = if let Source::Path(p) = &i.source {
            files.push((h, p.clone()));
            (bytes.unwrap_or(0), local_doc)
        } else {
            stored.push(h);
            let (bytes, head) = in_store(host, i, &objs, h, bytes)?;
            (bytes, stored_doc(host, name, h, bytes, &head)?)
        };
        let mut info = InputInfo {
            name: name.clone(),
            source: i.source.describe(),
            file: FileRef::new(&h, bytes),
            format: None,
            columns: 0,
        };
        match doc {
            None => unchecked.push(name.clone()),
            Some(d) => {
                accepted(engine, name, &d)?;
                info.format = Some(format!("{} v{}", d.format, d.version));
                info.columns = d.columns.len();
                match &i.source {
                    Source::Path(p) => {
                        let dir = p.parent().unwrap_or(Path::new("."));
                        local_columns(name, dir, &d, &mut files)?;
                    }
                    _ => deps.extend(
                        d.columns
                            .iter()
                            .map(|(k, _, ch)| (name.clone(), k.clone(), *ch)),
                    ),
                }
            }
        }
        refs.insert(name.clone(), info.file.clone());
        infos.push(info);
    }
    stored.extend(stored_columns(host, &deps)?);
    let mut notes = Vec::new();
    if !engine.accepts.is_empty() && !unchecked.is_empty() {
        notes.push(Diagnostic::new(
            codes::OFFLOAD_INPUT_UNCHECKED,
            format!(
                "inputs not checked against the accepts of engine `{}` (not a document of a format): {}",
                engine.name,
                unchecked.join(", ")
            ),
        ));
    }
    infos.sort_by(|a, b| a.name.cmp(&b.name));
    if engine.accepts.is_empty() && !infos.is_empty() {
        notes.push(kinds_note(engine, &infos));
    }
    let request = Request::new(
        EngineId {
            name: engine.name.clone(),
            version: engine.version.clone(),
        },
        refs,
        params,
        limits,
        resources,
    );
    Ok(Prepared {
        request,
        files,
        stored,
        inputs: infos,
        notes,
    })
}

/// The note `WRK0240`: how each input was taken, in name order, for an engine without
/// `accepts`.
fn kinds_note(engine: &Engine, infos: &[InputInfo]) -> Diagnostic {
    let each: Vec<String> = infos
        .iter()
        .map(|i| match &i.format {
            Some(f) => format!(
                "{} is a {f} document with {} column files",
                i.name, i.columns
            ),
            None => format!("{} is a plain file", i.name),
        })
        .collect();
    Diagnostic::new(
        codes::OFFLOAD_INPUT_KINDS,
        format!(
            "engine `{}` lists no accepts, so no input is checked against a format: {}",
            engine.name,
            each.join("; ")
        ),
    )
}

/// Checks the input names: each a plain name, none twice.
fn check_names(inputs: &[InputSpec]) -> Result<(), Diagnostic> {
    let mut names = BTreeSet::new();
    for i in inputs {
        if !valid_name(&i.name) {
            return Err(bad_request(format!(
                "input name `{}` is not valid: use A-Z a-z 0-9 . _ - and not `.` or `..`",
                clip(&i.name)
            )));
        }
        if !names.insert(i.name.as_str()) {
            return Err(bad_request(format!(
                "input name `{}` is used twice",
                i.name
            )));
        }
    }
    Ok(())
}

/// An input resolved: its hash, its size (`None` when the store must say) and, for a local
/// file, the document it is.
type Resolved = (Hash, Option<u64>, Option<Doc>);

/// Resolves each input in input order: a local file is hashed, an object of the store is its
/// hash, an output of a job is read from the result of that job (each job probed once).
fn resolve(host: &Host, inputs: &[InputSpec]) -> Result<Vec<Resolved>, Diagnostic> {
    // The local files are hashed at once, the largest first, each in blocks of 1 MiB: the memory
    // is one block per thread; a document is parsed as a stream. Results are in input order and
    // the error is that of the first input that fails.
    let local: Vec<Option<LocalInput>> = craft_kernel::try_map_costed(
        inputs,
        |i| match &i.source {
            Source::Path(p) => std::fs::metadata(p).map_or(0, |m| m.len()),
            _ => 0,
        },
        |_, i| match &i.source {
            Source::Path(p) => read_local(&i.name, p).map(Some),
            _ => Ok(None),
        },
    )?;
    let mut resolved: Vec<Resolved> = Vec::with_capacity(inputs.len());
    // The jobs named by `from`, probed once each.
    let mut jobs: BTreeMap<JobId, crate::offload::job::JobResult> = BTreeMap::new();
    for (i, local) in inputs.iter().zip(local) {
        let name = &i.name;
        match &i.source {
            Source::Path(_) => {
                let (h, bytes, doc) =
                    local.ok_or_else(|| bad_request(format!("input `{name}`")))?;
                resolved.push((h, Some(bytes), doc));
            }
            Source::Stored(h) => resolved.push((*h, None, None)),
            Source::From { job, output } => {
                if !jobs.contains_key(job) {
                    let s = probe(host, job)?.ok_or_else(|| {
                        Diagnostic::new(
                            codes::OFFLOAD_UNKNOWN_JOB,
                            format!(
                                "input `{name}` is from job {job}, which host `{}` does not have",
                                host.alias
                            ),
                        )
                    })?;
                    if s.phase != Phase::Done {
                        return Err(Diagnostic::new(
                            codes::OFFLOAD_SOURCE_NOT_DONE,
                            format!(
                                "input `{name}` is from job {job}, which is {}, not done",
                                s.phase.as_str()
                            ),
                        ));
                    }
                    jobs.insert(job.clone(), outcome(&s)?);
                }
                let r = &jobs[job];
                let f = r.outputs.get(output).ok_or_else(|| {
                    Diagnostic::new(
                        codes::OFFLOAD_NO_SUCH_OUTPUT,
                        format!(
                            "input `{name}` is from output `{}` of job {job}, which has: {}",
                            clip(output),
                            r.outputs.keys().cloned().collect::<Vec<_>>().join(", ")
                        ),
                    )
                })?;
                resolved.push((f.hash()?, Some(f.bytes), None));
            }
        }
    }
    Ok(resolved)
}

/// The size and the first bytes of input `i` in the store, as the listing `objs` saw it;
/// `bytes` is the size the result of its job states, if any.
fn in_store(
    host: &Host,
    i: &InputSpec,
    objs: &BTreeMap<[u8; 32], Obj>,
    h: Hash,
    bytes: Option<u64>,
) -> Result<(u64, Vec<u8>), Diagnostic> {
    let name = &i.name;
    let o = objs.get(h.as_bytes()).ok_or_else(|| {
        not_in_store(
            host,
            &format!("input `{name}` ({})", i.source.describe()),
            &h,
        )
    })?;
    if let Some(b) = bytes
        && b != o.bytes
    {
        return Err(Diagnostic::new(
            codes::OFFLOAD_OBJECT_SIZE,
            format!(
                "input `{name}`: object {} of the store has {} bytes, its job states {b}",
                h.to_hex(),
                o.bytes
            ),
        ));
    }
    Ok((o.bytes, o.head.clone()))
}

/// A private folder (mode 0700) in the temporary folder of this host, removed with its content
/// when dropped.
struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new() -> std::io::Result<PrivateDir> {
        use std::os::unix::fs::DirBuilderExt as _;
        let p = std::env::temp_dir().join(format!("sc-offload-{}", crate::offload::store::nonce()));
        std::fs::DirBuilder::new().mode(0o700).create(&p)?;
        Ok(PrivateDir(p))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The document that the stored object `h` of `bytes` bytes is, from its first bytes `head`:
/// none when it does not start like a JSON object; else it is copied into a private folder of
/// this host (at most [`DOC_CAP`] bytes), its hash checked against `h`, parsed as a stream and
/// removed, on every path.
fn stored_doc(
    host: &Host,
    name: &str,
    h: Hash,
    bytes: u64,
    head: &[u8],
) -> Result<Option<Doc>, Diagnostic> {
    if !starts_like_object(head) {
        return Ok(None);
    }
    if bytes > DOC_CAP {
        return Err(too_large(name, bytes));
    }
    let copy_err = |e: std::io::Error| {
        Diagnostic::new(
            codes::OFFLOAD_TRANSPORT,
            format!(
                "input `{name}`: the document {} was not copied from the store: {e}",
                h.to_hex()
            ),
        )
    };
    let dir = PrivateDir::new().map_err(copy_err)?;
    let tmp = dir.0.join("doc.json");
    let store = Store::new(&host.root);
    host.transport.get(&store.path(&h), &tmp, bytes)?;
    let (g, _) = hash_file(&tmp).map_err(copy_err)?;
    if g != h {
        return Err(Diagnostic::new(
            codes::OFFLOAD_STAGING_MISMATCH,
            format!(
                "input `{name}`: the copy of the document {} from the store has blake3 {}",
                h.to_hex(),
                g.to_hex()
            ),
        ));
    }
    parse_doc(name, std::fs::File::open(&tmp).map_err(copy_err)?)
}

/// Checks a document against the `accepts` of the engine; an empty list accepts any.
fn accepted(engine: &Engine, name: &str, d: &Doc) -> Result<(), Diagnostic> {
    if engine.accepts.is_empty()
        || engine
            .accepts
            .iter()
            .any(|a| a.format == d.format && u64::from(a.version) == d.version)
    {
        return Ok(());
    }
    Err(Diagnostic::new(
        codes::OFFLOAD_NOT_ACCEPTED,
        format!(
            "input `{name}` is `{}` v{}; engine `{}` accepts: {}",
            clip(&d.format),
            d.version,
            engine.name,
            engine
                .accepts
                .iter()
                .map(|a| format!("{} v{}", a.format, a.version))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ))
}

/// Checks that the store has every column of the stored documents `deps` (input, column,
/// hash), with one listing; returns the hashes, each once, in order.
fn stored_columns(host: &Host, deps: &[(String, String, Hash)]) -> Result<Vec<Hash>, Diagnostic> {
    if deps.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = BTreeSet::new();
    let hashes: Vec<Hash> = deps
        .iter()
        .map(|d| d.2)
        .filter(|h| seen.insert(*h.as_bytes()))
        .collect();
    let have = stat(host, &hashes, 0)?;
    for (input, key, h) in deps {
        if !have.contains_key(h.as_bytes()) {
            return Err(not_in_store(
                host,
                &format!("column `{}` of input `{input}`", clip(key)),
                h,
            ));
        }
    }
    Ok(hashes)
}

/// The hash, the size and the document of a local input.
type LocalInput = (Hash, u64, Option<Doc>);

/// Reads a local input: see [`LocalInput`]. A file that starts like a JSON object is parsed as
/// a stream; one larger than [`DOC_CAP`] is `WRK0233`.
fn read_local(name: &str, p: &Path) -> Result<LocalInput, Diagnostic> {
    use std::io::Read as _;
    let err = |e: std::io::Error| bad_request(format!("input `{name}` ({}): {e}", p.display()));
    let (h, bytes) = hash_file(p).map_err(err)?;
    let mut head = Vec::with_capacity(HEAD);
    std::fs::File::open(p)
        .and_then(|f| f.take(HEAD as u64).read_to_end(&mut head))
        .map_err(err)?;
    if !starts_like_object(&head) {
        return Ok((h, bytes, None));
    }
    if bytes > DOC_CAP {
        return Err(too_large(name, bytes));
    }
    let doc = parse_doc(name, std::fs::File::open(p).map_err(err)?)?;
    Ok((h, bytes, doc))
}

/// Adds the column files of the local manifest `d` (in `dir`) to `files`, each hashed and
/// checked against the manifest. The columns are hashed at once, each in blocks of 1 MiB (the
/// memory is one block per thread); the first column in manifest order that fails is the
/// error, at any thread count.
fn local_columns(
    input: &str,
    dir: &Path,
    d: &Doc,
    files: &mut Vec<(Hash, PathBuf)>,
) -> Result<(), Diagnostic> {
    let mismatch = |m: String| Diagnostic::new(codes::OFFLOAD_COLUMN_MISMATCH, m);
    let mut paths = Vec::with_capacity(d.columns.len());
    for (key, file, _) in &d.columns {
        let Some(file) = file.as_deref().filter(|f| valid_name(f)) else {
            return Err(Diagnostic::new(
                codes::OFFLOAD_DOC_COLUMNS,
                format!(
                    "column `{}` of local input `{input}` has no `file` that is a plain name",
                    clip(key)
                ),
            ));
        };
        paths.push(dir.join(file));
    }
    let items: Vec<(&String, &PathBuf)> = d.columns.iter().map(|(k, _, _)| k).zip(&paths).collect();
    let hashes = craft_kernel::try_map_costed(
        &items,
        |(_, p)| std::fs::metadata(p).map_or(0, |m| m.len()),
        |_, (key, p)| {
            hash_file(p).map(|(g, _)| g).map_err(|e| {
                mismatch(format!(
                    "column `{key}` of input `{input}` ({}): {e}",
                    p.display()
                ))
            })
        },
    )?;
    for (((key, _, h), p), g) in d.columns.iter().zip(paths).zip(hashes) {
        if g != *h {
            return Err(mismatch(format!(
                "column `{key}` of input `{input}` ({}) has blake3 {}, the manifest names {}",
                p.display(),
                g.to_hex(),
                h.to_hex()
            )));
        }
        files.push((*h, p));
    }
    Ok(())
}
