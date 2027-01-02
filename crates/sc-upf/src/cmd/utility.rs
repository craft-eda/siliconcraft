//! `upf_version` (6.58).

use craft_tclcore::{MoltResult, Value};

use crate::cmd::{Spec, parse};
use crate::codes::{UPF0003, UPF0139, UPF0140};
use crate::interp::{I, host};
use crate::model::CommandKind;

/// The version of this standard (6.58).
const VERSION: &str = "3.1";

const SPEC: Spec = Spec {
    name: "upf_version",
    usage: "upf_version [string]",
    positional: (0, 1),
    opts: &[],
};

/// `upf_version [string]`: gives `3.1`; the argument documents the version the following
/// commands were written for, and a version other than `3.1` is noted.
pub(super) fn upf_version(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &SPEC)?;
    if let Some(v) = args.positional.first() {
        let version = v.as_str().to_owned();
        let h = host(interp);
        if version != VERSION {
            h.note(
                UPF0003,
                &format!(
                    "`upf_version {version}`: the commands are read as commands of IEEE Std 1801-2018 (version {VERSION})"
                ),
            );
        }
        h.record(CommandKind::UpfVersion { version });
    }
    Ok(Value::from(VERSION))
}

/// A command that controls a simulator (Clause 9, 6.12, 6.17, 6.32, 6.53, 6.55 to 6.57): read
/// as ignored. Its arguments are not read, so a name in them is not checked.
pub(super) fn ignored_simulation(interp: &mut I, argv: &[Value]) -> MoltResult {
    let name = argv[0].as_str().to_owned();
    if let Some(e) = after_query(interp, &name) {
        return Err(e);
    }
    host(interp).note(
        UPF0139,
        &format!(
            "ignored `{name}`: it controls a simulator (Clause 9) and has no power intent for implementation"
        ),
    );
    Ok(Value::empty())
}

/// `save_upf` (6.39): the reader writes no files, so the command is ignored.
pub(super) fn ignored_save_upf(interp: &mut I, argv: &[Value]) -> MoltResult {
    let name = argv[0].as_str().to_owned();
    if let Some(e) = after_query(interp, &name) {
        return Err(e);
    }
    host(interp).note(
        UPF0140,
        &format!("ignored `{name}`: the reader writes no files; the power intent is unchanged"),
    );
    Ok(Value::empty())
}

/// An ignored command is still a command after a query: 11.1.1 allows only a few there.
fn after_query(interp: &mut I, name: &str) -> Option<craft_tclcore::Exception> {
    let h = host(interp);
    if h.phase5 && !crate::cmd::query::PHASE5.contains(&name) {
        let msg = format!(
            "`{name}` runs after a query command: only `set_scope`, `bind_checker`, `find_objects`, `load_upf` and the queries are available in phase 5 (11.1.1)"
        );
        return Some(h.raise(crate::codes::UPF0144, &msg));
    }
    None
}
