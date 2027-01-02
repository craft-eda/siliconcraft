//! The command dispatch of the interpreter: every command of a script goes through
//! [`execute`], which holds the fatal error, the recursion limit, the cancel check and the
//! procedure stack of the step paths.
//!
//! A fatal error (the core's `ScriptError::fatal`, and the recursion limit `APP1319`) is kept
//! in the context. While it is pending every command is refused with it, and every command
//! that returns (`catch` and `try` among them) returns it instead of its own result, so no
//! Tcl construct can catch it; `finally` bodies do not run either. This uses
//! `CommandSet::new`, `__private::execute_builtin`, `Interp::has_proc` and
//! `Interp::try_execute_proc`, which molt-forked exports but hides from its docs; the pinned
//! rev keeps them as they are.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use molt_forked::__private::{execute_builtin, is_builtin};
use molt_forked::interp::CommandKind;
use molt_forked::{
    CommandSet, Exception, Interp, MoltResult, ResultCode, Value as Tcl, check_args,
};
use sc_app::codes;
use sc_app::script::{Call, Entry, GlobRequest, KNOBS, ParamType, ScriptError, ScriptRun, Value};

use craft_tclcore::{
    Limits, OutOfRange, STACK_BYTES, Sandbox, TclLimitError, glob_filter, runnable_names,
};

use crate::convert::{from_tcl, knob_from_tcl, to_tcl};
use crate::coverage::refused;
use crate::{StackUse, TclLimits};

/// How many errors raised to the script are kept, to find one the script raises again. A
/// script re-raises an error right after it caught it, so the newest few are enough, and the
/// memory stays bounded however many errors a long loop catches.
const KEPT_ERRORS: usize = 32;

/// The commands of flow scripts that are not commands of the interpreter, for `info commands`.
pub const NAMES: &[&str] = &[
    "checkpoint.load",
    "checkpoint.save",
    "glob",
    "knob",
    "parray",
    "print",
    "source",
];

/// The commands this dispatch handles itself: a procedure may not take their names, since it
/// would never run.
const HANDLED: &[&str] = &[
    "checkpoint.load",
    "checkpoint.save",
    "for",
    "glob",
    "info",
    "knob",
    "parray",
    "print",
    "proc",
    "puts",
    "rename",
    "source",
    "while",
];

/// What the commands of a script share: the run and the state of the dispatch.
pub(crate) struct Ctx {
    run: ScriptRun,
    /// The user procedures being called, outermost first.
    procs: Vec<String>,
    /// The canonical paths of the files being sourced, innermost last.
    files: Vec<PathBuf>,
    depth: usize,
    max_depth: usize,
    fatal: Option<ScriptError>,
    /// The newest errors raised to the script, newest last.
    raised: VecDeque<ScriptError>,
    /// The address of a local of the first dispatch, and the lowest one seen.
    stack_top: usize,
    stack_low: usize,
    deepest: usize,
}

type I = Interp<Ctx>;

/// The Tcl error of `e`: `-errorcode {SC <code> <step path>}` and the message of its
/// diagnostic (no Tcl stack).
fn tcl_error(e: &ScriptError) -> Exception {
    let code = Tcl::from(vec![
        Tcl::from("SC"),
        Tcl::from(e.code()),
        Tcl::from(e.step().unwrap_or_default()),
    ]);
    Exception::molt_err2(code, Tcl::from(e.diagnostic().message.as_str()))
}

impl Ctx {
    /// The Tcl error of `e`, with `e` kept: as the pending fatal error, or among the errors
    /// the script may raise again.
    fn fail(&mut self, e: ScriptError) -> Exception {
        let ex = tcl_error(&e);
        if e.fatal() || e.code() == codes::SCRIPT_TCL_DEPTH.as_str() {
            if self.fatal.is_none() {
                self.fatal = Some(e);
            }
        } else {
            if self.raised.len() == KEPT_ERRORS {
                self.raised.pop_front();
            }
            self.raised.push_back(e);
        }
        ex
    }

    fn fail_with(&mut self, d: Diagnostic) -> Exception {
        self.fail(ScriptError::front_end(d))
    }

    /// The pending fatal error as a Tcl error.
    fn pending(&self) -> Option<Exception> {
        self.fatal.as_ref().map(tcl_error)
    }

    fn check_cancel(&mut self) -> Result<(), Exception> {
        match self.run.check_cancel(None) {
            Ok(()) => Ok(()),
            Err(e) => Err(self.fail(e)),
        }
    }

    fn note_stack(&mut self) {
        let marker = 0u8;
        let here = std::ptr::addr_of!(marker) as usize;
        if self.stack_top == 0 {
            self.stack_top = here;
            self.stack_low = here;
        }
        self.stack_low = self.stack_low.min(here);
        self.deepest = self.deepest.max(self.depth);
    }
}

/// Evaluates the script of `run` and gives the run back with the error that ended it.
pub(crate) fn evaluate(
    run: ScriptRun,
    limits: TclLimits,
) -> (ScriptRun, Result<(), ScriptError>, StackUse) {
    let text = run.text().to_owned();
    let cx = Ctx {
        run,
        procs: Vec::new(),
        files: Vec::new(),
        depth: 0,
        max_depth: limits.max_depth,
        fatal: None,
        raised: VecDeque::new(),
        stack_top: 0,
        stack_low: 0,
        deepest: 0,
    };
    let commands = CommandSet::new(execute, kind, NAMES, &[]);
    // Ours bounds the nesting of commands (fatal); the interpreter's own limit bounds what
    // nests without a command (substitutions, expression operators), above ours so that ours
    // ends a plain recursion first. The sandbox sets both, and an empty `env`.
    let mut sandbox = Sandbox::with_commands(
        cx,
        commands,
        Limits {
            max_depth: limits.max_depth,
            stack_bytes: STACK_BYTES,
        },
    );
    let result = sandbox.interp_mut().eval(&text);
    let mut cx = sandbox.into_context();
    let used = StackUse {
        depth: cx.deepest,
        bytes: cx.stack_top.saturating_sub(cx.stack_low),
    };
    let end = ending(&mut cx, result);
    (cx.run, end, used)
}

/// The error that ended the script, from the result of the evaluation.
fn ending(cx: &mut Ctx, result: MoltResult) -> Result<(), ScriptError> {
    if let Some(e) = cx.fatal.take() {
        return Err(e);
    }
    let ex = match result {
        Ok(_) => return Ok(()),
        // `return` at the top of the script ends it.
        Err(ex) if !ex.is_error() => return Ok(()),
        Err(ex) => ex,
    };
    let ex = match limit_code(&ex) {
        Some(code) => {
            return Err(ScriptError::front_end(Diagnostic::new(
                code,
                ex.value().as_str().to_owned(),
            )));
        }
        None => ex,
    };
    let message = ex.value().as_str().to_owned();
    let error_code = ex.error_code();
    let parts: Vec<String> = error_code
        .as_list()
        .map(|l| l.iter().map(|v| v.as_str().to_owned()).collect())
        .unwrap_or_default();
    if let [sc, code, step] = parts.as_slice()
        && sc == "SC"
        && let Some(e) = cx.raised.iter().rev().find(|e| {
            e.code() == code
                && e.step().unwrap_or_default() == step
                && e.diagnostic().message == message
        })
    {
        return Err(e.clone());
    }
    let mut d = Diagnostic::new(codes::SCRIPT_TCL_ERROR, message);
    d.payload = serde_json::json!({
        "tcl_error_code": error_code.as_str(),
        "tcl_stack": ex.error_info().as_str(),
    });
    Err(ScriptError::front_end(d))
}

/// The code of a limit of the sandbox, if `ex` is one.
fn limit_code(ex: &Exception) -> Option<craft_api::diag::Code> {
    match TclLimitError::of(ex)? {
        TclLimitError::Nesting => Some(codes::SCRIPT_TCL_NESTING),
        TclLimitError::Size => Some(codes::SCRIPT_TCL_SIZE),
        // Only the plain sandbox raises it; this dispatch counts its own depth (APP1319).
        TclLimitError::Depth => None,
    }
}

/// True if a procedure may not take the name `name`: a command flow scripts provide.
fn reserved(interp: &I, name: &str) -> bool {
    HANDLED.contains(&name) || interp.context().run.table().get(name).is_some()
}

/// The kind of the command `name`, for `info cmdtype`.
fn kind(name: &str, interp: &I) -> Option<CommandKind> {
    if NAMES.contains(&name) {
        return Some(CommandKind::Native);
    }
    if interp.context().run.table().get(name).is_some() {
        return Some(CommandKind::Embedded);
    }
    if interp.has_proc(name) {
        return Some(CommandKind::Proc);
    }
    if !refused(name) && is_builtin(name, interp.standard_library()) {
        return Some(CommandKind::Native);
    }
    None
}

/// Every command of the script.
fn execute(name: &str, interp: &mut I, argv: &[Tcl]) -> MoltResult {
    let cx = interp.context_mut();
    if let Some(ex) = cx.pending() {
        return Err(ex);
    }
    cx.check_cancel()?;
    if cx.depth >= cx.max_depth {
        let d = Diagnostic::new(
            codes::SCRIPT_TCL_DEPTH,
            format!(
                "the script nests commands deeper than {}, the recursion limit of Tcl flow \
                 scripts",
                cx.max_depth
            ),
        );
        return Err(cx.fail_with(d));
    }
    cx.depth += 1;
    cx.note_stack();
    let result = command(name, interp, argv);
    let cx = interp.context_mut();
    cx.depth -= 1;
    // A limit of the interpreter becomes an error of ours, so `catch` sees its code.
    let result = match result {
        Err(ex) => match limit_code(&ex) {
            Some(code) => Err(cx.fail_with(Diagnostic::new(code, ex.value().as_str().to_owned()))),
            None => Err(ex),
        },
        ok => ok,
    };
    match cx.pending() {
        Some(ex) => Err(ex),
        None => result,
    }
}

fn command(name: &str, interp: &mut I, argv: &[Tcl]) -> MoltResult {
    let target = match name {
        "proc" => argv.get(1),
        "rename" => argv.get(2),
        _ => None,
    };
    if let Some(t) = target
        && reserved(interp, t.as_str())
    {
        let d = Diagnostic::new(
            codes::SCRIPT_TCL_RESERVED,
            format!(
                "`{}` is a command of flow scripts, so a procedure cannot take its name",
                t.as_str()
            ),
        );
        return Err(interp.context_mut().fail_with(d));
    }
    if name == "info" && argv.get(1).is_some_and(|a| a.as_str() == "commands") {
        return cmd_info_commands(interp, argv);
    }
    match name {
        "puts" => return cmd_puts(interp, argv),
        "print" => return cmd_print(interp, argv),
        "source" => return cmd_source(interp, argv),
        "parray" => return cmd_parray(interp, argv),
        "knob" => return cmd_knob(interp, argv),
        "glob" => return cmd_glob(interp, argv),
        "checkpoint.save" => return cmd_checkpoint_save(interp, argv),
        "checkpoint.load" => return cmd_checkpoint_load(interp, argv),
        "while" => return cmd_while(interp, argv),
        "for" => return cmd_for(interp, argv),
        _ => {}
    }
    if interp.context().run.table().get(name).is_some() {
        return call(name, interp, argv);
    }
    let proc = interp.has_proc(name);
    if refused(name) && !proc {
        let d = Diagnostic::new(
            codes::SCRIPT_TCL_UNSUPPORTED,
            format!("the Tcl command `{name}` is not supported in flow scripts"),
        );
        return Err(interp.context_mut().fail_with(d));
    }
    if !proc && let Some(result) = execute_builtin(name, interp, argv) {
        return result;
    }
    if proc {
        interp.context_mut().procs.push(name.to_owned());
        let result = interp.try_execute_proc(name, argv);
        interp.context_mut().procs.pop();
        if let Some(r) = result {
            return r;
        }
    }
    let d = Diagnostic::new(
        codes::SCRIPT_UNKNOWN_COMMAND,
        format!("`{name}` is not a command, a procedure or a Tcl command of flow scripts"),
    );
    Err(interp.context_mut().fail_with(d))
}

/// A call of a registry command.
fn call(name: &str, interp: &mut I, argv: &[Tcl]) -> MoltResult {
    let cx = interp.context_mut();
    let given = match cx.run.table().get(name) {
        Some(entry) => arguments(&cx.run, entry, &argv[1..]),
        None => Ok((Vec::new(), Vec::new())),
    };
    let (given, knobs) = given.map_err(|d| cx.fail_with(d))?;
    let result = cx.run.call(&Call {
        command: name,
        args: given,
        knobs,
        procs: &cx.procs,
        at: None,
    });
    match result {
        Ok(v) => Ok(to_tcl(&v)),
        Err(e) => Err(cx.fail(e)),
    }
}

/// The knobs of a call: `-knobs {name value ...}`, a dict whose values are read by the type of
/// each knob (the text of an unknown knob is passed on, so the core names it, `APP0201`).
fn call_knobs(
    run: &ScriptRun,
    command: &str,
    v: Option<&Tcl>,
    out: &mut Vec<(String, Value)>,
) -> Result<(), Diagnostic> {
    let bad = || {
        Diagnostic::new(
            codes::SCRIPT_TCL_KNOBS,
            format!(
                "the option `-knobs` of `{command}` takes knob names and values in pairs, such \
                 as `-knobs {{place.global.target_density 0.6}}`"
            ),
        )
    };
    let words = v.ok_or_else(bad)?.as_list().map_err(|_| bad())?;
    if words.len() % 2 != 0 {
        return Err(bad());
    }
    for pair in words.chunks(2) {
        let name = pair[0].as_str();
        let value = knob_from_tcl(run.knob_type(name), &pair[1]);
        out.push((name.to_owned(), value));
    }
    Ok(())
}

/// The arguments and the knobs of a call of `entry`: `-name value` pairs, a bare `-name` for a
/// bool that is true, and `-knobs {name value ...}`. A parameter the command does not have is
/// passed on as given, so the core names it (`APP1304`).
#[allow(
    clippy::type_complexity,
    reason = "two lists of name and value pairs, named at the call"
)]
fn arguments(
    run: &ScriptRun,
    entry: &Entry,
    words: &[Tcl],
) -> Result<(Vec<(String, Value)>, Vec<(String, Value)>), Diagnostic> {
    let command = entry.name.as_str();
    let mut out = Vec::new();
    let mut knobs = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let word = words[i].as_str();
        let Some(name) = word.strip_prefix('-').filter(|n| !n.is_empty()) else {
            return Err(Diagnostic::new(
                codes::SCRIPT_TCL_WORD,
                format!(
                    "`{word}` in the call of `{command}` is not an option; give each \
                     parameter as `-name value`"
                ),
            ));
        };
        if name == KNOBS {
            call_knobs(run, command, words.get(i + 1), &mut knobs)?;
            i += 2;
            continue;
        }
        let param = entry.param(name);
        let next = words.get(i + 1);
        let is_bool = param.is_some_and(|p| p.ty == ParamType::Bool);
        let value = match next {
            Some(v) if !(is_bool || param.is_none()) || !v.as_str().starts_with('-') => {
                i += 2;
                match param {
                    Some(p) => from_tcl(&p.ty, v).map_err(|OutOfRange(n)| {
                        Diagnostic::new(
                            codes::SCRIPT_ARG_RANGE,
                            format!(
                                "parameter `{name}` of `{command}` takes integers from -2^63 to \
                                 2^63 - 1, not {n}"
                            ),
                        )
                    })?,
                    None => Value::Str(v.as_str().to_owned()),
                }
            }
            _ if is_bool || param.is_none() => {
                i += 1;
                Value::Bool(true)
            }
            _ => {
                return Err(Diagnostic::new(
                    codes::SCRIPT_TCL_WORD,
                    format!("the option `-{name}` of `{command}` has no value"),
                ));
            }
        };
        out.push((name.to_owned(), value));
    }
    Ok((out, knobs))
}

/// `puts ?-nonewline? ?channelId? string`: a line of the run log.
fn cmd_puts(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 4, "?-nonewline? ?channelId? string")?;
    let mut rest = &argv[1..];
    if rest.len() > 1 && rest[0].as_str() == "-nonewline" {
        rest = &rest[1..];
    }
    let (channel, text) = match rest {
        [text] => ("stdout", text),
        [channel, text] => (channel.as_str(), text),
        _ => {
            return Err(Exception::molt_err(Tcl::from(
                "wrong # args: should be \"puts ?-nonewline? ?channelId? string\"",
            )));
        }
    };
    let cx = interp.context_mut();
    if channel != "stdout" && channel != "stderr" {
        let d = Diagnostic::new(
            codes::SCRIPT_TCL_UNSUPPORTED,
            format!(
                "the Tcl channel `{channel}` is not supported in flow scripts; `puts` writes \
                 only to `stdout` and `stderr`, both the run log"
            ),
        );
        return Err(cx.fail_with(d));
    }
    cx.run.print(text.as_str()).map_err(|e| cx.fail(e))?;
    Ok(Tcl::empty())
}

/// `info commands ?pattern?`: the commands a script can run: the Tcl commands of flow scripts,
/// the functions of the core, the procedures and the registry commands.
fn cmd_info_commands(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(2, argv, 2, 3, "?pattern?")?;
    let mut names = runnable_names(interp, refused);
    names.extend(
        interp
            .context()
            .run
            .table()
            .entries()
            .map(|e| e.name.clone()),
    );
    if let Some(pattern) = argv.get(2) {
        names = glob_filter(interp, pattern, names)?;
    }
    Ok(Tcl::from(
        names.into_iter().map(Tcl::from).collect::<Vec<_>>(),
    ))
}

/// `print text`: a line of the run log.
fn cmd_print(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 2, "text")?;
    let cx = interp.context_mut();
    cx.run.print(argv[1].as_str()).map_err(|e| cx.fail(e))?;
    Ok(Tcl::empty())
}

/// `knob name`: the value of a knob for the next call. `knob set name value`: sets the knob
/// for every later call.
fn cmd_knob(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    if argv.len() == 4 && argv[1].as_str() == "set" {
        let cx = interp.context_mut();
        let name = argv[2].as_str();
        let value = knob_from_tcl(cx.run.knob_type(name), &argv[3]);
        cx.run
            .set_knob(name, &value, None)
            .map_err(|e| cx.fail(e))?;
        return Ok(Tcl::empty());
    }
    check_args(1, argv, 2, 2, "name | knob set name value")?;
    let cx = interp.context_mut();
    match cx.run.knob(argv[1].as_str(), None) {
        Ok(v) => Ok(to_tcl(&v)),
        Err(e) => Err(cx.fail(e)),
    }
}

/// `glob ?-nocomplain? ?-directory dir? ?-types {f d}? ?--? pattern ?pattern ...?`: the paths
/// that match, read by the core under the allowed folders and sorted in byte order. Any other
/// option is `APP1330`.
fn cmd_glob(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    let usage = "?-nocomplain? ?-directory dir? ?-types {f d}? ?--? pattern ?pattern ...?";
    let mut req = GlobRequest::default();
    let mut i = 1;
    let refuse = |interp: &mut I, what: String| {
        let d = Diagnostic::new(codes::SCRIPT_GLOB_OPTION, what);
        Err(interp.context_mut().fail_with(d))
    };
    while let Some(w) = argv.get(i).map(Tcl::as_str) {
        if !w.starts_with('-') {
            break;
        }
        i += 1;
        match w {
            "--" => break,
            "-nocomplain" => req.nocomplain = true,
            "-directory" => match argv.get(i) {
                Some(d) => {
                    req.directory = Some(d.as_str().to_owned());
                    i += 1;
                }
                None => check_args(1, &argv[..1], 2, 0, usage).map(drop)?,
            },
            "-types" => {
                let Some(t) = argv.get(i) else {
                    return check_args(1, &argv[..1], 2, 0, usage);
                };
                i += 1;
                for ty in t.as_list()?.iter() {
                    match ty.as_str() {
                        "f" => req.types.files = true,
                        "d" => req.types.folders = true,
                        other => {
                            return refuse(
                                interp,
                                format!(
                                    "the `glob` type `{other}` is not supported in flow \
                                     scripts; `-types` takes `f` and `d`"
                                ),
                            );
                        }
                    }
                }
            }
            other => {
                return refuse(
                    interp,
                    format!(
                        "the `glob` option `{other}` is not supported in flow scripts; \
                         `glob` takes `-nocomplain`, `-directory`, `-types` and `--`"
                    ),
                );
            }
        }
    }
    req.patterns = argv[i..].iter().map(|p| p.as_str().to_owned()).collect();
    if req.patterns.is_empty() {
        return check_args(1, &argv[..1], 2, 0, usage);
    }
    let cx = interp.context_mut();
    let paths = cx.run.glob(&req, None).map_err(|e| cx.fail(e))?;
    Ok(Tcl::from(
        paths.into_iter().map(Tcl::from).collect::<Vec<_>>(),
    ))
}

/// `checkpoint.save name`: the path of the written checkpoint.
fn cmd_checkpoint_save(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 2, "name")?;
    let cx = interp.context_mut();
    match cx.run.checkpoint_save(argv[1].as_str(), None) {
        Ok(v) => Ok(to_tcl(&v)),
        Err(e) => Err(cx.fail(e)),
    }
}

/// `checkpoint.load path`.
fn cmd_checkpoint_load(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 2, "path")?;
    let cx = interp.context_mut();
    cx.run
        .checkpoint_load(Path::new(argv[1].as_str()), None)
        .map_err(|e| cx.fail(e))?;
    Ok(Tcl::empty())
}

/// `source fileName`: evaluates a file under the allowed folders, relative to the file that
/// sources it.
fn cmd_source(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 2, "fileName")?;
    let cx = interp.context_mut();
    let from = cx.files.last().cloned();
    let (text, real) = cx
        .run
        .source(Path::new(argv[1].as_str()), from.as_deref(), None)
        .map_err(|e| cx.fail(e))?;
    cx.files.push(real);
    let result = interp.eval(&text);
    interp.context_mut().files.pop();
    match result {
        Err(ex) if ex.code() == ResultCode::Return => Ok(ex.value()),
        r => r,
    }
}

/// `parray arrayName ?pattern?`: one line `name(key) = value` per element in the run log, the
/// keys sorted and padded as Tcl's `parray` does.
fn cmd_parray(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 2, 3, "arrayName ?pattern?")?;
    let name = argv[1].as_str();
    if !interp.array_exists(name) {
        return Err(Exception::molt_err(Tcl::from(format!(
            "\"{name}\" isn't an array"
        ))));
    }
    let mut keys: Vec<String> = interp
        .array_names(name)
        .iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    if let Some(p) = argv.get(2) {
        keys = glob_filter(interp, p, keys)?;
    }
    keys.sort();
    let width = keys
        .iter()
        .map(|k| name.chars().count() + k.chars().count() + 2)
        .max()
        .unwrap_or(0);
    let mut lines = Vec::with_capacity(keys.len());
    for k in &keys {
        let v = interp.element(name, k)?;
        let label = format!("{name}({k})");
        lines.push(format!("{label:<width$} = {}", v.as_str()));
    }
    let cx = interp.context_mut();
    for l in lines {
        cx.run.print(&l).map_err(|e| cx.fail(e))?;
    }
    Ok(Tcl::empty())
}

/// The body of a loop: `Ok(true)` to go on, `Ok(false)` after `break`.
fn body(interp: &mut I, script: &Tcl) -> Result<bool, Exception> {
    match interp.eval_value(script) {
        Ok(_) => Ok(true),
        Err(ex) => match ex.code() {
            ResultCode::Break => Ok(false),
            ResultCode::Continue => Ok(true),
            _ => Err(ex),
        },
    }
}

/// `while test command`, which also stops at a cancel: a loop that calls no command would
/// not reach the dispatch.
fn cmd_while(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 3, 3, "test command")?;
    loop {
        interp.context_mut().check_cancel()?;
        if !interp.expr_bool(&argv[1])? || !body(interp, &argv[2])? {
            break;
        }
    }
    Ok(Tcl::empty())
}

/// `for start test next command`, which also stops at a cancel.
fn cmd_for(interp: &mut I, argv: &[Tcl]) -> MoltResult {
    check_args(1, argv, 5, 5, "start test next command")?;
    interp.eval_value(&argv[1])?;
    loop {
        interp.context_mut().check_cancel()?;
        if !interp.expr_bool(&argv[2])? || !body(interp, &argv[4])? {
            break;
        }
        match interp.eval_value(&argv[3]) {
            Ok(_) => {}
            Err(ex) if ex.code() == ResultCode::Break => break,
            Err(ex) if ex.code() == ResultCode::Continue => {
                return Err(Exception::molt_err(Tcl::from(
                    "invoked \"continue\" outside of a loop",
                )));
            }
            Err(ex) => return Err(ex),
        }
    }
    Ok(Tcl::empty())
}
