//! The passes of this crate that the pass tests run on IR text.
//!
//! [`run_netlist`] runs the netlist passes of this crate (`uniquify`) on a database that holds a
//! netlist, through the runner of `sc-pass` on a [`sc_synth::NetlistSubject`], as
//! `sc_synth::host::run_netlist` does for the passes of `sc-synth`: the same environment
//! ([`sc_synth::host::host_env`], self-checks on), the database lent for the call and back in
//! place on every exit. The text of a netlist is read by `sc_libbuild::netlist_text`, because
//! this crate takes no file reader; the cases of `tests/passes/` are read and printed there.

use sc_api::diag::Diagnostic;
use sc_db::Db;
use sc_pass::{IrKind, Item, NoCheck, Pipeline, run_pass};
use sc_synth::netlist::with_subject;

use crate::uniquify::Uniquify;

/// The netlist passes of this crate that can run on a text.
pub const NETLIST_PASSES: &[sc_pass::PassMeta] = &[Uniquify::META];

fn refuse(pipeline: &str, why: &str) -> Diagnostic {
    Diagnostic::new(sc_synth::codes::SYN1503, format!("pipeline `{pipeline}`: {why}"))
}

/// Runs the netlist pipeline `pipeline` (`netlist(uniquify)`) on `db`. Each pass runs through the
/// runner with its self-check; a failed pass takes its commit back.
///
/// # Errors
/// `SYN1501` to `SYN1503` for the pipeline, and whatever the runner and the pass raise.
pub fn run_netlist(db: &mut Db, pipeline: &str) -> Result<(), Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            sc_synth::codes::SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    if parsed.anchor != IrKind::Netlist || !parsed.next.is_empty() {
        return Err(Diagnostic::new(
            sc_synth::codes::SYN1502,
            format!("pipeline `{pipeline}` is not one segment on `netlist`"),
        ));
    }
    let mut names = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name == Uniquify::META.name && p.options.is_empty() => {
                names.push(p.name.clone());
            }
            Item::Pass(p) => {
                return Err(refuse(
                    pipeline,
                    &format!("`{}` is no pass of this crate that runs here, or has options (it has none); the pass is uniquify", p.name),
                ));
            }
            Item::Nest(_) => return Err(refuse(pipeline, "a nest is not run here")),
        }
    }
    with_subject(db, |subject| {
        for _ in &names {
            let mut env = sc_synth::host::host_env("pass.netlist");
            run_pass(&mut env, &mut Uniquify::default(), subject, &NoCheck)?;
        }
        Ok(())
    })
}
