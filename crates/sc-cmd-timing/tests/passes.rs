//! The timing pass tests on netlist text: one test for each case file under `tests/passes/`,
//! named by its path (`datatest-stable`, its own process because of the harness). Page "Writing
//! pass tests".
//!
//! A case file (`.sn`) holds a `RUN:` line, a netlist text (`sc.netlist 1` with the library
//! lines and, for timing, the `sdc`, `wire_rc`, `die`, `pin` and `place` lines) and `CHECK`
//! lines (`craft-lit`, the grammar and the driver are shared with `sc-synth`). The `RUN:` line is
//! `<command> [<knob>=<value> ...] [<json parameters>]`. The runner
//!
//! 1. reads the text into a database and sets every knob to its default, `run.self_check` on
//!    and the wire knobs of the `wire_rc` line;
//! 2. runs the command on that database (one thread);
//! 3. prints the result with the netlist text form, then the diagnostics the command emitted as
//!    comment lines `// diag <code>: <message>`, and checks the `CHECK` lines against it, or,
//!    with `EXPECT-DIAG:`, the code of the failure;
//! 4. checks the function of the result against the input by simulation of the Liberty truth
//!    tables (`passes_support/function.rs`);
//! 5. runs each `MUTATE:` line: the command with that test-only fault must fail, by an error,
//!    by a `CHECK` line or by the function check.
//!
//! Faults: `repair_design.skip_last_move`, `engine.wns_only`, `engine.skip_restore`,
//! `engine.reverse_moves`, `engine.gasp_wns_only`, `optimize.reverse_phases` and `optimize.joint_after_first` (`sc_opt::hooks`) and `remap.corrupt_splices`
//! (`sc_synth::rewrite::Hooks`). `SC_BLESS=1` writes the `CHECK` lines of the current output.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

#[path = "passes_support/function.rs"]
mod function;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_api::command::{ErasedCommand, Registry};
use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobDef, KnobValue};
use craft_db::Db;
use craft_kernel::Ctx;
use craft_lit::{Case, Failure, Outcome, run_case};
use datatest_stable::Utf8Path;
use sc_libbuild::netlist_text::NetlistText;

/// The commands and knobs of the crates under test.
#[derive(Default)]
struct Collect {
    commands: BTreeMap<&'static str, Box<dyn ErasedCommand<Ctx>>>,
    knobs: Vec<KnobDef>,
}

impl Registry<Ctx> for Collect {
    fn enter(&mut self, _: &'static str) {}

    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        self.commands.insert(cmd.meta().id, cmd);
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        self.knobs.extend(defs);
    }

    fn add_codes(&mut self, _: &[craft_api::diag::CodeInfo]) {}
}

fn collect() -> Collect {
    use craft_api::knob::Knobs as _;
    let mut c = Collect::default();
    sc_cmd_timing::register(&mut c);
    c.knobs.extend(sc_timing::TimingKnobs::defs());
    c.knobs.extend(sc_timing::WireKnobs::defs());
    c.knobs.extend(sc_timing::HfnKnobs::defs());
    c.knobs.extend(sc_synth::knobs::SynthKnobs::defs());
    c.knobs.extend(sc_synth::MapKnobs::defs());
    c.knobs.extend(sc_check::CheckKnobs::defs());
    c.knobs.extend(craft_sat::SatKnobs::defs());
    c.knobs.push(craft_kernel::backend_knob("sta"));
    c
}

fn failure(d: &Diagnostic) -> Failure {
    Failure {
        code: d.code().as_str().to_owned(),
        message: d.message.clone(),
        bad_request: false,
    }
}

fn bad_request(message: String) -> Failure {
    Failure {
        code: String::new(),
        message,
        bad_request: true,
    }
}

/// The value of `text` for a knob whose default is `default`.
fn knob_value(name: &str, default: &KnobValue, text: &str) -> Result<KnobValue, Failure> {
    let bad = || bad_request(format!("knob `{name}` has no value `{text}`"));
    Ok(match default {
        KnobValue::Bool(_) => KnobValue::Bool(text.parse().map_err(|_| bad())?),
        KnobValue::Int(_) => KnobValue::Int(text.parse().map_err(|_| bad())?),
        KnobValue::Float(_) => KnobValue::Float(text.parse().map_err(|_| bad())?),
        KnobValue::Str(_) => KnobValue::Str(text.to_owned()),
        _ => return Err(bad_request(format!("knob `{name}` is not a scalar"))),
    })
}

/// The command, its knob settings and its JSON parameters of a `RUN:` line.
struct Run<'a> {
    command: &'a str,
    knobs: Vec<(&'a str, &'a str)>,
    params: serde_json::Value,
}

fn parse_run(run: &str) -> Result<Run<'_>, Failure> {
    let run = run.trim();
    let (command, mut rest) = run.split_once(' ').unwrap_or((run, ""));
    let mut knobs = Vec::new();
    loop {
        rest = rest.trim_start();
        let word = rest.split_whitespace().next().unwrap_or("");
        match word.split_once('=') {
            Some((k, v)) if !word.starts_with('{') => {
                knobs.push((k, v));
                rest = &rest[word.len()..];
            }
            _ => break,
        }
    }
    let params = if rest.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(rest)
            .map_err(|e| bad_request(format!("the parameters of the `RUN:` line: {e}")))?
    };
    Ok(Run {
        command,
        knobs,
        params,
    })
}

/// Runs the command on the database of `text`, with the fault `fault` armed.
fn execute(
    reg: &Collect,
    run: &Run<'_>,
    text: &mut NetlistText,
    fault: Option<&str>,
) -> Result<(Vec<Diagnostic>, serde_json::Value), Failure> {
    let cmd = reg
        .commands
        .get(run.command)
        .ok_or_else(|| bad_request(format!("no command `{}`", run.command)))?;
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in &reg.knobs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    if let Some((r, c)) = text.wire_rc() {
        ctx.env
            .knobs
            .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
        ctx.env
            .knobs
            .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
    }
    for (k, v) in &run.knobs {
        let def = reg
            .knobs
            .iter()
            .find(|d| d.name == *k)
            .ok_or_else(|| bad_request(format!("no knob `{k}`")))?;
        ctx.env
            .knobs
            .insert((*k).to_owned(), knob_value(k, &def.default, v)?);
    }
    let params = run.params.clone();
    let fault = fault.map(str::to_owned);
    // The faults belong to the thread that arms them, so the command runs inside the closure.
    let result = craft_kernel::run_at(1, || {
        let _opt = match fault.as_deref() {
            Some("repair_design.skip_last_move") => Some(sc_opt::hooks::arm_skip_last_move()),
            Some("engine.wns_only") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::EngineFault::WnsOnly))
            }
            Some("engine.skip_restore") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::EngineFault::SkipRestore))
            }
            Some("engine.reverse_moves") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::EngineFault::ReverseMoves))
            }
            Some("engine.gasp_wns_only") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::EngineFault::GaspWnsOnly))
            }
            Some("hold.round_limit_late") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::HoldFault::RoundLimitLate))
            }
            Some("optimize.reverse_phases") => {
                Some(sc_opt::hooks::arm(sc_opt::hooks::PhaseFault::ReversePhases))
            }
            Some("optimize.joint_after_first") => Some(sc_opt::hooks::arm(
                sc_opt::hooks::PhaseFault::JointAfterFirst,
            )),
            _ => None,
        };
        let _synth = (fault.as_deref() == Some("remap.corrupt_splices"))
            .then(sc_synth::rewrite::Hooks::corrupt_splices);
        let r = cmd.run_json(&mut ctx, params);
        (r, ctx)
    })
    .map_err(|d| failure(&d))?;
    let (r, mut ctx) = result;
    let diags: Vec<Diagnostic> = ctx
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect();
    *text.db_mut() = std::mem::replace(&mut ctx.db, Db::new());
    match r {
        Ok(v) => Ok((diags, v)),
        Err(d) => Err(failure(&d)),
    }
}

/// The figures of the phases of `optimize` as comment lines, so a case checks which phases
/// ran, in which order, and what each one did.
fn phase_lines(out: &serde_json::Value) -> String {
    let mut s = String::new();
    let get = |v: &serde_json::Value, k: &str| v[k].to_string();
    for ph in out["phases"].as_array().into_iter().flatten() {
        let _ = writeln!(
            s,
            "// phase {} ran={}",
            ph["phase"].as_str().unwrap_or("?"),
            ph["ran"]
        );
        let dr = &ph["design_rules"];
        if !dr.is_null() {
            let _ = writeln!(
                s,
                "// design_rules start={}/{}/{} end={}/{}/{} buffers={} resizes={}",
                get(&dr["start"], "slew"),
                get(&dr["start"], "cap"),
                get(&dr["start"], "fanout"),
                get(&dr["end"], "slew"),
                get(&dr["end"], "cap"),
                get(&dr["end"], "fanout"),
                get(dr, "buffers"),
                get(dr, "resizes"),
            );
        }
        let st = &ph["setup"];
        if !st.is_null() {
            let _ = writeln!(
                s,
                "// setup kept_rounds={} upsized={} stop={}",
                get(st, "kept_rounds"),
                get(st, "upsized"),
                get(st, "stop"),
            );
        }
        let hd = &ph["hold"];
        if !hd.is_null() {
            let _ = writeln!(
                s,
                "// hold kept_rounds={} buffers_inserted={} stop={}",
                get(hd, "kept_rounds"),
                get(&hd["hold"], "buffers_inserted"),
                get(hd, "stop"),
            );
        }
    }
    s
}

fn netlist_run(path: &Utf8Path, case: &Case, fault: Option<&str>) -> Result<Outcome, Failure> {
    if let Some(f) = fault
        && !matches!(
            f,
            "repair_design.skip_last_move"
                | "remap.corrupt_splices"
                | "engine.wns_only"
                | "engine.skip_restore"
                | "engine.reverse_moves"
                | "engine.gasp_wns_only"
                | "optimize.reverse_phases"
                | "optimize.joint_after_first"
                | "hold.round_limit_late"
        )
    {
        return Err(bad_request(format!(
            "no fault `{f}`; the faults are repair_design.skip_last_move, remap.corrupt_splices, engine.wns_only, engine.skip_restore, engine.reverse_moves, engine.gasp_wns_only, optimize.reverse_phases, optimize.joint_after_first and hold.round_limit_late"
        )));
    }
    let base = path.parent().map_or_else(
        || std::path::PathBuf::from("."),
        |p| p.as_std_path().to_path_buf(),
    );
    let read = || {
        NetlistText::read(&case.input, path.as_str(), &base).map_err(|ds| {
            ds.iter()
                .find(|d| d.severity() == craft_api::diag::Severity::Error)
                .map_or_else(|| bad_request("the text does not read".to_owned()), failure)
        })
    };
    let before = read()?;
    let mut text = read()?;
    let run = parse_run(&case.run)?;
    let reg = collect();
    let (diags, output) = execute(&reg, &run, &mut text, fault)?;
    let mut printed = text.print().map_err(|d| failure(&d))?;
    if run.command == "optimize" {
        printed.push_str(&phase_lines(&output));
    }
    for d in &diags {
        let _ = writeln!(printed, "// diag {}: {}", d.code().as_str(), d.message);
    }
    let function =
        function::same_function(&before.db().snapshot().design, &text.db().snapshot().design);
    Ok(Outcome {
        printed,
        function,
        reference: Ok(()),
    })
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature the harness needs"
)]
fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_run(path, c, m)
    })?)
}

datatest_stable::harness! {
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
}
