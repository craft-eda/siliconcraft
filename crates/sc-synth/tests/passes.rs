//! The pass tests on IR text: one test for each case file under `tests/passes/`, named by its
//! path (`datatest-stable`, its own process because of the harness). Page "Writing pass tests".
//!
//! A case file (`.sw` for the Word IR, `.sb` for the Bit IR, `.sn` for a netlist) holds a `RUN:` line, the input text
//! and `CHECK` lines (`sc-lit`). A `.sw` case whose `RUN:` line has `lower` runs across IRs
//! (`sc_synth::host::run_text`, with the sky130 library set, built only for a case that needs
//! it) and prints the Bit IR; a `.sb` case with `clock_gating` runs with the same library set, and
//! one with `techmap` maps the Bit IR to a netlist of that library set (`run_techmap`) and prints
//! its Verilog with the notes of the mapping as `// SYNxxxx:` lines.
//! The runner
//!
//! 1. reads the input and runs the pipeline of the `RUN:` line (`sc_synth::host`, through the
//!    runner of `sc-pass` with its self-check);
//! 2. checks the printed result against the `CHECK` lines, or, with `EXPECT-DIAG:`, the code of
//!    the failure;
//! 3. checks the function of the result against the input: the reference evaluator
//!    (`sc_word::Evaluator`, `refines`; every free value an input) for the Word IR, exhaustive
//!    up to 20 free bits and a SAT proof on the lowered circuits above; for `lower`, the
//!    simulation of the Bit IR on every input pattern (at most 20 input bits) against the
//!    evaluator on the care bits, paired by port name (a module with state, an instance or a
//!    tri-state driver is left to the self-check of the pass and the `CHECK` lines);
//!    `sc-check` on the cut of each module for the Bit IR (for `clock_gating` without the clock,
//!    enable and gate pins, which the pass changes by design: the ports and the data and reset
//!    pins of the registers are compared, and the pass proves its own enables in its
//!    self-check); for a netlist, every load that read a constant is on the
//!    output of a tie cell of that constant (read from the Liberty function) and no constant
//!    net keeps a load;
//! 4. runs each `MUTATE:` line: the pipeline with that test-only fault must fail, by an error of
//!    the pass or its self-check, by a `CHECK` line, or by the function check.
//!
//! `SC_BLESS=1` writes the `CHECK` lines of the current output into the file (for review).

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value,
    clippy::cast_possible_truncation,
    reason = "test code; the oracle is shared with `tests/it`"
)]

#[path = "it/common/fixture.rs"]
mod fixture;
#[path = "it/common/word_oracle.rs"]
mod word_oracle;

use datatest_stable::Utf8Path;
use sc_api::diag::Diagnostic;
use sc_bit::name_key;
use std::sync::{Arc, OnceLock};

use sc_bit::SeqPin;
use sc_check::{
    CheckOpts, Cut, CutPoint, OutStatus, Patterns, check_comb, comb_cut, pair, simulate,
};
use sc_db::LibSet;
use sc_pass::{Item, Pipeline};
use sc_word::{Bits, Evaluator, OpKind, StrId};
use sc_kernel::Job;
use sc_libbuild::netlist_text::NetlistText;
use sc_lit::{Case, Failure, Outcome, run_case};
use sc_sat::{BatSolver, Budget};
use sc_synth::host::{
    BitText, IrText, Mutation, WordText, run_netlist, run_techmap, run_text, run_word,
};
use sc_word::WordIr;

type Res<T> = Result<T, String>;

fn show(d: &Diagnostic) -> String {
    format!("{}: {}", d.code().as_str(), d.message)
}

// ---- the Word IR ------------------------------------------------------------------------------

/// The bits that the exhaustive comparison enumerates: the inputs and the free values of both.
fn free_bits(before: &WordIr, after: &WordIr) -> u32 {
    let (bf, bdc) = word_oracle::freed(before);
    let (_, adc) = word_oracle::freed(after);
    let real: u32 = word_oracle::inputs_of(&bf)
        .iter()
        .filter(|(n, _, _)| !n.starts_with("dc"))
        .map(|(_, _, w)| *w)
        .sum();
    real + bdc.iter().map(|(_, w)| *w).sum::<u32>() + adc.iter().map(|(_, w)| *w).sum::<u32>()
}

/// For every input and every choice of the free values of `after`, some choice of those of
/// `before` gives outputs that `after` refines. Exhaustive up to 20 bits, else SAT.
fn word_same_function(before: &WordIr, after: &WordIr) -> Res<()> {
    let live = |ir: &WordIr| {
        ir.modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .count()
    };
    if live(before) != 1 || live(after) != 1 {
        return Err("a Word IR case has exactly one module".to_owned());
    }
    if free_bits(before, after) <= 20 {
        word_oracle::try_exhaustive(before, after)
    } else {
        let b = word_oracle::copy(before, word_oracle::Free::All, None);
        let a = word_oracle::copy(after, word_oracle::Free::All, None);
        word_oracle::try_proved_equal(&b.ir, &a.ir)
    }
}

fn failure(d: &Diagnostic) -> Failure {
    Failure {
        code: d.code().as_str().to_owned(),
        message: d.message.clone(),
        bad_request: false,
    }
}

fn read_failure(ds: &[Diagnostic]) -> Failure {
    ds.first().map_or_else(
        || Failure {
            code: String::new(),
            message: "the text does not read".to_owned(),
            bad_request: false,
        },
        failure,
    )
}

/// The mutation named by a `MUTATE:` line.
fn mutation(name: Option<&str>) -> Result<Option<Mutation>, Failure> {
    name.map(Mutation::parse).transpose().map_err(|d| Failure {
        bad_request: true,
        ..failure(&d)
    })
}

/// The sky130 library set that `lower` and `clock_gating` read, built on first use.
fn lib_set() -> &'static Arc<LibSet> {
    static S: OnceLock<Arc<LibSet>> = OnceLock::new();
    S.get_or_init(|| Arc::new(fixture::libs().clone()))
}

/// Whether the pipeline text has the pass `pass` (a text that does not parse has none: the run
/// reports it).
fn has_pass(run: &str, pass: &str) -> bool {
    Pipeline::parse(run).is_ok_and(|p| {
        p.segments()
            .iter()
            .flat_map(|(_, items)| items.iter())
            .any(|i| matches!(i, Item::Pass(s) if s.name == pass))
    })
}

/// The input bits of a Word IR case: the name, the value and the width of each `input`.
fn word_inputs(ir: &WordIr, m: sc_word::WModuleId) -> Vec<(String, sc_word::ValueId, u32)> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            let v = sc_word::ValueId::new(ir.op_results(o).start);
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                v,
                ir.value_width(v),
            )
        })
        .collect()
}

/// The lowered Bit IR `after` against the Word IR `before` on every input pattern: the Bit IR is
/// simulated (`sc-check`) and each care bit of each output of the evaluator must be the bit of
/// the output port of the same name. At most 20 input bits. A module with state, an instance, a
/// tri-state driver or a clock gate is not compared (its evaluation needs the values of
/// the state): the self-check of the pass and the `CHECK` lines guard those cases.
fn lower_same_function(before: &WordIr, after: &BitText) -> Res<()> {
    let live: Vec<_> = before
        .modules()
        .into_iter()
        .filter(|m| !before.is_library(*m))
        .collect();
    let [wm] = live[..] else {
        return Ok(());
    };
    if before.ops_of(wm).into_iter().any(|o| {
        matches!(
            before.op_kind(o),
            OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst | OpKind::Tristate
        )
    }) {
        return Ok(());
    }
    let bit = &after.ir;
    let [bm] = bit.modules()[..] else {
        return Err("the lowered Bit IR has not exactly one module".to_owned());
    };
    let inputs = word_inputs(before, wm);
    let total: u32 = inputs.iter().map(|(_, _, w)| *w).sum();
    if total > 20 {
        return Err(format!(
            "{total} input bits: a lower case has at most 20 (the function check is exhaustive)"
        ));
    }
    let n = 1u64 << total;
    let words = u32::try_from(n.div_ceil(64)).map_err(|e| e.to_string())?;
    let key = name_key(bit, bm);
    let cut = comb_cut(bit, bm);
    let mut rows = Vec::new();
    for (point, _) in &cut.inputs {
        let k = key(point).ok_or("a cut input of the Bit IR has no name")?;
        let mut offset = 0u32;
        let mut found = None;
        for (name, _, w) in &inputs {
            for b in 0..*w {
                if format!("{name}[{b}]") == k {
                    found = Some(offset + b);
                }
            }
            offset += w;
        }
        let at = found.ok_or_else(|| format!("the cut input {k} is no input of the Word IR"))?;
        let mut row = vec![0u64; words as usize];
        for p in 0..n {
            if p >> at & 1 == 1 {
                row[(p / 64) as usize] |= 1 << (p % 64);
            }
        }
        rows.extend(row);
    }
    let pats = Patterns::from_rows(words, rows).ok_or("the patterns are empty")?;
    let vals = simulate(bit, bm, &cut, &pats).map_err(|d| show(&d))?;
    let ev = Evaluator::new(before, wm).map_err(|d| show(&d))?;
    let outs: Vec<(String, sc_word::ValueId)> = before
        .ops_of(wm)
        .into_iter()
        .filter(|o| before.op_kind(*o) == OpKind::Output)
        .map(|o| {
            (
                before.str(StrId::new(before.op_attr(o)[0])).to_owned(),
                before.op_args(o)[0],
            )
        })
        .collect();
    let lit_of = |name: &str, b: u32| {
        let k = format!("{name}[{b}]");
        cut.outputs
            .iter()
            .find(|(p, _)| key(p).as_deref() == Some(k.as_str()))
            .map(|(_, l)| *l)
    };
    for p in 0..n {
        let mut free = Vec::new();
        let mut offset = 0u32;
        for (_, v, w) in &inputs {
            free.push((*v, Bits::from_u64(*w, p >> offset & ((1u64 << w) - 1)).map_err(|e| format!("{e:?}"))?));
            offset += w;
        }
        let got = ev.eval(&free).map_err(|d| show(&d))?;
        for (name, v) in &outs {
            let val = &got
                .iter()
                .find(|(x, _)| x == v)
                .ok_or("an output has no value")?
                .1;
            for b in 0..before.value_width(*v) {
                if !val.care.bit(b) {
                    continue;
                }
                let lit = lit_of(name, b)
                    .ok_or_else(|| format!("output {name}[{b}] is not in the Bit IR"))?;
                let have = vals
                    .bit(lit, u32::try_from(p).map_err(|e| e.to_string())?)
                    .ok_or("a pattern is out of range")?;
                if have != val.bits.bit(b) {
                    return Err(format!(
                        "pattern {p}: output {name}[{b}] is {} in the Bit IR and {} in the Word IR",
                        u8::from(have),
                        u8::from(val.bits.bit(b))
                    ));
                }
            }
        }
    }
    Ok(())
}

fn lower_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let mutation = mutation(name)?;
    let before = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let text = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let made = run_text(IrText::Word(text), &case.run, mutation, Some(lib_set()))
        .map_err(|d| failure(&d))?;
    let function = match &made {
        IrText::Bit(b) => lower_same_function(&before.ir, b),
        IrText::Word(w) => word_same_function(&before.ir, &w.ir),
    };
    Ok(Outcome {
        function,
        printed: made.print(),
        reference: Ok(()),
    })
}

fn word_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if has_pass(&case.run, "lower") {
        return lower_run(case, name);
    }
    let mutation = mutation(name)?;
    let before = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let mut text = WordText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    run_word(&mut text, &case.run, mutation).map_err(|d| failure(&d))?;
    Ok(Outcome {
        function: word_same_function(&before.ir, &text.ir),
        printed: text.print(),
        reference: Ok(()),
    })
}

// ---- the Bit IR -------------------------------------------------------------------------------

/// The points of `c` whose key is also a key of `other`.
fn common(
    c: &[(CutPoint, sc_bit::Lit)],
    key: &dyn Fn(&CutPoint) -> Option<String>,
    other: &[(CutPoint, sc_bit::Lit)],
    other_key: &dyn Fn(&CutPoint) -> Option<String>,
) -> Vec<(CutPoint, sc_bit::Lit)> {
    let keys: Vec<Option<String>> = other.iter().map(|p| other_key(&p.0)).collect();
    c.iter()
        .filter(|p| keys.contains(&key(&p.0)))
        .copied()
        .collect()
}

/// The cut points that both sides have (a register that the pass removed is in the cut of the
/// input only), paired by name and proved equal one output at a time (`check_comb`). Every
/// output port bit of the input must be in both.
fn bit_same_function(before: &BitText, after: &BitText, gating: bool) -> Res<()> {
    let (b, a) = (&before.ir, &after.ir);
    for m in b.modules() {
        let (ka, kb) = (name_key(b, m), name_key(a, m));
        let (mut ca, mut cb) = (comb_cut(b, m), comb_cut(a, m));
        if gating {
            // The pass moves the enable of a register to a gate and its clock to the gate
            // output: those pins differ by design.
            let kept = |p: &(CutPoint, sc_bit::Lit)| {
                !matches!(
                    p.0,
                    CutPoint::Seq {
                        pin: SeqPin::Clk | SeqPin::En | SeqPin::Gate | SeqPin::Test,
                        ..
                    }
                )
            };
            ca.outputs.retain(kept);
            cb.outputs.retain(kept);
        }
        let fa = Cut {
            inputs: common(&ca.inputs, &ka, &cb.inputs, &kb),
            outputs: common(&ca.outputs, &ka, &cb.outputs, &kb),
        };
        let fb = Cut {
            inputs: common(&cb.inputs, &kb, &ca.inputs, &ka),
            outputs: common(&cb.outputs, &kb, &ca.outputs, &ka),
        };
        let ports = |c: &Cut| {
            c.outputs
                .iter()
                .filter(|p| matches!(p.0, CutPoint::Port { .. }))
                .count()
        };
        if ports(&fa) != ports(&ca) {
            return Err(format!(
                "module {}: an output port bit is missing after the pass",
                b.module_name(m)
            ));
        }
        let mut pairs = pair(&fa, &fb, &ka, &kb).map_err(|d| show(&d))?;
        // A register of the input that the pass removed is a source of the input circuit. It is
        // paired with a spare input of the result: no output of the result may depend on it.
        let mut spare_after = a.clone();
        for (i, p) in ca.inputs.iter().enumerate() {
            if !fa.inputs.contains(p) {
                let lit = spare_after
                    .add_input(m, &format!("removed{i}"), 0)
                    .map_err(|e| format!("{e:?}"))?;
                pairs.inputs.push(sc_check::Pair {
                    key: format!("removed{i}"),
                    a: *p,
                    b: (p.0, lit),
                });
            }
        }
        // The output of a clock gate that the pass added is a source of the result only: it is
        // read by the clock pins, which are not compared. It is paired with a spare input that
        // the copy of the input circuit gets, so that no output may depend on it.
        let mut spare = b.clone();
        for (i, p) in cb.inputs.iter().enumerate() {
            if !fb.inputs.contains(p) {
                let lit = spare
                    .add_input(m, &format!("added{i}"), 0)
                    .map_err(|e| format!("{e:?}"))?;
                pairs.inputs.push(sc_check::Pair {
                    key: format!("added{i}"),
                    a: (p.0, lit),
                    b: *p,
                });
            }
        }
        let opts = CheckOpts {
            sim_words: 8,
            budget: Budget::conflicts(2_000_000),
            escalation: 0,
            members: 1,
            local: false,
            seed: 5,
        };
        let mut solver = BatSolver::new();
        let report = check_comb((&spare, m), (&spare_after, m), &pairs, &opts, &mut solver, &Job::default())
            .map_err(|d| show(&d))?;
        for (point, status) in &report.outputs {
            if status != &OutStatus::Equal {
                return Err(format!(
                    "module {}: {point:?} is {status:?} after the pass",
                    b.module_name(m)
                ));
            }
        }
    }
    Ok(())
}

/// The netlist of a `techmap` case: the header, the Verilog of the database and the notes of
/// the mapping as comment lines (`// SYN0421: ...`), so a `CHECK` line can name a note.
fn techmap_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if name.is_some() {
        return Err(Failure {
            code: String::new(),
            message: "techmap has no fault hook: a case has no `MUTATE:` line".to_owned(),
            bad_request: true,
        });
    }
    let text = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let made = run_techmap(&text, &case.run, lib_set()).map_err(|d| failure(&d))?;
    let verilog = sc_io::verilog::write(&made.db.snapshot().design).map_err(|d| failure(&d))?;
    let mut printed = format!("sc.netlist 1\n{verilog}");
    for n in &made.notes {
        printed.push_str(&format!(
            "// {}: {}\n",
            n.code().as_str(),
            n.message.replace('\n', " ")
        ));
    }
    // The function check of a map is the read-back proof of the pass, which runs in every case
    // (`run.self_check`): a netlist that differs from the Bit IR is an error before this point.
    Ok(Outcome {
        function: Ok(()),
        printed,
        reference: Ok(()),
    })
}

fn bit_run(case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    if has_pass(&case.run, "techmap") {
        return techmap_run(case, name);
    }
    let mutation = mutation(name)?;
    let before = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let text = BitText::read(&case.input, "case").map_err(|d| read_failure(&d))?;
    let gating = has_pass(&case.run, "clock_gating");
    let libs = (gating || has_pass(&case.run, "logic_opt")).then(lib_set);
    let IrText::Bit(text) = run_text(IrText::Bit(text), &case.run, mutation, libs)
        .map_err(|d| failure(&d))?
    else {
        return Err(Failure {
            code: String::new(),
            message: "a Bit IR case must end on the Bit IR".to_owned(),
            bad_request: true,
        });
    };
    Ok(Outcome {
        function: bit_same_function(&before, &text, gating),
        printed: text.print(),
        reference: Ok(()),
    })
}

// ---- the netlist ------------------------------------------------------------------------------

/// The constant that the output pin `pin` of the cell `master` gives, from its Liberty function.
fn pin_constant(d: &sc_db::Design, inst: sc_core::id::InstId, pin: &str) -> Option<bool> {
    use sc_db::library::Function;
    let sc_db::MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
        return None;
    };
    let m = d.libs.as_deref()?.master(c);
    match m.pins.iter().find(|p| p.name == pin)?.function.as_ref()? {
        Function::TruthTable { vars, bits } if vars.is_empty() => Some(bits & 1 == 1),
        _ => None,
    }
}

/// The loads of the constant nets of `before` are, in `after`, on nets that a tie cell of that
/// constant drives and nothing else drives, and `after` has no constant net with a load.
fn netlist_same_function(before: &NetlistText, after: &NetlistText) -> Res<()> {
    use sc_core::names::NameLookup;
    let (b, a) = (before.db().snapshot().design, after.db().snapshot().design);
    let (bp, ap) = (b.net_pins(), a.net_pins());
    let key = |d: &sc_db::Design, p: u32| {
        let inst = *d.pins.inst.get(p);
        (
            d.name(*d.modules.name.get(d.insts.parent.get(inst.raw()).raw()))
                .to_owned(),
            d.name(*d.insts.name.get(inst.raw())).to_owned(),
            d.name(*d.pins.port.get(p)).to_owned(),
        )
    };
    let mut expect = std::collections::BTreeMap::new();
    for n in 0..b.nets.len() {
        let id = sc_core::id::NetId::new(n);
        if let Some(v) = b.nets.constant_of(id).filter(|_| b.nets.is_alive(id)) {
            for &p in bp.row(n as usize) {
                expect.insert(key(&b, p.raw()), v);
            }
        }
    }
    for n in 0..a.nets.len() {
        let id = sc_core::id::NetId::new(n);
        if !a.nets.is_alive(id) {
            continue;
        }
        let pins = ap.row(n as usize);
        let drivers: Vec<_> = pins
            .iter()
            .filter(|p| {
                pin_constant(
                    &a,
                    *a.pins.inst.get(p.raw()),
                    a.name(*a.pins.port.get(p.raw())),
                )
                .is_some()
            })
            .collect();
        if a.nets.constant_of(id).is_some() && !pins.is_empty() {
            return Err(format!(
                "net {} is still constant and has a load",
                a.name(*a.nets.name.get(n))
            ));
        }
        for &p in pins {
            if let Some(v) = expect.remove(&key(&a, p.raw())) {
                let ok = drivers.len() == 1
                    && pin_constant(
                        &a,
                        *a.pins.inst.get(drivers[0].raw()),
                        a.name(*a.pins.port.get(drivers[0].raw())),
                    ) == Some(v);
                if !ok {
                    return Err(format!(
                        "load {:?} is not on a tie cell of constant {}",
                        key(&a, p.raw()),
                        u8::from(v)
                    ));
                }
            }
        }
    }
    for i in 0..a.ports.len() {
        let id = sc_core::id::PortId::new(i);
        if a.ports.is_alive(id)
            && a.ports
                .net_of(id)
                .is_some_and(|n| a.nets.constant_of(n).is_some())
        {
            return Err(format!(
                "port {} is still on a constant net",
                a.name(*a.ports.name.get(i))
            ));
        }
    }
    if let Some((k, _)) = expect.iter().next() {
        return Err(format!("load {k:?} of a constant net is gone"));
    }
    Ok(())
}

fn netlist_run(path: &Utf8Path, case: &Case, name: Option<&str>) -> Result<Outcome, Failure> {
    let mutation = mutation(name)?;
    let base = path.parent().map_or_else(
        || std::path::PathBuf::from("."),
        |p| p.as_std_path().to_path_buf(),
    );
    // A text with library lines reads its own files; one without them is a text of the sky130
    // library set (cells by name, as the Bit IR cases map to them).
    let read = || {
        if case.input.lines().any(|l| l.starts_with("liberty ")) {
            NetlistText::read(&case.input, path.as_str(), &base)
        } else {
            NetlistText::read_with_libs(&case.input, path.as_str(), lib_set().as_ref().clone())
        }
    };
    let before = read().map_err(|d| read_failure(&d))?;
    let mut text = read().map_err(|d| read_failure(&d))?;
    run_netlist(text.db_mut(), &case.run, mutation).map_err(|d| failure(&d))?;
    // The function check of `insert_ties` is the tie rule. `scan` changes what the netlist does
    // in test mode only: its rule check before the insertion and the `CHECK` lines guard it, and
    // `synth.check` reads the netlist in functional mode (`tests/it/scan_check.rs`).
    let function = if has_pass(&case.run, "scan") {
        Ok(())
    } else {
        netlist_same_function(&before, &text)
    };
    Ok(Outcome {
        function,
        printed: text.print().map_err(|d| failure(&d))?,
        reference: Ok(()),
    })
}

// ---- the runner -------------------------------------------------------------------------------

fn word_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &word_run)?)
}

fn bit_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &bit_run)?)
}

fn netlist_case(path: &Utf8Path, text: String) -> datatest_stable::Result<()> {
    Ok(run_case(path.as_str(), &text, &|c, m| {
        netlist_run(path, c, m)
    })?)
}

datatest_stable::harness! {
    { test = word_case, root = "tests/passes", pattern = r"^.*\.sw$" },
    { test = bit_case, root = "tests/passes", pattern = r"^.*\.sb$" },
    { test = netlist_case, root = "tests/passes", pattern = r"^.*\.sn$" },
}
