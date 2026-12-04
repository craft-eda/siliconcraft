//! The netlist passes of this crate that run on an IR text: [`run_netlist`] runs a pipeline of
//! them (`netlist(repair_design)`) on a database that holds a netlist, through the runner of
//! `sc-pass` on a [`sc_synth::NetlistSubject`], as `sc_synth::host::run_netlist` does for the
//! passes of `sc-synth`. `pass.run` calls it for a netlist text whose pipeline names one of them.
//!
//! The environment is the hosted one of `sc-synth` (`sc_synth::host::host_env`, self-checks on)
//! with the defaults of the knobs the passes read (`opt`, `opt.buffer`, `opt.repair_design`,
//! `timing`, `wire`, `timing.hfn`). The options of a pass are the knobs of its group.

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobDef, KnobValue, Knobs as _};
use sc_db::Db;
use sc_pass::{IrKind, Item, NoCheck, PassMeta, Pipeline, run_pass};
use sc_synth::codes::{SYN1501, SYN1502, SYN1503, SYN1504, SYN1505, SYN1507};
use sc_synth::netlist::with_subject;

use crate::RepairDesign;

/// The passes of this crate that run on a netlist text.
pub const NETLIST_PASSES: &[PassMeta] = &[RepairDesign::META];

/// The options of `repair_design` and the knobs they set: `legalize` (a boolean, the pass places
/// the cells it adds), `max_wire_length_um` (`opt.repair_design.max_wire_length_um`),
/// `max_fanout` (`opt.max_fanout`), `slew_margin` and `cap_margin` (`opt.buffer.*`).
const REPAIR_DESIGN_OPTIONS: &[(&str, &str)] = &[
    ("max_wire_length_um", "opt.repair_design.max_wire_length_um"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
];

fn knob_defs() -> Vec<KnobDef> {
    let mut k = Vec::new();
    k.extend(crate::OptKnobs::defs());
    k.extend(crate::OptBufferKnobs::defs());
    k.extend(crate::OptRepairDesignKnobs::defs());
    k.extend(sc_timing::TimingKnobs::defs());
    k.extend(sc_timing::WireKnobs::defs());
    k.extend(sc_timing::HfnKnobs::defs());
    k
}

/// Runs the netlist pipeline `pipeline` (`netlist(repair_design)`) on `db`, which holds the
/// netlist; `wire_rc` is the resistance and capacitance per um of the wire of the text, when it
/// gives them. Each pass runs through the runner with its self-check; a failed pass takes its
/// commit back. The notes and warnings of the passes come back in order.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline and its options, and whatever the
/// runner and the pass raise.
pub fn run_netlist(
    db: &mut Db,
    pipeline: &str,
    wire_rc: Option<(f64, f64)>,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            SYN1501,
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
    if parsed.items.is_empty() {
        return Err(Diagnostic::new(
            SYN1503,
            format!("pipeline `{pipeline}` names no pass; the pass is repair_design"),
        ));
    }
    let defs = knob_defs();
    let mut env = sc_synth::host::host_env("pass.netlist");
    let reset = |env: &mut sc_kernel::Env| {
        for d in &defs {
            env.knobs.insert(d.name.clone(), d.default.clone());
        }
        if let Some((r, c)) = wire_rc {
            env.knobs
                .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
            env.knobs
                .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
        }
    };
    let calls = calls_of(&parsed, pipeline, &defs)?;
    with_subject(db, |subject| {
        for (legalize, knobs) in &calls {
            reset(&mut env);
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = RepairDesign::from_knobs(subject.db_mut(), &env.knobs, *legalize)?;
            run_pass(&mut env, &mut pass, subject, &NoCheck)?;
        }
        Ok::<(), Diagnostic>(())
    })?;
    Ok(env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect())
}

/// What one call of `repair_design` sets: the `legalize` flag and the knobs of its options.
type Call = (bool, Vec<(String, KnobValue)>);

/// The calls of the passes of `parsed`, with their options read.
fn calls_of(parsed: &Pipeline, pipeline: &str, defs: &[KnobDef]) -> Result<Vec<Call>, Diagnostic> {
    let mut calls = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name == RepairDesign::META.name => {
                let mut legalize = false;
                let mut knobs = Vec::new();
                for (k, v) in &p.options {
                    if k == "legalize" {
                        let KnobValue::Bool(b) = v else {
                            return Err(option_error(p.column, k, "a boolean", v));
                        };
                        legalize = *b;
                        continue;
                    }
                    let Some((_, knob)) = REPAIR_DESIGN_OPTIONS.iter().find(|(o, _)| o == k) else {
                        return Err(Diagnostic::new(
                            SYN1504,
                            format!(
                                "column {}: `repair_design` has no option `{k}`; the options are legalize, {}",
                                p.column,
                                REPAIR_DESIGN_OPTIONS
                                    .iter()
                                    .map(|(o, _)| *o)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        ));
                    };
                    let def = defs
                        .iter()
                        .find(|d| d.name == *knob)
                        .ok_or_else(|| option_error(p.column, k, "a known knob", v))?;
                    let value = def.check(v).map_err(|d| {
                        Diagnostic::new(
                            SYN1504,
                            format!(
                                "column {}: option `{k}` of `repair_design`: {}",
                                p.column, d.message
                            ),
                        )
                    })?;
                    knobs.push(((*knob).to_owned(), value));
                }
                calls.push((legalize, knobs));
            }
            Item::Pass(p) => {
                return Err(Diagnostic::new(
                    SYN1503,
                    format!(
                        "pipeline `{pipeline}`, column {}: `{}` is no pass that runs here; the pass is repair_design",
                        p.column, p.name
                    ),
                ));
            }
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
    Ok(calls)
}

fn option_error(column: usize, name: &str, want: &str, got: &KnobValue) -> Diagnostic {
    Diagnostic::new(
        SYN1504,
        format!("column {column}: option `{name}` of `repair_design` is {want}, not {got:?}"),
    )
}
