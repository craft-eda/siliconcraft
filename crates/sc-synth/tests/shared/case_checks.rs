//! The checks of the case runners, shared by the case binaries of `sc-synth` and
//! `sc-cmd-synth` (both include this file by path): the function checks of the Word IR, the Bit
//! IR and the netlist, the failure shapes and the fixture library set. A runner of a crate
//! reads and runs its text and hands the before and after of the IR to these.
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

#[path = "../it/common/fixture.rs"]
pub mod fixture;
#[path = "../it/common/word_oracle.rs"]
pub mod word_oracle;

use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, SeqPin, name_key};
use craft_db::LibSet;
use craft_kernel::Job;
use craft_lit::Failure;
use craft_pass::{Item, Pipeline};
use craft_sat::{BatSolver, Budget};
use craft_word::{Bits, Evaluator, OpKind, StrId, WordIr};
use sc_check::{
    CheckOpts, Cut, CutPoint, OutStatus, Patterns, check_comb, comb_cut, pair, simulate,
};
use sc_libbuild::netlist_text::NetlistText;

pub type Res<T> = Result<T, String>;

pub fn show(d: &Diagnostic) -> String {
    format!("{}: {}", d.code().as_str(), d.message)
}

// ---- the Word IR ------------------------------------------------------------------------------

/// The bits that the exhaustive comparison enumerates: the inputs and the free values of both.
pub fn free_bits(before: &WordIr, after: &WordIr) -> u32 {
    let (bf, bdc) = word_oracle::freed(before);
    let (_, adc) = word_oracle::freed(after);
    let real: u32 = word_oracle::inputs_of(&bf)
        .iter()
        .filter(|(n, _, _)| !n.starts_with("dc"))
        .map(|(_, _, w)| *w)
        .sum::<u32>()
        + word_oracle::memories(&bf).iter().map(|m| m.3).sum::<u32>();
    real + bdc.iter().map(|(_, w)| *w).sum::<u32>() + adc.iter().map(|(_, w)| *w).sum::<u32>()
}

/// Whether `before` reads an array with a computed index or extracts at a computed start: its proof by SAT cannot pair the
/// free value of a read past the end, so the case is sampled (`word_oracle::try_sampled`).
fn before_has_array_read(before: &WordIr) -> bool {
    before.modules().into_iter().any(|m| {
        before
            .ops_of(m)
            .into_iter()
            .any(|o| matches!(before.op_kind(o), OpKind::ArrayGet | OpKind::Shiftx))
    })
}

/// For every input and every choice of the free values of `after`, some choice of those of
/// `before` gives outputs that `after` refines. Exhaustive up to 20 bits, else SAT.
pub fn word_same_function(before: &WordIr, after: &WordIr) -> Res<()> {
    let live = |ir: &WordIr| {
        ir.modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .count()
    };
    if live(before) != 1 || live(after) != 1 {
        return Err("a Word IR case has exactly one module".to_owned());
    }
    // The reference evaluator has no value for the state of a latch, a clock gate, a tri-state
    // driver or an instance: such a case is left to the self-check of the pass and its
    // `CHECK` lines, as a case of `lower` is.
    let opaque = |ir: &WordIr| {
        ir.modules().into_iter().any(|m| {
            ir.ops_of(m).into_iter().any(|o| {
                matches!(
                    ir.op_kind(o),
                    OpKind::Latch | OpKind::ClockGate | OpKind::Inst | OpKind::Tristate
                )
            })
        })
    };
    if opaque(before) || opaque(after) {
        return Ok(());
    }
    // A flat register that a pass made an array register (`retype_array_reg`) is modelled by
    // element, with the names that the array register gives its elements, so the names are
    // compared too.
    let grids = retyped_grids(before, after);
    word_oracle::with_grids(grids, || word_same_function_paired(before, after))
}

/// The flat registers of `before` whose name is gone in `after` where an array register of
/// element width `w` has the name `array_name_of_flat(flat, w)`: name and `w`.
fn retyped_grids(before: &WordIr, after: &WordIr) -> std::collections::BTreeMap<String, u32> {
    let regs = |ir: &WordIr| -> Vec<(String, craft_word::Ty)> {
        ir.modules()
            .into_iter()
            .flat_map(|m| ir.ops_of(m))
            .filter(|o| ir.op_kind(*o) == OpKind::Reg)
            .map(|o| {
                (
                    ir.str(craft_word::StrId::new(ir.op_attr(o)[1])).to_owned(),
                    ir.value_ty(craft_word::ValueId::new(ir.op_results(o).start)),
                )
            })
            .collect()
    };
    let after_regs = regs(after);
    let mut out = std::collections::BTreeMap::new();
    for (name, ty) in regs(before) {
        // An array register that keeps its name with another element width (`flatten_array_reg`).
        if let craft_word::Ty::Array { elem, .. } = ty {
            let total = ir_width(&ty);
            for (n, t) in &after_regs {
                let w = match t {
                    craft_word::Ty::Array { elem: e2, .. } => *e2,
                    craft_word::Ty::Int(w) => *w,
                };
                if w == elem || w == 0 || !total.is_multiple_of(w) || !elem.is_multiple_of(w) {
                    continue;
                }
                // The name of the grid, or the name of an element of it (`flatten_array_reg`
                // and `sroa` after it): the slots keep the names they had in their row.
                let len = total / elem;
                let first = craft_word::slot_array_name(&name, len, elem / w, w)
                    .and_then(|c| craft_word::array_element_name(&c, total / w, w, 0));
                let composite = craft_word::slot_array_name(&name, len, elem / w, w);
                if (composite.as_deref() == Some(n.as_str())
                    && matches!(t, craft_word::Ty::Array { .. }))
                    || first.as_deref() == Some(n.as_str())
                {
                    out.insert(name.clone(), w);
                }
            }
            continue;
        }
        if !matches!(ty, craft_word::Ty::Int(_)) || after_regs.iter().any(|(n, _)| *n == name) {
            continue;
        }
        for (new, t) in &after_regs {
            if let craft_word::Ty::Array { elem, .. } = t
                && craft_word::array_name_of_flat(&name, *elem).as_deref() == Some(new.as_str())
            {
                out.insert(name.clone(), *elem);
            }
            // A register that `split_hold_runs` cut into runs of one width: the runs are the
            // elements of the grid of that width.
            if let craft_word::Ty::Int(w) = t
                && *w > 0
                && craft_word::element_name(&name, 0, *w).as_deref() == Some(new.as_str())
                && matches!(ty, craft_word::Ty::Int(total) if total.is_multiple_of(*w))
            {
                out.insert(name.clone(), *w);
            }
        }
    }
    out
}

fn ir_width(t: &craft_word::Ty) -> u32 {
    match t {
        craft_word::Ty::Array { len, elem } => len * elem,
        craft_word::Ty::Int(w) => *w,
    }
}

fn word_same_function_paired(before: &WordIr, after: &WordIr) -> Res<()> {
    let has_memory =
        !word_oracle::memories(before).is_empty() || !word_oracle::memories(after).is_empty();
    if free_bits(before, after) <= 20 {
        word_oracle::try_exhaustive(before, after)
    } else if before_has_array_read(before) {
        word_oracle::try_sampled(before, after, 4096)
    } else if has_memory {
        Err("a case with a memory has at most 20 bits of inputs, free values and contents (the check is exhaustive)".to_owned())
    } else {
        let b = word_oracle::copy(before, word_oracle::Free::All, None);
        let a = word_oracle::copy(after, word_oracle::Free::All, None);
        word_oracle::try_proved_equal(&b.ir, &a.ir)
    }
}

pub fn failure(d: &Diagnostic) -> Failure {
    Failure {
        code: d.code().as_str().to_owned(),
        message: d.message.clone(),
        bad_request: false,
    }
}

pub fn read_failure(ds: &[Diagnostic]) -> Failure {
    ds.first().map_or_else(
        || Failure {
            code: String::new(),
            message: "the text does not read".to_owned(),
            bad_request: false,
        },
        failure,
    )
}

/// The sky130 library set that `lower`, `clock_gating` and a netlist case read, built on first use.
pub fn lib_set() -> &'static Arc<LibSet> {
    static S: OnceLock<Arc<LibSet>> = OnceLock::new();
    S.get_or_init(|| Arc::new(fixture::libs().clone()))
}

/// Whether the pipeline text has the pass `pass` (a text that does not parse has none: the run
/// reports it).
pub fn has_pass(run: &str, pass: &str) -> bool {
    Pipeline::parse(run).is_ok_and(|p| {
        p.segments()
            .iter()
            .flat_map(|(_, items)| items.iter())
            .any(|i| matches!(i, Item::Pass(s) if s.name == pass))
    })
}

/// The input bits of a Word IR case: the name, the value and the width of each `input`.
pub fn word_inputs(
    ir: &WordIr,
    m: craft_word::WModuleId,
) -> Vec<(String, craft_word::ValueId, u32)> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            let v = craft_word::ValueId::new(ir.op_results(o).start);
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                v,
                ir.value_width(v),
            )
        })
        .collect()
}

/// The patterns that give every one of the `n` input combinations to the cut inputs of the Bit
/// IR, each found by its name among the `inputs` of the Word IR.
fn exhaustive_patterns(
    cut: &Cut,
    key: &dyn Fn(&CutPoint) -> Option<String>,
    inputs: &[(String, craft_word::ValueId, u32)],
    n: u64,
    words: u32,
) -> Res<Patterns> {
    let mut rows = Vec::new();
    for (point, _) in &cut.inputs {
        let k = key(point).ok_or("a cut input of the Bit IR has no name")?;
        let mut offset = 0u32;
        let mut found = None;
        for (name, _, w) in inputs {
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
    Patterns::from_rows(words, rows).ok_or_else(|| "the patterns are empty".to_owned())
}

/// The lowered Bit IR `after` against the Word IR `before` on every input pattern: the Bit IR is
/// simulated (`sc-check`) and each care bit of each output of the evaluator must be the bit of
/// the output port of the same name. At most 20 input bits. A module with state, an instance, a
/// tri-state driver or a clock gate is not compared (its evaluation needs the values of
/// the state): the self-check of the pass and the `CHECK` lines guard those cases.
pub fn lower_same_function(before: &WordIr, after: &BitIr) -> Res<()> {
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
    let bit = after;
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
    let pats = exhaustive_patterns(&cut, &key, &inputs, n, words)?;
    let vals = simulate(bit, bm, &cut, &pats).map_err(|d| show(&d))?;
    let ev = Evaluator::new(before, wm).map_err(|d| show(&d))?;
    let outs: Vec<(String, craft_word::ValueId)> = before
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
            free.push((
                *v,
                Bits::from_u64(*w, p >> offset & ((1u64 << w) - 1))
                    .map_err(|e| format!("{e:?}"))?,
            ));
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

pub fn common(
    c: &[(CutPoint, craft_bit::Lit)],
    key: &dyn Fn(&CutPoint) -> Option<String>,
    other: &[(CutPoint, craft_bit::Lit)],
    other_key: &dyn Fn(&CutPoint) -> Option<String>,
) -> Vec<(CutPoint, craft_bit::Lit)> {
    let keys: Vec<Option<String>> = other.iter().map(|p| other_key(&p.0)).collect();
    c.iter()
        .filter(|p| keys.contains(&key(&p.0)))
        .copied()
        .collect()
}

/// The function of the inline with boundary pins: the flat copy without pins is the reference, and
/// the result with the output of each pin buffer replaced by its input must equal it (a buffer
/// does not change a function; the structure is what the `CHECK` lines guard).
pub fn inline_same_function(before: &BitIr, after: &BitIr) -> Res<()> {
    let top = *before
        .roots()
        .first()
        .ok_or("the input has no root module")?;
    let plain = fixture::inline_flat(before, top).map_err(|d| show(&d))?;
    let mut stripped = after.clone();
    let m = *after.modules().first().ok_or("the result has no module")?;
    // One buffer after the other, each read from the value as it stands: a buffer may read the
    // output of another.
    for c in after.cells_of(m) {
        if after.pin_cell_of(c).is_none() {
            continue;
        }
        let out = after
            .nodes_of(m)
            .into_iter()
            .find(|&n| {
                after.node_kind(n) == craft_bit::NodeKind::CellOut
                    && after.fanins(n)[0].raw() == c.raw()
            })
            .ok_or("a pin buffer has no output node")?;
        let input = stripped.cell_inputs(c)[0];
        stripped
            .replace_uses(craft_bit::Lit::new(out, false), input)
            .map_err(|d| show(&d))?;
    }
    bit_same_function(&plain, &stripped, false)
}

/// The function of a pass on a hierarchy that keeps it: both sides copied into one module
/// (the plain copy, no pins) and compared at the cut points they have.
pub fn hier_same_function(before: &BitIr, after: &BitIr) -> Res<()> {
    // A case has one root: the copy of a second root would go unchecked.
    let flat = |ir: &BitIr| -> Res<BitIr> {
        let roots = ir.roots();
        let [top] = roots.as_slice() else {
            return Err(format!(
                "the function check takes one root module, the IR has {}",
                roots.len()
            ));
        };
        fixture::inline_flat(ir, *top).map_err(|d| show(&d))
    };
    // The buffers of the hierarchy pins of a kept content are wires for the function; their
    // names have the scope path of the content, which a copy of the whole tree refuses.
    let mut stripped = after.clone();
    for m in after.modules() {
        for c in after.cells_of(m) {
            if after.pin_cell_of(c).is_none() {
                continue;
            }
            let out = after
                .nodes_of(m)
                .into_iter()
                .find(|&n| {
                    after.node_kind(n) == craft_bit::NodeKind::CellOut
                        && after.fanins(n)[0].raw() == c.raw()
                })
                .ok_or("a pin buffer has no output node")?;
            let input = stripped.cell_inputs(c)[0];
            stripped
                .replace_uses(craft_bit::Lit::new(out, false), input)
                .map_err(|d| show(&d))?;
            stripped.kill_cell(c).map_err(|d| show(&d))?;
        }
    }
    bit_same_function(&flat(before)?, &flat(&stripped)?, false)
}

/// The data pin of a flop that the pass moved behind a gate and whose data it rewrote under the
/// gate enable `ge`: before the pass the flop loads `d` in every cycle, after it the flop loads
/// `ge ? d2 : q`. The two are the same function outside a synchronous control `r` that is
/// active (the flop loads its own value then), so the pin is compared as `!r & d` before and
/// `!r & (ge ? d2 : q)` after. A pin whose data is the same literal is left as it is. The new
/// nodes are made in `b2` and `a2` (copies of the sides), whose cut outputs are replaced.
fn mask_gated_data(
    (b, a): (&BitIr, &BitIr),
    (b2, a2): (&mut BitIr, &mut BitIr),
    m: craft_bit::BModuleId,
    (before, after): (&mut Cut, &mut Cut),
) -> Res<()> {
    let (kb, ka) = (name_key(b, m), name_key(a, m));
    for (pb, lb) in &mut before.outputs {
        let CutPoint::Seq { pin: SeqPin::D, .. } = *pb else {
            continue;
        };
        let Some(key) = kb(pb) else { continue };
        let Some((pa, la)) = after
            .outputs
            .iter_mut()
            .find(|(q, _)| ka(q).as_deref() == Some(key.as_str()))
        else {
            continue;
        };
        let (CutPoint::Seq { seq: sb, .. }, CutPoint::Seq { seq: sa, .. }) = (*pb, *pa) else {
            continue;
        };
        if *la == *lb {
            continue;
        }
        let (info, now) = (b.seq_info(sb), a.seq_info(sa));
        let gate = now
            .clk
            .and_then(|c| a.seq_of(c.node()))
            .map(|g| a.seq_info(g))
            .filter(|g| g.kind == craft_bit::NodeKind::ClockGate);
        let Some(ge) = gate.and_then(|g| g.en) else {
            continue;
        };
        let r = info.sync_ctrl.map_or(craft_bit::Lit::FALSE, |(r, _)| r);
        let q = craft_bit::Lit::new(now.node, false);
        let load = a2.and(m, ge, *la, None).map_err(|e| show(&e))?;
        let keep = a2.and(m, ge.not(), q, None).map_err(|e| show(&e))?;
        let mux = a2
            .and(m, load.not(), keep.not(), None)
            .map_err(|e| show(&e))?
            .not();
        *la = a2.and(m, r.not(), mux, None).map_err(|e| show(&e))?;
        *lb = b2.and(m, r.not(), *lb, None).map_err(|e| show(&e))?;
    }
    Ok(())
}

/// The cut points that both sides have (a register that the pass removed is in the cut of the
/// input only), paired by name and proved equal one output at a time (`check_comb`). Every
/// output port bit of the input must be in both.
pub fn bit_same_function(before: &BitIr, after: &BitIr, gating: bool) -> Res<()> {
    let (b, a) = (before, after);
    for m in b.modules() {
        let (ka, kb) = (name_key(b, m), name_key(a, m));
        let (mut ca, mut cb) = (comb_cut(b, m), comb_cut(a, m));
        // The sides with the nodes of the masked data pins (gating only).
        let (mut b2, mut a2) = (b.clone(), a.clone());
        if gating {
            mask_gated_data((b, a), (&mut b2, &mut a2), m, (&mut ca, &mut cb))?;
            // The pass moves the enable of a register to a gate and its clock to the gate
            // output: those pins differ by design.
            let kept = |p: &(CutPoint, craft_bit::Lit)| {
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
        let mut spare_after = a2.clone();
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
        let mut spare = b2.clone();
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
        let report = check_comb(
            (&spare, m),
            (&spare_after, m),
            &pairs,
            &opts,
            &mut solver,
            &Job::default(),
        )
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
/// The constant that the output pin `pin` of the cell `master` gives, from its Liberty function.
pub fn pin_constant(d: &craft_db::Design, inst: craft_core::id::InstId, pin: &str) -> Option<bool> {
    use craft_db::library::Function;
    let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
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
pub fn netlist_same_function(before: &NetlistText, after: &NetlistText) -> Res<()> {
    use craft_core::names::NameLookup;
    let (b, a) = (before.db().snapshot().design, after.db().snapshot().design);
    let (bp, ap) = (b.net_pins(), a.net_pins());
    let key = |d: &craft_db::Design, p: u32| {
        let inst = *d.pins.inst.get(p);
        (
            d.name(*d.modules.name.get(d.insts.parent.get(inst.raw()).raw()))
                .to_owned(),
            d.inst_name(inst).into_owned(),
            d.name(*d.pins.port.get(p)).to_owned(),
        )
    };
    let mut expect = std::collections::BTreeMap::new();
    for n in 0..b.nets.len() {
        let id = craft_core::id::NetId::new(n);
        if let Some(v) = b.nets.constant_of(id).filter(|_| b.nets.is_alive(id)) {
            for &p in bp.row(n as usize) {
                expect.insert(key(&b, p.raw()), v);
            }
        }
    }
    for n in 0..a.nets.len() {
        let id = craft_core::id::NetId::new(n);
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
                a.net_name(n)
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
        let id = craft_core::id::PortId::new(i);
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

/// Every module of `printed` (the Verilog the writer gave) that something instantiates has
/// exactly one instance, by the module and instance names.
pub fn one_instance_each(printed: &str) -> Result<(), String> {
    let mut modules = Vec::new();
    for l in printed.lines() {
        if let Some(rest) = l.strip_prefix("module ") {
            modules.push(rest.split([' ', '(']).next().unwrap_or("").to_owned());
        }
    }
    for m in &modules {
        let n = printed
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                t.split_whitespace().next() == Some(m.as_str())
                    && !t.starts_with("module ")
                    && t.ends_with('(')
            })
            .count();
        if n > 1 {
            return Err(format!("module {m} has {n} instances after the pass"));
        }
    }
    Ok(())
}
