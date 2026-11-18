//! `rtl.read`: the RTL sources of the design.
//!
//! Every file is read before the transaction starts. A path is made logical first: a path
//! under a named root `NAME=DIR` becomes `NAME/<path relative to DIR>`, and no host
//! directory reaches the design, a diagnostic or an event.

use std::path::Path;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::SYNTH_CONTRACTS;
use sc_format::{IO0001, IO0002};
use sc_frontend::codes::{ROOT_SPEC, RTL_ALREADY_READ, SOURCE_NOT_UTF8, SOURCE_REPEATED};
use sc_frontend::exchange::bundle::CompilationUnit;
use sc_frontend::rtl::{RTL, Rtl, RtlInput};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(RtlReadCmd));
}

/// The parameters of `rtl.read`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RtlReadParams {
    /// The source files, in compilation order.
    pub sources: Vec<String>,
    /// The headers that `` `include `` can reach. Only the files listed here and in `sources`
    /// are read; a file that is only under an include directory or root is not.
    #[serde(default)]
    pub headers: Vec<String>,
    /// The directories searched for includes, in order.
    #[serde(default)]
    pub include_dirs: Vec<String>,
    /// The macro definitions, each `NAME` or `NAME=VALUE`.
    #[serde(default)]
    pub defines: Vec<String>,
    /// The named roots, each `NAME=DIR`. The logical path of a file or include directory
    /// under `DIR` is `NAME/<path relative to DIR>`; the first matching root in order wins.
    /// A path under no root is kept as given and must be relative, without `..` and `.`
    /// segments.
    #[serde(default)]
    pub roots: Vec<String>,
    /// How the files form compilation units: `single` (all files are one unit) or `per_file`.
    /// IEEE 1800-2023 3.12.1 leaves it to the tool, so it has no default.
    pub compilation_unit: CompilationUnit,
}

/// The output of `rtl.read`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RtlRead {
    /// The number of source files stored.
    pub sources: u32,
    /// The number of headers stored.
    pub headers: u32,
    /// The size of all stored texts, in bytes.
    pub bytes: u64,
}

struct RtlReadCmd;

/// The contract row of `command`.
pub(super) fn contract(command: &str) -> &'static sc_api::fact::SynthContract {
    #[allow(
        clippy::expect_used,
        reason = "the table has a row for each synthesis command"
    )]
    SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == command)
        .expect("SYNTH_CONTRACTS has a row for each synthesis command")
}

impl Command<Ctx> for RtlReadCmd {
    type Params = RtlReadParams;
    type Output = RtlRead;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "rtl.read",
            "Read RTL source and header files",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["sources", "headers"],
        )
        .with_description(
            "Reads RTL source and header files into the design, with the include directories, the defines and the compilation-unit mode. It does not parse them; `synth.elaborate` does.\n\n\
            Paths are stored as logical paths. A path under a named root `NAME=DIR` is stored as `NAME/<path relative to DIR>`, and no host directory is stored, so the design does not depend on where the files were.\n\n\
            The design takes RTL once; a second read is an error. A failed read leaves the design as it was. The `compilation_unit` mode has no default, because the language standard leaves it to the tool.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read one SystemVerilog file",
                r#"[[step]]
path = "rtl"
command = "rtl.read"
params = { sources = ["bench/reference/smoke/mac4.sv"], compilation_unit = "single" }
"#,
            ),
        ]})
        .with_see_also(&["synth.elaborate"])
        .with_diagnostics(&["RTL0001", "RTL0002", "RTL0003", "RTL0004", "RTL0005", "RTL0007", "RTL0013"])
        .with_undoable(true)
        .with_facts(
            contract("rtl.read").requires,
            contract("rtl.read").provides,
            contract("rtl.read").invalidates,
        )
        .with_plain_strings(&["defines", "include_dirs", "roots"])
    }

    fn run(&self, ctx: &mut Ctx, p: RtlReadParams) -> Result<RtlRead, Diagnostic> {
        if ctx.db.snapshot().design.ext::<Rtl>(&RTL).is_some() {
            return Err(Diagnostic::new(
                RTL_ALREADY_READ,
                "the design already holds RTL sources",
            ));
        }
        let roots = parse_roots(&p.roots).map_err(|d| fail(ctx, d, "reading RTL"))?;
        let (sources, repeats) = without_repeats(&logical_files(&p.sources, &roots));
        for d in repeats {
            ctx.env.emit(d);
        }
        let headers = logical_files(&p.headers, &roots);
        let include_dirs: Vec<String> = p.include_dirs.iter().map(|d| logical(d, &roots)).collect();
        let defines: Vec<(String, Option<String>)> = p
            .defines
            .iter()
            .map(|d| match d.split_once('=') {
                Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
                None => (d.clone(), None),
            })
            .collect();
        // The paths, define names and duplicates are checked before any file is read, so a
        // path that is not logical is never part of a message.
        let blank = |files: &[(String, String)]| -> Vec<(String, String)> {
            files
                .iter()
                .map(|(_, l)| (l.clone(), String::new()))
                .collect()
        };
        let check = Rtl::new(RtlInput {
            sources: blank(&sources),
            headers: blank(&headers),
            include_dirs: include_dirs.clone(),
            defines: defines.clone(),
            unit: p.compilation_unit,
        });
        if let Err(diags) = check {
            return Err(fail(ctx, diags, "reading RTL"));
        }
        let mut diags = Vec::new();
        let mut read_all = |files: &[(String, String)]| -> Vec<(String, String)> {
            let mut out = Vec::new();
            for (host, logical) in files {
                if let Some(text) = read_file(host, logical, &mut diags) {
                    out.push((logical.clone(), text));
                }
            }
            out
        };
        let sources = read_all(&sources);
        let headers = read_all(&headers);
        if !diags.is_empty() {
            return Err(fail(ctx, diags, "reading RTL"));
        }
        let bytes: u64 = sources
            .iter()
            .chain(&headers)
            .map(|(_, t)| t.len() as u64)
            .sum();
        let counts = (count(sources.len()), count(headers.len()));
        let rtl = Rtl::new(RtlInput {
            sources,
            headers,
            include_dirs,
            defines,
            unit: p.compilation_unit,
        })
        .map_err(|d| fail(ctx, d, "reading RTL"))?;
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(rtl)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("rtl.read");
        Ok(RtlRead {
            sources: counts.0,
            headers: counts.1,
            bytes,
        })
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A root: its name and its host directory.
struct Root {
    name: String,
    dir: String,
}

/// Whether `name` is a root name: `A-Za-z0-9._-`, not empty, not `.` or `..`.
fn valid_root_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Parses the roots `NAME=DIR`.
///
/// # Errors
/// `RTL0007` for each root that is not written `NAME=DIR`. The message gives the number of
/// the root, never its text, because the directory is a host path.
fn parse_roots(specs: &[String]) -> Result<Vec<Root>, Vec<Diagnostic>> {
    let mut roots = Vec::new();
    let mut diags = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        match spec.split_once('=') {
            Some((name, dir)) if valid_root_name(name) && !dir.is_empty() => roots.push(Root {
                name: name.to_owned(),
                dir: dir.to_owned(),
            }),
            _ => diags.push(Diagnostic::new(
                ROOT_SPEC,
                format!(
                    "root {} is not `NAME=DIR`: NAME uses only A-Z a-z 0-9 . _ - and is not \
                     `.` or `..`, and DIR is not empty",
                    i + 1
                ),
            )),
        }
    }
    if diags.is_empty() {
        Ok(roots)
    } else {
        Err(diags)
    }
}

/// The logical path of `path`: under the first root that holds it, `NAME/<rest>`; otherwise
/// the path as given.
fn logical(path: &str, roots: &[Root]) -> String {
    let p = Path::new(path);
    for r in roots {
        if let Ok(rest) = p.strip_prefix(&r.dir) {
            let mut out = r.name.clone();
            for c in rest.components() {
                out.push('/');
                out.push_str(&c.as_os_str().to_string_lossy());
            }
            return out;
        }
    }
    path.to_owned()
}

/// The sources without a file that is listed again, and a note for each one that was left out.
/// A file is the same file when its canonical host path is the same, so a symlink or a `.`
/// segment is no second file; a path that cannot be resolved is its own file (the read reports
/// it). The first position stays; positions count from 1.
fn without_repeats(files: &[(String, String)]) -> (Vec<(String, String)>, Vec<Diagnostic>) {
    let mut first: std::collections::BTreeMap<std::path::PathBuf, usize> =
        std::collections::BTreeMap::new();
    let mut kept: Vec<(String, String)> = Vec::new();
    let mut notes = Vec::new();
    for (i, (host, logical)) in files.iter().enumerate() {
        let key = std::fs::canonicalize(host).unwrap_or_else(|_| std::path::PathBuf::from(host));
        if let Some(&at) = first.get(&key) {
            let was = &files[at].1;
            let how = if was == logical {
                format!("`{logical}`")
            } else {
                format!("`{logical}` (the same file as `{was}`)")
            };
            notes.push(
                Diagnostic::new(
                    SOURCE_REPEATED,
                    format!(
                        "source {how} at position {} is listed again from position {}; it is \
                         read once, at position {}",
                        i + 1,
                        at + 1,
                        at + 1
                    ),
                )
                .with_payload(serde_json::json!({
                    "path": logical, "first": was, "position": i + 1, "first_position": at + 1
                })),
            );
        } else {
            first.insert(key, i);
            kept.push((host.clone(), logical.clone()));
        }
    }
    (kept, notes)
}

/// Each file as (host path, logical path).
fn logical_files(files: &[String], roots: &[Root]) -> Vec<(String, String)> {
    files
        .iter()
        .map(|f| (f.clone(), logical(f, roots)))
        .collect()
}

/// Reads one file as UTF-8 text. Messages name the logical path only.
fn read_file(host: &str, logical: &str, diags: &mut Vec<Diagnostic>) -> Option<String> {
    match std::fs::metadata(host) {
        Ok(m) if m.len() > u64::from(u32::MAX) => {
            diags.push(Diagnostic::new(
                IO0001,
                format!("`{logical}` is longer than {} bytes", u32::MAX),
            ));
            return None;
        }
        Ok(_) => {}
        Err(e) => {
            diags.push(Diagnostic::new(
                IO0002,
                format!("cannot read `{logical}`: {e}"),
            ));
            return None;
        }
    }
    let bytes = match std::fs::read(host) {
        Ok(b) => b,
        Err(e) => {
            diags.push(Diagnostic::new(
                IO0002,
                format!("cannot read `{logical}`: {e}"),
            ));
            return None;
        }
    };
    match String::from_utf8(bytes) {
        Ok(t) => Some(t),
        Err(e) => {
            diags.push(Diagnostic::new(
                SOURCE_NOT_UTF8,
                format!(
                    "`{logical}` is not UTF-8: the first invalid byte is at offset {}",
                    e.utf8_error().valid_up_to()
                ),
            ));
            None
        }
    }
}
