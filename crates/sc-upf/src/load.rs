//! Files and `load_upf`: the caller's resolver, the entry point of a read, and the command that
//! runs a file inside a file.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::diag::Code;
use craft_format::ReadResult;
use craft_tclcore::{Exception, Limits, MoltResult, Value};

use crate::cmd::{Opt, Spec, parse};
use crate::codes::{UPF0016, UPF0018, UPF0019, UPF0020, UPF0021, UPF0022, UPF0073};
use crate::interp::{Host, I, host, open, run_on_thread, run_text, typed_error};
use crate::model::CommandKind;
use crate::scope::{NameError, Scope};
use crate::view::{DesignView, ObjectKind, ScopeId, walk_scopes};

/// The deepest nesting of `load_upf`.
pub const MAX_LOAD_DEPTH: usize = 32;

/// Why a file could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// The path leads outside the folders the caller allows.
    Refused(String),
    /// There is no such file.
    NotFound(String),
    /// The file cannot be read or is not text.
    Unreadable(String),
}

/// The caller's resolver of UPF files. The sandbox has no file access of its own: a file named
/// on the command line and a file of `load_upf` come through here, and the caller decides which
/// folders may be read. It is `Send` and owned, because the interpreter runs on a thread of its
/// own and its context lives as long as the read.
pub trait Files: Send {
    /// The file `name`: relative to the folder of the file `from` that loads it (`None` for a
    /// file named on the command line), under the folders the caller allows. Gives the path
    /// that identifies the file and its text.
    ///
    /// # Errors
    /// [`FileError`] with the reason.
    fn open(&mut self, from: Option<&Path>, name: &str) -> Result<(PathBuf, Arc<str>), FileError>;
}

/// What a read takes besides the files.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadOpts {
    /// The limits of the interpreter and the stack of its thread.
    pub limits: Limits,
    /// The threads of the build of the search index; 0 uses the global pool of `rayon`. The
    /// result is the same at any count.
    pub threads: usize,
}

/// Reads the UPF `files` in order, in one interpreter, each starting at the design top
/// instance, and gives the model of the commands they ran. The read fails, with no model, on
/// any error, also one that a file caught.
///
/// # Errors
/// The diagnostics, with at least one error.
pub fn read(
    files: &[PathBuf],
    fs: Box<dyn Files>,
    view: Arc<dyn DesignView>,
    opts: &ReadOpts,
) -> ReadResult<crate::model::Model> {
    run_on_thread(files, fs, view, opts.limits, opts.threads)
}

/// The usage of `load_upf`.
const LOAD_UPF: Spec = Spec {
    name: "load_upf",
    usage: "load_upf upf_file_name [-scope instance_name_list] [-hide_globals] [-parameters {{parameter_name [parameter_value]}*}]",
    positional: (1, 1),
    opts: &[
        Opt::value("-scope"),
        Opt::flag("-hide_globals"),
        Opt::value("-parameters"),
    ],
};

/// `load_upf` (6.33).
pub(crate) fn cmd_load_upf(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &LOAD_UPF)?;
    let name = args.positional[0].as_str().to_owned();
    if args.has("-hide_globals") {
        return Err(host(interp).raise(
            UPF0073,
            "load_upf -hide_globals makes the variables and the procedures of the caller invisible in the loaded file (6.33), which the reader cannot do",
        ));
    }
    let mut parameters: Vec<(String, String)> = Vec::new();
    if let Some(list) = args.value("-parameters") {
        parameters = parse_parameters(interp, list)?;
    }
    let mut targets: Vec<String> = Vec::new();
    let scoped = args.value("-scope");
    if let Some(list) = scoped {
        match list.as_list() {
            Ok(l) => targets = l.iter().map(|v| v.as_str().to_owned()).collect(),
            Err(e) => {
                let msg = format!("load_upf: -scope is not a list: {}", e.value().as_str());
                return Err(host(interp).raise(crate::codes::UPF0010, &msg));
            }
        }
        if targets.is_empty() {
            let h = host(interp);
            return Err(h.raise(
                crate::codes::UPF0010,
                "load_upf: -scope needs at least one instance",
            ));
        }
    }
    let from = {
        let h = host(interp);
        h.model.files.get(h.cmd.file as usize).cloned()
    };
    if host(interp).load_depth >= MAX_LOAD_DEPTH {
        let h = host(interp);
        return Err(h.raise(
            UPF0016,
            &format!("`{name}`: files load files more than {MAX_LOAD_DEPTH} levels deep"),
        ));
    }
    let (path, text) = open(interp, from, &name)?;
    let file = host(interp).file_index(path);
    {
        let h = host(interp);
        h.record(CommandKind::LoadUpf {
            file,
            scopes: Vec::new(),
            parameters: parameters.clone(),
        });
    }
    let index = host(interp).model.commands.len() - 1;
    if targets.is_empty() {
        let r = run_loaded(interp, file, &text, &parameters, None);
        end_load(interp, r)?;
        return Ok(Value::empty());
    }
    for t in &targets {
        // Each instance is checked when its turn comes: the ones before it have run.
        let (abs, module) = scope_of(interp, t)?;
        {
            let h = host(interp);
            if h.pmodels.applied.contains(&abs) {
                let msg = format!(
                    "`/{}` has a power model applied already (6.33)",
                    abs.as_flat()
                );
                return Err(h.raise(crate::codes::UPF0131, &msg));
            }
            if !h.scoped.insert(abs.clone()) {
                let msg = format!("`{t}` already has a UPF file loaded with -scope");
                return Err(h.raise(UPF0021, &msg));
            }
            if let CommandKind::LoadUpf { scopes, .. } = &mut h.model.commands[index].kind {
                scopes.push(abs.clone());
            }
        }
        let target = Scope {
            current: abs.clone(),
            top_instance: abs,
            top_module: module,
        };
        let r = run_loaded(interp, file, &text, &parameters, Some(target));
        end_load(interp, r)?;
    }
    Ok(Value::empty())
}

/// The end of a loaded file: a failure that no command or dispatch kept is kept now, and the
/// place of the failure does not leak into the commands that follow (a catch of the load).
fn end_load(interp: &mut I, r: Result<(), Exception>) -> Result<(), Exception> {
    let r = r.map_err(|e| typed_error(interp, e));
    host(interp).fail = None;
    r
}

/// Runs the loaded file once: in the scope of `target` if there is one (restored at the end,
/// also on an error), with the parameters set.
fn run_loaded(
    interp: &mut I,
    file: u32,
    text: &str,
    parameters: &[(String, String)],
    target: Option<Scope>,
) -> Result<(), Exception> {
    let saved = target.map(|t| {
        let h = host(interp);
        std::mem::replace(&mut h.scope, t)
    });
    host(interp).load_depth += 1;
    let mut result = Ok(());
    for (n, v) in parameters {
        if let Err(e) = interp.set_scalar(n, Value::from(v.as_str())) {
            let msg = format!("load_upf -parameters `{n}`: {}", e.value().as_str());
            result = Err(host(interp).raise(UPF0022, &msg));
            break;
        }
    }
    if result.is_ok() {
        result = run_text(interp, file, text);
    }
    let h: &mut Host = host(interp);
    h.load_depth -= 1;
    if let Some(s) = saved {
        h.scope = s;
    }
    result
}

/// The path and the module of the instance `name`, below the current scope or the design top
/// instance, or the error.
fn scope_of(
    interp: &mut I,
    name: &str,
) -> Result<(craft_core::hier_name::HierPath, String), Exception> {
    let h = host(interp);
    let abs = match h.scope.resolve(name) {
        Ok(p) => p,
        Err(e) => return Err(name_error(h, name, &e)),
    };
    match check_scope(h.view.as_ref(), &abs) {
        Ok(module) => Ok((abs, module)),
        Err((code, msg)) => Err(h.raise(code, &msg)),
    }
}

/// The error of a name that is not a hierarchical name.
pub(crate) fn name_error(h: &mut Host, name: &str, e: &NameError) -> Exception {
    let why = match e {
        NameError::EmptyPart => "it has an empty part",
        NameError::EscapedDivider => "it has an escaped divider inside a part",
    };
    h.raise(
        UPF0020,
        &format!("`{name}` is not a hierarchical name: {why}"),
    )
}

/// The module of the scope at `path` ([`crate::view::walk_scopes`]), or the code and message
/// for the part of the path that no scope takes, below the scope that takes the most of it: a
/// leaf cell instance is [`UPF0019`], a name that is not there [`UPF0018`].
pub(crate) fn check_scope(
    view: &dyn DesignView,
    path: &craft_core::hier_name::HierPath,
) -> Result<String, (Code, String)> {
    let flat = path.as_flat();
    // The shortest part of the path left below a scope.
    let mut best: Option<(ScopeId, &str)> = None;
    let found = walk_scopes(view, flat, |s, rest| {
        if rest.is_empty() {
            return Some(s);
        }
        if best.is_none_or(|(_, r)| rest.len() < r.len()) {
            best = Some((s, rest));
        }
        None
    });
    if let Some(s) = found {
        return Ok(view.module_of(s).to_owned());
    }
    let Some((s, rest)) = best else {
        return Err((UPF0018, "the design has no top scope".to_owned()));
    };
    let next = craft_core::hier_name::split(rest).next().unwrap_or(rest);
    let at = &flat[..flat.len() - rest.len() + next.len()];
    let leafcell = view
        .objects(s, ObjectKind::Instance)
        .binary_search_by(|n| n.as_ref().cmp(next))
        .is_ok();
    Err(if leafcell {
        (
            UPF0019,
            format!("`/{at}` is a leaf cell instance, not a scope"),
        )
    } else {
        (UPF0018, format!("`/{at}` is not a scope of the design"))
    })
}

/// The `-parameters` list as `(name, value)`: items of one name and one value (6.33).
fn parse_parameters(interp: &mut I, list: &Value) -> Result<Vec<(String, String)>, Exception> {
    let items = match list.as_list() {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("load_upf -parameters is not a list: {}", e.value().as_str());
            return Err(host(interp).raise(UPF0022, &msg));
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items.iter() {
        let words = match item.as_list() {
            Ok(w) => w,
            Err(e) => {
                let msg = format!(
                    "load_upf -parameters `{}`: {}",
                    item.as_str(),
                    e.value().as_str()
                );
                return Err(host(interp).raise(UPF0022, &msg));
            }
        };
        let bad = |h: &mut Host, why: &str| {
            h.raise(
                UPF0022,
                &format!("load_upf -parameters `{}`: {why}", item.as_str()),
            )
        };
        let h = host(interp);
        match words.len() {
            0 => return Err(bad(h, "an item has no name")),
            1 => return Err(bad(h, "the parameter has no value")),
            2 => {}
            _ => return Err(bad(h, "an item has more than a name and a value")),
        }
        let name = words[0].as_str();
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(bad(h, "the name is not a variable name"));
        }
        out.push((name.to_owned(), words[1].as_str().to_owned()));
    }
    Ok(out)
}
