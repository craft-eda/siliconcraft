//! `read`: the RTL sources of the design.
//!
//! Every file is read before the transaction starts. A path is made logical first: a path
//! under a named root `NAME=DIR` becomes `NAME/<path relative to DIR>`, and no host
//! directory reaches the design, a diagnostic or an event.

use std::path::Path;
use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::SYNTH_CONTRACTS;
use craft_format::{IO0001, IO0002};
use craft_frontend::codes::{
    NO_COMPILATION_UNIT, ROOT_SPEC, RTL_ALREADY_READ, SOURCE_EXTENSION, SOURCE_NOT_UTF8,
    SOURCE_REPEATED,
};
use craft_frontend::exchange::bundle::CompilationUnit;
use craft_frontend::rtl::{RTL, Rtl, RtlInput};
use craft_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(RtlReadCmd));
}

/// The extensions of RTL files, in any case. No standard defines them (IEEE 1800, IEEE
/// 1364 and IEEE 1076 do not). `.sv`, `.v`, `.svh` and `.vh` are `SystemVerilog`/Verilog;
/// `.vhd` and `.vhdl` are VHDL.
const RTL_EXTENSIONS: [&str; 6] = ["sv", "v", "svh", "vh", "vhd", "vhdl"];

/// The extensions recognised as VHDL sources (in any case).
const VHDL_EXTENSIONS: [&str; 2] = ["vhd", "vhdl"];

/// Whether `path` has a VHDL source extension.
fn is_vhdl_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VHDL_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The parameters of `read`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RtlReadParams {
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
    /// How `SystemVerilog`/Verilog files form compilation units: `single` (all files are one
    /// unit) or `per_file`. IEEE 1800-2023 3.12.1 leaves it to the tool, so it has no default
    /// for `SystemVerilog`/Verilog. Not used for VHDL.
    #[serde(default)]
    pub compilation_unit: Option<CompilationUnit>,
    /// Target VHDL library name for VHDL sources (default `"work"`, IEEE Std 1076-2008 13.2).
    #[serde(default)]
    pub library: Option<String>,
    /// Extra extensions of source files, with or without the dot (for example `["vg", "vo"]`),
    /// in any case. The extensions `.sv`, `.v`, `.svh`, `.vh`, `.vhd` and `.vhdl` are always
    /// accepted; any other extension of a source is `RTL0014`.
    #[serde(default)]
    pub extensions: Vec<String>,
}

/// The output of `read`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct RtlRead {
    /// The number of source files stored.
    pub sources: u32,
    /// The number of headers stored.
    pub headers: u32,
    /// The size of all stored texts, in bytes.
    pub bytes: u64,
}

struct RtlReadCmd;

/// The contract row of `command`.
pub(super) fn contract(command: &str) -> &'static craft_api::fact::SynthContract {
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
            "read",
            "Read RTL source and header files",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["sources", "headers"],
        )
        .with_description(
            "Reads RTL source and header files into the design, with the include directories, the defines and the compilation-unit mode (for SystemVerilog/Verilog) or the target library (for VHDL). It does not parse them; `elaborate` does.\n\n\
            Paths are stored as logical paths. A path under a named root `NAME=DIR` is stored as `NAME/<path relative to DIR>`, and no host directory is stored, so the design does not depend on where the files were.\n\n\
            The format of a source file comes from its extension: `.sv`, `.v`, `.svh`, `.vh` (SystemVerilog/Verilog) and `.vhd`, `.vhdl` (VHDL), in any case, are RTL, and any other extension, or none, is an error (`RTL0014`) that names the file and the known extensions. A single read may include SystemVerilog/Verilog files, VHDL files, or both for mixed-language elaboration. `extensions` adds extensions to the list (for example `[\"vg\", \"vo\"]`), and the check stays on for every other file. Headers are not checked.\n\n\
            The design takes RTL once; a second read is an error. A failed read leaves the design as it was. When any SystemVerilog/Verilog source is present, `compilation_unit` has no default (`RTL0016` when omitted). For VHDL sources, `library` defaults to `work` (IEEE Std 1076-2008 13.2).",
        )
        .with_examples(const { &[
            Example::script(
                "Read one SystemVerilog file",
                r"read -sources bench/reference/smoke/mac4.sv -compilation_unit single -label rtl
",
            ),
        ]})
        .with_see_also(&["elaborate"])
        .with_diagnostics(&["RTL0001", "RTL0002", "RTL0003", "RTL0004", "RTL0005", "RTL0007", "RTL0013", "RTL0014", "RTL0015", "RTL0016"])
        .with_undoable(true)
        .with_facts(
            contract("read").requires,
            contract("read").provides,
            contract("read").invalidates,
        )
        .with_plain_strings(&["defines", "include_dirs", "roots", "extensions", "library"])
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
        let (vhdl_lib, unit) = resolve_language(&sources, p.compilation_unit, p.library)?;
        // The paths, define names, library names and duplicates are checked before any file is
        // read, so a path that is not logical is never part of a message.
        let blank = |files: &[(String, String)]| -> Vec<(String, String)> {
            files
                .iter()
                .map(|(_, l)| (l.clone(), String::new()))
                .collect()
        };
        if let Err(diags) = build_rtl(
            &vhdl_lib,
            blank(&sources),
            blank(&headers),
            include_dirs.clone(),
            defines.clone(),
            unit,
        ) {
            return Err(fail(ctx, diags, "reading RTL"));
        }
        // After the path check, so every path printed below is a valid logical path.
        let bad = unknown_extensions(&sources, &p.extensions);
        if !bad.is_empty() {
            return Err(fail(ctx, bad, "reading RTL"));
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
        let rtl = build_rtl(&vhdl_lib, sources, headers, include_dirs, defines, unit)
            .map_err(|d| fail(ctx, d, "reading RTL"))?;
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(rtl)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("read");
        Ok(RtlRead {
            sources: counts.0,
            headers: counts.1,
            bytes,
        })
    }
}

/// Checks that `SystemVerilog`/Verilog sources supply `compilation_unit` (`RTL0016`) and
/// defaults the VHDL library name to `"work"` (IEEE Std 1076-2008 13.2).
fn resolve_language(
    sources: &[(String, String)],
    compilation_unit: Option<CompilationUnit>,
    library: Option<String>,
) -> Result<(String, CompilationUnit), Diagnostic> {
    let has_sv = sources.iter().any(|(_, l)| !is_vhdl_path(l));
    let vhdl_lib = library.unwrap_or_else(|| "work".to_owned());
    let unit = if has_sv {
        let Some(u) = compilation_unit else {
            return Err(Diagnostic::new(
                NO_COMPILATION_UNIT,
                "SystemVerilog/Verilog `read` requires `compilation_unit` (`single` or `per_file`)",
            ));
        };
        u
    } else {
        CompilationUnit::Single
    };
    Ok((vhdl_lib, unit))
}

/// Constructs an [`Rtl`] extension partitioning `sources` into `SystemVerilog`/Verilog and VHDL.
fn build_rtl(
    vhdl_lib: &str,
    sources: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    include_dirs: Vec<String>,
    defines: Vec<(String, Option<String>)>,
    unit: CompilationUnit,
) -> Result<Rtl, Vec<Diagnostic>> {
    let mut sv = Vec::new();
    let mut vhdl = Vec::new();
    for (logical, text) in sources {
        if is_vhdl_path(&logical) {
            vhdl.push((vhdl_lib.to_owned(), logical, text));
        } else {
            sv.push((logical, text));
        }
    }
    Rtl::new_mixed(
        RtlInput {
            sources: sv,
            headers,
            include_dirs,
            defines,
            unit,
        },
        vhdl,
    )
}

/// `RTL0014` for each source whose extension is not one of RTL or of `extra`. The case does not
/// count. The message names the logical path only.
fn unknown_extensions(sources: &[(String, String)], extra: &[String]) -> Vec<Diagnostic> {
    let known: Vec<String> = RTL_EXTENSIONS
        .iter()
        .map(|e| (*e).to_owned())
        .chain(extra.iter().map(|e| e.trim_start_matches('.').to_owned()))
        .map(|e| e.to_ascii_lowercase())
        .collect();
    let shown: Vec<String> = known.iter().map(|e| format!(".{e}")).collect();
    sources
        .iter()
        .filter(|(_, logical)| {
            let ext = Path::new(logical).extension().and_then(|e| e.to_str());
            !ext.is_some_and(|e| known.contains(&e.to_ascii_lowercase()))
        })
        .map(|(_, logical)| {
            Diagnostic::new(
                SOURCE_EXTENSION,
                format!(
                    "`{logical}` has no known RTL extension (known: {}); rename it or add \
                     its extension to `extensions`",
                    shown.join(", ")
                ),
            )
            .with_payload(serde_json::json!({"path": logical, "known": shown}))
        })
        .collect()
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
///
/// A root holds a path when the directory of the root is a prefix of the path as both are
/// written, or as both resolve on the host: a caller may have resolved the links of one and not
/// of the other (a session resolves its input paths, and the directory of a root is no input
/// path), and both then name the same file.
fn logical(path: &str, roots: &[Root]) -> String {
    let p = Path::new(path);
    let under = |name: &str, rest: &Path| {
        let mut out = name.to_owned();
        for c in rest.components() {
            out.push('/');
            out.push_str(&c.as_os_str().to_string_lossy());
        }
        out
    };
    // The resolved path, made at the first root that needs it.
    let mut real: Option<Option<std::path::PathBuf>> = None;
    for r in roots {
        if let Ok(rest) = p.strip_prefix(&r.dir) {
            return under(&r.name, rest);
        }
        let Some(real) = real.get_or_insert_with(|| resolved(p)) else {
            continue;
        };
        if let Ok(dir) = std::fs::canonicalize(&r.dir)
            && let Ok(rest) = real.strip_prefix(&dir)
        {
            return under(&r.name, rest);
        }
    }
    path.to_owned()
}

/// The path with the links of the host resolved. A path that does not exist resolves through
/// its directory, so a file that is missing still gets the logical path of its place.
fn resolved(path: &Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(path).ok().or_else(|| {
        let dir = std::fs::canonicalize(path.parent()?).ok()?;
        Some(dir.join(path.file_name()?))
    })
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
