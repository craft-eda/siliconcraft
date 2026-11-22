//! `upf_version` (6.58).

use sc_tclcore::{MoltResult, Value};

use crate::cmd::{Spec, parse};
use crate::codes::UPF0003;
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
