//! The passes of this crate that the pass tests run on IR text.
//!
//! [`run_netlist`] runs the netlist passes of this crate (`uniquify`) on a database that holds a
//! netlist, through the runner of `craft-pass` on a [`sc_synth::NetlistSubject`], as
//! `sc_synth::host::run_netlist` does for the passes of `sc-synth`: the same environment
//! ([`sc_synth::host::host_env`], self-checks on), the database lent for the call and back in
//! place on every exit. The text of a netlist is read by `sc_libbuild::netlist_text`, because
//! this crate takes no file reader; the cases of `tests/passes/` are read and printed there.

use craft_api::diag::Diagnostic;
use craft_db::Db;
use craft_pass::{IrKind, Item, Pipeline, run_pass};
use sc_synth::codes::{SYN1502, SYN1503, SYN1504, SYN1505, SYN1507};
use sc_synth::host::Mutation;
use sc_synth::netlist::with_subject;
use sc_synth::{Uniquify, UniquifyRefinement};

/// The netlist passes of this crate that can run on a text.
pub const NETLIST_PASSES: &[craft_pass::PassMeta] = &[Uniquify::META];

/// Runs the netlist pipeline `pipeline` (`netlist(uniquify)`) on `db`, with the fault `mutation`
/// of the pass when given. Each pass runs through the runner with its self-check; a failed pass takes its commit back.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline, and whatever the runner and the pass
/// raise.
pub fn run_netlist(
    db: &mut Db,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            sc_synth::codes::SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    if parsed.anchor != IrKind::Netlist {
        return Err(Diagnostic::new(
            SYN1502,
            format!(
                "pipeline `{pipeline}` is anchored on `{}`, but the command works on `netlist`",
                parsed.anchor.anchor()
            ),
        ));
    }
    if let Some(next) = parsed.next.first() {
        return Err(Diagnostic::new(
            SYN1507,
            format!(
                "pipeline `{pipeline}`, column {}: the segment on `{}` follows the one segment on `netlist` that the command runs",
                next.column,
                next.anchor.anchor()
            ),
        ));
    }
    let mut names = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name != Uniquify::META.name => {
                return Err(Diagnostic::new(
                    SYN1503,
                    format!(
                        "pipeline `{pipeline}`, column {}: `{}` is no pass that runs here; the pass is uniquify",
                        p.column, p.name
                    ),
                ));
            }
            Item::Pass(p) if !p.options.is_empty() => {
                return Err(Diagnostic::new(
                    SYN1504,
                    format!(
                        "pipeline `{pipeline}`, column {}: `uniquify` has no options",
                        p.column
                    ),
                ));
            }
            Item::Pass(p) => names.push(p.name.clone()),
            Item::Nest(n) => {
                return Err(Diagnostic::new(
                    SYN1505,
                    format!(
                        "pipeline `{pipeline}`, column {}: the passes here take no `{}(..)` nest",
                        n.column, n.unit
                    ),
                ));
            }
        }
    }
    with_subject(db, |subject| {
        for _ in &names {
            let mut env = sc_synth::host::host_env("pass.netlist");
            let mut pass = Uniquify::default();
            if let Some(Mutation::Uniquify(f)) = mutation {
                pass.fault = Some(f);
            }
            run_pass(&mut env, &mut pass, subject, &UniquifyRefinement)?;
        }
        Ok(())
    })
}
