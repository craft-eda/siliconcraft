//! The sandbox: an interpreter with no host services, its dispatch and its typed errors.

use molt_forked::__private::{execute_builtin, is_builtin};
use molt_forked::interp::CommandKind;
use molt_forked::{CommandSet, Exception, Interp, InterpBuilder, MoltResult, StandardLibrary};
use molt_forked::{Value, check_args};

use crate::coverage::is_host_service;
use crate::limits::{Limits, TclLimitError};

/// The error code of a refused host service: `SANDBOX REFUSED <command>`.
const REFUSED: &str = "SANDBOX REFUSED";
/// The error code of an unknown command: `SANDBOX UNKNOWN <command>`.
const UNKNOWN: &str = "SANDBOX UNKNOWN";
/// The error code of a procedure that takes the name of a host command:
/// `SANDBOX RESERVED <command>`.
const RESERVED: &str = "SANDBOX RESERVED";

/// A command of the host of a plain sandbox: its name and what it does.
pub struct HostCommand<C: 'static> {
    /// The name of the command. A script cannot define a procedure of this name.
    pub name: &'static str,
    /// Runs the command; `argv[0]` is the name. The host context is
    /// `interp.context_mut().host`.
    pub run: fn(&mut Interp<Core<C>>, &[Value]) -> MoltResult,
}

/// The context of the plain sandbox: the host's own context, the nesting of commands and the
/// table of the host's commands.
pub struct Core<C: 'static> {
    /// The context of the host, for its commands.
    pub host: C,
    depth: usize,
    max_depth: usize,
    commands: &'static [HostCommand<C>],
    observer: Option<fn(&mut C, &TclError)>,
}

/// A failure of a script, by kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TclError {
    /// A limit of the sandbox.
    Limit {
        /// Which limit.
        kind: TclLimitError,
        /// The message of the interpreter.
        message: String,
    },
    /// A host service (files, processes, clock, event loop, output): refused.
    Refused {
        /// The command.
        command: String,
    },
    /// A command that is not a command, a procedure or a Tcl command of the sandbox.
    Unknown {
        /// The command.
        command: String,
    },
    /// A procedure that took the name of a command of the host.
    Reserved {
        /// The name.
        command: String,
    },
    /// Any other error: raised by a command, by `error` or by the interpreter.
    Script {
        /// The message.
        message: String,
        /// The words of `-errorcode`.
        code: Vec<String>,
        /// The Tcl stack.
        stack: String,
    },
}

impl TclError {
    /// The error of `ex`; a command a host raised with its own `-errorcode` is a
    /// [`TclError::Script`] with that code.
    #[must_use]
    pub fn of(ex: &Exception) -> TclError {
        let message = ex.value().as_str().to_owned();
        if let Some(kind) = TclLimitError::of(ex) {
            return TclError::Limit { kind, message };
        }
        let code: Vec<String> = ex
            .error_code()
            .as_list()
            .map(|l| l.iter().map(|v| v.as_str().to_owned()).collect())
            .unwrap_or_default();
        if let Some(command) = code.get(2).filter(|_| code.len() == 3).cloned() {
            match format!("{} {}", code[0], code[1]).as_str() {
                REFUSED => return TclError::Refused { command },
                UNKNOWN => return TclError::Unknown { command },
                RESERVED => return TclError::Reserved { command },
                _ => {}
            }
        }
        TclError::Script {
            message,
            code,
            stack: ex.error_info().as_str().to_owned(),
        }
    }

    /// The message to show.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            TclError::Limit { message, .. } | TclError::Script { message, .. } => message.clone(),
            TclError::Refused { command } => {
                format!("the Tcl command `{command}` is a host service and is not available")
            }
            TclError::Unknown { command } => {
                format!("`{command}` is not a command, a procedure or a Tcl command here")
            }
            TclError::Reserved { command } => {
                format!("`{command}` is a command of the host, so a procedure cannot take its name")
            }
        }
    }
}

impl std::fmt::Display for TclError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for TclError {}

/// A sandboxed interpreter. `X` is the context type of the underlying interpreter: [`Core<C>`]
/// for [`Sandbox::new`], the caller's own for [`Sandbox::with_commands`].
pub struct Sandbox<X: 'static> {
    interp: Interp<X>,
}

impl<X: 'static> Sandbox<X> {
    /// A sandbox that runs `commands` (the caller dispatches every command, as `craft-tcl`
    /// does): the profile `full`, the name `sc`, an empty `env` and the recursion limit of
    /// `limits`. The caller must refuse the host services itself ([`is_host_service`] or its
    /// own table) and bound the nesting of commands by `limits.max_depth`.
    #[must_use]
    pub fn with_commands(context: X, commands: CommandSet<X>, limits: Limits) -> Self {
        let interp = InterpBuilder::new(context, commands)
            .name("sc")
            .standard_library(StandardLibrary::Full)
            .recursion_limit(limits.recursion_limit())
            .environment(false)
            .build();
        Sandbox { interp }
    }

    /// The interpreter, for the commands of the host.
    pub fn interp_mut(&mut self) -> &mut Interp<X> {
        &mut self.interp
    }

    /// Gives the context back.
    #[must_use]
    pub fn into_context(self) -> X {
        self.interp.into_context()
    }
}

impl<C: 'static> Sandbox<Core<C>> {
    /// The plain sandbox: every command goes through our dispatch, which counts the nesting of
    /// commands (`limits.max_depth`, [`TclLimitError::Depth`]), runs `commands` of the host,
    /// refuses the host services ([`is_host_service`]) and runs the standard commands and
    /// procedures. `host` is the context of the host's commands.
    #[must_use]
    pub fn new(host: C, commands: &'static [HostCommand<C>], limits: Limits) -> Self {
        Sandbox::with_observer(host, commands, limits, None)
    }

    /// Like [`Sandbox::new`], and `observer` sees every refusal the dispatch itself makes
    /// (a refused host service, an unknown command, a procedure with the name of a host
    /// command, the nesting limit of commands) when it happens, also when the script catches
    /// the error. A host that must not let a script step over such an error keeps them.
    #[must_use]
    pub fn with_observer(
        host: C,
        commands: &'static [HostCommand<C>],
        limits: Limits,
        observer: Option<fn(&mut C, &TclError)>,
    ) -> Self {
        let core = Core {
            host,
            depth: 0,
            max_depth: limits.max_depth,
            commands,
            observer,
        };
        let set = CommandSet::new(execute::<C>, kind::<C>, &[], &[]);
        Sandbox::with_commands(core, set, limits)
    }

    /// Evaluates `text`. `return` at the top ends it with its value.
    ///
    /// # Errors
    /// The [`TclError`] that ended it.
    pub fn run(&mut self, text: &str) -> Result<Value, TclError> {
        match self.interp.eval(text) {
            Ok(v) => Ok(v),
            Err(ex) if !ex.is_error() => match ex.code() {
                molt_forked::ResultCode::Return => Ok(ex.value()),
                other => Err(TclError::Script {
                    message: format!("invoked \"{other:?}\" outside of a loop").to_lowercase(),
                    code: Vec::new(),
                    stack: String::new(),
                }),
            },
            Err(ex) => Err(TclError::of(&ex)),
        }
    }

    /// Gives the context of the host back.
    #[must_use]
    pub fn into_host(self) -> C {
        self.interp.into_context().host
    }
}

/// The Tcl error of a command `code` raises for `command`: `-errorcode {<code> <command>}`.
fn refusal(code: &str, command: &str, message: String) -> Exception {
    let mut words: Vec<Value> = code.split(' ').map(Value::from).collect();
    words.push(Value::from(command));
    Exception::molt_err2(Value::from(words), Value::from(message))
}

fn execute<C: 'static>(name: &str, interp: &mut Interp<Core<C>>, argv: &[Value]) -> MoltResult {
    let core = interp.context_mut();
    if core.depth >= core.max_depth {
        let message = format!(
            "commands nest deeper than {}, the recursion limit of the sandbox",
            core.max_depth
        );
        observe(
            interp,
            &TclError::Limit {
                kind: TclLimitError::Depth,
                message: message.clone(),
            },
        );
        return Err(TclLimitError::Depth.exception(message));
    }
    core.depth += 1;
    let result = dispatch(name, interp, argv);
    interp.context_mut().depth -= 1;
    result
}

fn dispatch<C: 'static>(name: &str, interp: &mut Interp<Core<C>>, argv: &[Value]) -> MoltResult {
    let commands = interp.context().commands;
    if matches!(name, "proc" | "rename")
        && let Some(target) = argv.get(if name == "proc" { 1 } else { 2 })
        && commands.iter().any(|c| c.name == target.as_str())
    {
        let t = target.as_str();
        let err = TclError::Reserved {
            command: t.to_owned(),
        };
        observe(interp, &err);
        return Err(refusal(RESERVED, t, err.message()));
    }
    if let Some(c) = commands.iter().find(|c| c.name == name) {
        return (c.run)(interp, argv);
    }
    if name == "info" && argv.get(1).is_some_and(|a| a.as_str() == "commands") {
        return info_commands(interp, argv);
    }
    let proc = interp.has_proc(name);
    if !proc && is_host_service(name) {
        let err = TclError::Refused {
            command: name.to_owned(),
        };
        observe(interp, &err);
        return Err(refusal(REFUSED, name, err.message()));
    }
    if !proc && let Some(result) = execute_builtin(name, interp, argv) {
        return result;
    }
    if proc && let Some(result) = interp.try_execute_proc(name, argv) {
        return result;
    }
    let err = TclError::Unknown {
        command: name.to_owned(),
    };
    observe(interp, &err);
    Err(refusal(UNKNOWN, name, err.message()))
}

/// Tells the observer of the host, if there is one, about a refusal of the dispatch.
fn observe<C: 'static>(interp: &mut Interp<Core<C>>, err: &TclError) {
    let core = interp.context_mut();
    if let Some(observer) = core.observer {
        observer(&mut core.host, err);
    }
}

fn kind<C: 'static>(name: &str, interp: &Interp<Core<C>>) -> Option<CommandKind> {
    kind_of(
        interp,
        name,
        interp.context().commands.iter().any(|c| c.name == name),
        is_host_service,
    )
}

/// The kind of the command `name`, for `info cmdtype`: `host` says it is a command of the host
/// (native), `refused` says which standard commands are refused.
#[must_use]
pub fn kind_of<X>(
    interp: &Interp<X>,
    name: &str,
    host: bool,
    refused: impl Fn(&str) -> bool,
) -> Option<CommandKind> {
    if host {
        return Some(CommandKind::Native);
    }
    if interp.has_proc(name) {
        return Some(CommandKind::Proc);
    }
    if !refused(name) && is_builtin(name, interp.standard_library()) {
        return Some(CommandKind::Native);
    }
    None
}

/// The names of the commands a script can run, in the order of the interpreter, each once: its
/// commands that `refused` does not refuse, and its procedures.
#[must_use]
pub fn runnable_names<X>(interp: &Interp<X>, refused: impl Fn(&str) -> bool) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for v in &interp.command_names() {
        let n = v.as_str();
        let runnable = interp.has_proc(n) || !refused(n);
        if runnable && !names.iter().any(|x| x == n) {
            names.push(n.to_owned());
        }
    }
    names
}

/// The `names` that match the glob `pattern` (`string match`).
///
/// # Errors
/// The error of the interpreter.
pub fn glob_filter<X>(
    interp: &mut Interp<X>,
    pattern: &Value,
    names: Vec<String>,
) -> Result<Vec<String>, Exception> {
    let mut out = Vec::new();
    for n in names {
        let m = interp.eval_value(&Value::from(vec![
            Value::from("string"),
            Value::from("match"),
            pattern.clone(),
            Value::from(n.as_str()),
        ]))?;
        if m.as_bool()? {
            out.push(n);
        }
    }
    Ok(out)
}

/// `info commands ?pattern?`: the commands the script can run.
fn info_commands<C: 'static>(interp: &mut Interp<Core<C>>, argv: &[Value]) -> MoltResult {
    check_args(2, argv, 2, 3, "?pattern?")?;
    let mut names = runnable_names(interp, is_host_service);
    for c in interp.context().commands {
        if !names.iter().any(|x| x == c.name) {
            names.push(c.name.to_owned());
        }
    }
    if let Some(pattern) = argv.get(2) {
        names = glob_filter(interp, pattern, names)?;
    }
    Ok(Value::from(
        names.into_iter().map(Value::from).collect::<Vec<_>>(),
    ))
}
