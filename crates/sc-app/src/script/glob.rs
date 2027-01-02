//! `glob` of flow scripts: the files and folders whose names match patterns, read only under the
//! folders a script may read, in byte order and bounded.
//!
//! A pattern is split at `/`; each part is matched against the names of one folder with the
//! wildcards of `craft_text::glob` (`*`, `?`, `\` makes the next character plain). A part without
//! a wildcard is a name to look up, not a folder to read. A name that starts with `.` matches
//! only a part that starts with `.`, as in Tcl. Every folder that is read and every path that is
//! returned is checked against the allowed folders after its links are resolved.

use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_text::glob::Pattern;

use crate::codes;

/// The most paths one `glob` call returns.
pub const MAX_PATHS: usize = 10_000;
/// The most folder entries one `glob` call reads.
pub const MAX_READ: usize = 100_000;
/// The match steps of one `glob` call (`craft_text::glob::Pattern::matches`).
const MAX_STEPS: u64 = 50_000_000;

/// Which kinds of paths a `glob` call returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GlobTypes {
    /// Regular files (`-types f`).
    pub files: bool,
    /// Folders (`-types d`).
    pub folders: bool,
}

impl GlobTypes {
    fn keeps(self, path: &Path) -> bool {
        if !self.files && !self.folders {
            return true;
        }
        match std::fs::metadata(path) {
            Ok(m) => (self.files && m.is_file()) || (self.folders && m.is_dir()),
            Err(_) => false,
        }
    }
}

/// One `glob` call.
#[derive(Debug, Clone, Default)]
pub struct GlobRequest {
    /// The patterns, in the order of the call.
    pub patterns: Vec<String>,
    /// The folder the patterns are relative to (`-directory`), else the current folder.
    pub directory: Option<String>,
    /// Which kinds of paths to return.
    pub types: GlobTypes,
    /// No match gives an empty list, not `APP1332`.
    pub nocomplain: bool,
}

/// The work left for one call.
struct Budget {
    read: usize,
    steps: u64,
}

fn limit(what: &str) -> Diagnostic {
    Diagnostic::new(
        codes::SCRIPT_GLOB_LIMIT,
        format!("`glob` {what}; use a narrower pattern"),
    )
}

/// Refuses the forms of Tcl patterns that `glob` of flow scripts does not read: `[...]` and
/// `{...}`.
fn check_form(pattern: &str) -> Result<(), Diagnostic> {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' | ']' | '{' | '}' => {
                return Err(Diagnostic::new(
                    codes::SCRIPT_GLOB_OPTION,
                    format!(
                        "the `glob` pattern `{pattern}` uses `{c}`; flow scripts take `*`, `?` \
                         and `\\` in a pattern, and one pattern per alternative"
                    ),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The canonical form of `path` if it is under one of `folders`, else `APP1329`.
fn inside(path: &Path, shown: &str, folders: &[PathBuf]) -> Result<PathBuf, Diagnostic> {
    let real = path.canonicalize().map_err(|e| {
        Diagnostic::new(
            craft_format::IO0002,
            format!("cannot resolve `{shown}`: {e}"),
        )
    })?;
    if folders.iter().any(|f| real.starts_with(f)) {
        Ok(real)
    } else {
        Err(Diagnostic::new(
            codes::SCRIPT_GLOB_OUTSIDE,
            format!(
                "`glob` reads `{shown}`, which is outside the folder of the script and the library folders"
            ),
        ))
    }
}

/// The text of `prefix` joined with `name`.
fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else if prefix.ends_with('/') {
        format!("{prefix}{name}")
    } else {
        format!("{prefix}/{name}")
    }
}

/// The matches of one pattern, as the text the script gets (the prefix of the pattern or of the
/// folder kept as given).
fn one(
    pattern: &str,
    directory: Option<&str>,
    types: GlobTypes,
    folders: &[PathBuf],
    budget: &mut Budget,
    out: &mut Vec<String>,
) -> Result<(), Diagnostic> {
    check_form(pattern)?;
    let absolute = Path::new(pattern).is_absolute();
    let start = match (directory, absolute) {
        (Some(d), false) => d.to_owned(),
        (_, true) => "/".to_owned(),
        (None, false) => String::new(),
    };
    // (text shown, path on disk)
    let mut frontier: Vec<(String, PathBuf)> = vec![(
        start.clone(),
        if start.is_empty() {
            PathBuf::from(".")
        } else {
            PathBuf::from(&start)
        },
    )];
    let parts: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
    for (k, part) in parts.iter().enumerate() {
        let last = k + 1 == parts.len();
        let pat = Pattern::parse(part);
        let mut next = Vec::new();
        for (shown, path) in &frontier {
            if let Some(name) = pat.literal() {
                let p = path.join(&name);
                if std::fs::symlink_metadata(&p).is_ok() && (last || p.is_dir()) {
                    next.push((join(shown, &name), p));
                }
                continue;
            }
            let shown_dir = if shown.is_empty() {
                "."
            } else {
                shown.as_str()
            };
            let real = inside(path, shown_dir, folders)?;
            let entries = std::fs::read_dir(&real).map_err(|e| {
                Diagnostic::new(
                    craft_format::IO0002,
                    format!("cannot read the folder `{shown_dir}`: {e}"),
                )
            })?;
            let mut names = Vec::new();
            for e in entries {
                budget.read = budget
                    .read
                    .checked_sub(1)
                    .ok_or_else(|| limit(&format!("reads more than {MAX_READ} folder entries")))?;
                let e = e.map_err(|e| {
                    Diagnostic::new(
                        craft_format::IO0002,
                        format!("cannot read the folder `{shown_dir}`: {e}"),
                    )
                })?;
                // A name that is not UTF-8 cannot be a script value; it matches nothing.
                if let Ok(n) = e.file_name().into_string() {
                    names.push(n);
                }
            }
            names.sort_unstable();
            for n in names {
                if n.starts_with('.') && !part.starts_with('.') {
                    continue;
                }
                let hit = pat
                    .matches(&n, &mut budget.steps)
                    .ok_or_else(|| limit("takes more match steps than its bound"))?;
                let p = path.join(&n);
                if hit && (last || p.is_dir()) {
                    next.push((join(shown, &n), p));
                }
            }
        }
        frontier = next;
        if frontier.len() > MAX_PATHS {
            return Err(limit(&format!("matches more than {MAX_PATHS} paths")));
        }
    }
    for (shown, path) in frontier {
        // A link to nothing names no file or folder and is left out.
        if shown.is_empty() || std::fs::metadata(&path).is_err() || !types.keeps(&path) {
            continue;
        }
        inside(&path, &shown, folders)?;
        out.push(shown);
    }
    Ok(())
}

/// The paths that match `req`, sorted in byte order, each once.
///
/// # Errors
/// `APP1330` for a pattern with `[` or `{`; `APP1329` for a folder read or a path returned
/// outside `folders`; `APP1331` over the bounds; `APP1332` when nothing matches without
/// `nocomplain`; `IO0002` for a folder that cannot be read.
pub fn glob(req: &GlobRequest, folders: &[PathBuf]) -> Result<Vec<String>, Diagnostic> {
    let mut budget = Budget {
        read: MAX_READ,
        steps: MAX_STEPS,
    };
    let mut out = Vec::new();
    for p in &req.patterns {
        one(
            p,
            req.directory.as_deref(),
            req.types,
            folders,
            &mut budget,
            &mut out,
        )?;
        if out.len() > MAX_PATHS {
            return Err(limit(&format!("matches more than {MAX_PATHS} paths")));
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() && !req.nocomplain {
        return Err(Diagnostic::new(
            codes::SCRIPT_GLOB_NONE,
            format!(
                "no files matched the `glob` patterns {}",
                req.patterns
                    .iter()
                    .map(|p| format!("`{p}`"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ));
    }
    Ok(out)
}
