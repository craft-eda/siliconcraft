//! `set_scope` (6.52) and `set_design_top` (6.42).

use craft_tclcore::{MoltResult, Value};

use crate::cmd::{Spec, parse};
use crate::codes::{UPF0017, UPF0023};
use crate::interp::{I, host};
use crate::load::{check_scope, name_error};
use crate::model::CommandKind;

const SET_SCOPE: Spec = Spec {
    name: "set_scope",
    usage: "set_scope instance",
    positional: (1, 1),
    opts: &[],
};

const SET_DESIGN_TOP: Spec = Spec {
    name: "set_design_top",
    usage: "set_design_top design_top_module",
    positional: (1, 1),
    opts: &[],
};

/// `set_scope instance`: changes the current scope and gives the previous one as a
/// design-relative name. `/` is the design top instance, `.` the current scope, `..` its
/// parent (an error at the design top instance).
pub(super) fn set_scope(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_SCOPE)?;
    let arg = args.positional[0].as_str().to_owned();
    let h = host(interp);
    let previous = h.scope.relative();
    let to = match arg.as_str() {
        "." => h.scope.current.clone(),
        "/" => h.scope.top_instance.clone(),
        ".." => {
            if let Some(p) = h.scope.parent(h.view.as_ref()) {
                p
            } else {
                let msg = format!(
                    "`set_scope ..` at the design top instance `{previous}` has no parent scope"
                );
                return Err(h.raise(UPF0017, &msg));
            }
        }
        name => {
            let abs = match h.scope.resolve(name) {
                Ok(p) => p,
                Err(e) => return Err(name_error(h, name, &e)),
            };
            if let Err((code, msg)) = check_scope(h.view.as_ref(), &abs) {
                return Err(h.raise(code, &msg));
            }
            abs
        }
    };
    h.record(CommandKind::SetScope { to: to.clone() });
    h.scope.current = to;
    Ok(Value::from(previous.as_str()))
}

/// `set_design_top module`: the module the file was written for. It changes nothing in the
/// reader; a module other than the one of the design top instance is a warning (6.42).
pub(super) fn set_design_top(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SET_DESIGN_TOP)?;
    let module = args.positional[0].as_str().to_owned();
    let h = host(interp);
    if module != h.scope.top_module {
        let msg = format!(
            "`set_design_top {module}`: the design top instance is a `{}`",
            h.scope.top_module
        );
        h.note(UPF0023, &msg);
    }
    h.record(CommandKind::SetDesignTop { module });
    Ok(Value::empty())
}
