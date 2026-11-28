//! The Word IR oracle of the tests of the Word passes: a builder, the free values as inputs,
//! the exhaustive comparison with the reference evaluator at small widths and the SAT proof on
//! the lowered circuits at wider widths.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "tests; a, b are operands, s a select, w a width"
)]

use sc_bit::name_key;
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget};
use sc_synth::{LowerOpts, lower};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, StrId, ValueId, WModuleId, WordIr, refines,
};

use super::fixture::{libs, match_lib};

pub fn regions() -> sc_db::DpRegionTable {
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

// ---- building ---------------------------------------------------------------------------------

pub struct B {
    pub ir: WordIr,
    pub m: WModuleId,
}

pub fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl B {
    pub fn new() -> B {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        B { ir, m }
    }

    pub fn input(&mut self, name: &str, width: u32) -> ValueId {
        let op = self
            .ir
            .add_op(self.m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(&self.ir, op)
    }

    pub fn out(&mut self, name: &str, v: ValueId) {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }

    pub fn op(&mut self, spec: OpSpec<'_>) -> ValueId {
        let op = self.ir.add_op(self.m, spec, None, None).unwrap();
        value(&self.ir, op)
    }

    pub fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> ValueId {
        self.op(OpSpec::Nary { kind, args })
    }

    pub fn n1(&mut self, kind: OpKind, a: ValueId) -> ValueId {
        self.nary(kind, &[a])
    }

    pub fn n2(&mut self, kind: OpKind, a: ValueId, b: ValueId) -> ValueId {
        self.nary(kind, &[a, b])
    }

    pub fn cmp(&mut self, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
        self.op(OpSpec::Icmp { pred, a, b })
    }

    pub fn k(&mut self, width: u32, v: u64) -> ValueId {
        let bits = Bits::from_u64(width, v).unwrap();
        self.op(OpSpec::Const(&bits))
    }

    pub fn ones(&mut self, width: u32) -> ValueId {
        self.k(width, (1u64 << width) - 1)
    }

    pub fn slice(&mut self, a: ValueId, low: u32, width: u32) -> ValueId {
        self.op(OpSpec::Slice { a, low, width })
    }

    pub fn ext(&mut self, kind: OpKind, a: ValueId, width: u32) -> ValueId {
        self.op(OpSpec::Ext { kind, a, width })
    }

    pub fn mux(&mut self, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
        self.op(OpSpec::Mux { sel, t, f })
    }

    pub fn dc(&mut self, width: u32) -> ValueId {
        self.op(OpSpec::DontCare { width })
    }
}

/// The operands of a case: `a` and `b` of the width under test, `s` of one bit, `t` of two.
pub fn outputs(ir: &WordIr) -> Vec<ValueId> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

/// The kinds of the live ops that are no port, sorted by code.
pub fn kinds(ir: &WordIr) -> Vec<OpKind> {
    let mut v: Vec<OpKind> = ir
        .ops_of(ir.modules()[0])
        .into_iter()
        .map(|o| ir.op_kind(o))
        .filter(|k| !matches!(k, OpKind::Input | OpKind::Output))
        .collect();
    v.sort_by_key(|k| k.code());
    v
}

pub fn sorted(k: &[OpKind]) -> Vec<OpKind> {
    let mut v = k.to_vec();
    v.sort_by_key(|k| k.code());
    v
}

// ---- the two proofs ---------------------------------------------------------------------------

/// Which free values a copy turns into inputs `dc<k>`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Free {
    /// Each `dontcare`.
    DontCare,
    /// Each `dontcare`, each division by zero (`mux(b == 0, dc, div)`) and each `onehot_mux`
    /// whose select is not one-hot (`mux(one_hot(sel), onehot_mux, dc)`): every free value of
    /// the format page, one input each, shared by all readers.
    All,
}

/// A copy of the module with each `dontcare` an input `dc<k>`, and the list of those inputs.
pub fn freed(ir: &WordIr) -> (WordIr, Vec<(ValueId, u32)>) {
    let c = copy(ir, Free::DontCare, None);
    (c.ir, c.dcs)
}

/// A copy of a module (see [`copy`]).
pub struct Copy {
    pub ir: WordIr,
    /// The free inputs and their widths.
    pub dcs: Vec<(ValueId, u32)>,
    /// The value of the copy for each value of the original, by raw ID.
    pub map: std::collections::HashMap<u32, ValueId>,
}

/// A copy of the module with the free values of `free` as inputs. With `probe = (v, mask)` the
/// value `v` is read as `(v & mask) | (xs & !mask)` where `xs` is a new input: the bits outside
/// the mask are arbitrary. A mask of all ones makes the same function with the input present.
pub fn copy(ir: &WordIr, free: Free, probe: Option<(ValueId, u64)>) -> Copy {
    let m = ir.modules()[0];
    let mut b = B::new();
    let mut map: std::collections::HashMap<u32, ValueId> = std::collections::HashMap::new();
    let mut dcs = Vec::new();
    let mut probe_input: Option<ValueId> = None;
    // The pass appends the ops it makes, so a reader may come before its operand: copy in an
    // order in which every operand is made first.
    let all = ir.ops_of(m);
    let outs: Vec<OpId> = all
        .iter()
        .copied()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .collect();
    let mut todo: Vec<OpId> = all
        .into_iter()
        .filter(|o| ir.op_kind(*o) != OpKind::Output)
        .collect();
    while !todo.is_empty() {
        let before = todo.len();
        let mut later = Vec::new();
        for op in todo {
            if !ir.op_args(op).iter().all(|a| map.contains_key(&a.raw())) {
                later.push(op);
                continue;
            }
            let args: Vec<ValueId> = ir.op_args(op).iter().map(|a| map[&a.raw()]).collect();
            let w = ir
                .op_results(op)
                .next()
                .map_or(0, |r| ir.value_width(ValueId::new(r)));
            let attr = ir.op_attr(op);
            let new = match ir.op_kind(op) {
                OpKind::Input => {
                    let name = ir.str(StrId::new(attr[0])).to_owned();
                    Some(b.input(&name, w))
                }
                OpKind::Output => None,
                OpKind::Const => Some(b.op(OpSpec::Const(&ir.const_bits(op)))),
                OpKind::DontCare => {
                    let v = b.input(&format!("dc{}", dcs.len()), w);
                    dcs.push((v, w));
                    Some(v)
                }
                OpKind::Icmp => Some(b.cmp(ir.icmp_pred(op).unwrap(), args[0], args[1])),
                OpKind::Slice => Some(b.slice(args[0], attr[0], w)),
                OpKind::Replicate => Some(b.op(OpSpec::Replicate {
                    a: args[0],
                    count: attr[0],
                })),
                k @ (OpKind::Zext | OpKind::Sext) => Some(b.ext(k, args[0], w)),
                OpKind::Mux => Some(b.mux(args[0], args[1], args[2])),
                OpKind::OnehotMux => {
                    let v = b.op(OpSpec::OnehotMux {
                        sel: args[0],
                        data: &args[1..],
                    });
                    if free == Free::All {
                        // Exactly one bit set: `sel != 0 && sel & (sel - 1) == 0`.
                        let sw = ir.value_width(ir.op_args(op)[0]);
                        let (z, one) = (b.k(sw, 0), b.k(sw, 1));
                        let nz = b.cmp(Pred::Ne, args[0], z);
                        let dec = b.n2(OpKind::Sub, args[0], one);
                        let low = b.n2(OpKind::And, args[0], dec);
                        let single = b.cmp(Pred::Eq, low, z);
                        let ok = b.n2(OpKind::And, nz, single);
                        let fresh = b.input(&format!("dc{}", dcs.len()), w);
                        dcs.push((fresh, w));
                        Some(b.mux(ok, v, fresh))
                    } else {
                        Some(v)
                    }
                }
                k @ (OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS)
                    if free == Free::All =>
                {
                    let v = b.nary(k, &args);
                    let z = b.k(w, 0);
                    let zero = b.cmp(Pred::Eq, args[1], z);
                    let fresh = b.input(&format!("dc{}", dcs.len()), w);
                    dcs.push((fresh, w));
                    Some(b.mux(zero, fresh, v))
                }
                k => Some(b.nary(k, &args)),
            };
            if let Some(mut n) = new {
                if let Some((pv, mask)) = probe
                    && pv == value(ir, op)
                {
                    let xs = if let Some(x) = probe_input {
                        x
                    } else {
                        let x = b.input("xs", w);
                        probe_input = Some(x);
                        x
                    };
                    let full = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
                    let keep = b.k(w, mask & full);
                    let drop = b.k(w, !mask & full);
                    let lo = b.n2(OpKind::And, n, keep);
                    let hi = b.n2(OpKind::And, xs, drop);
                    n = b.n2(OpKind::Or, lo, hi);
                }
                map.insert(value(ir, op).raw(), n);
            }
        }
        assert!(later.len() < before, "a cycle of ops");
        todo = later;
    }
    for op in outs {
        let name = ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        b.out(&name, map[&ir.op_args(op)[0].raw()]);
    }
    if let Some(x) = probe_input {
        b.out("xs_out", x);
    }
    Copy { ir: b.ir, dcs, map }
}

pub fn inputs_of(ir: &WordIr) -> Vec<(String, ValueId, u32)> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                value(ir, o),
                ir.value_width(value(ir, o)),
            )
        })
        .collect()
}

/// For every input and every choice of the free values of `after`, some choice of the free
/// values of `before` gives the same outputs.
pub fn exhaustive(before: &WordIr, after: &WordIr) {
    if let Err(e) = try_exhaustive(before, after) {
        panic!("{e}");
    }
}

/// [`exhaustive`] as a result, so a test can show that a mutated rule fails it.
pub fn try_exhaustive(before: &WordIr, after: &WordIr) -> Result<(), String> {
    let (bf, bdc) = freed(before);
    let (af, adc) = freed(after);
    let (eb, ea) = (
        Evaluator::new(&bf, bf.modules()[0]).unwrap(),
        Evaluator::new(&af, af.modules()[0]).unwrap(),
    );
    let (ob, oa) = (outputs(&bf), outputs(&af));
    let (ib, ia) = (inputs_of(&bf), inputs_of(&af));
    let real: Vec<&(String, ValueId, u32)> =
        ib.iter().filter(|(n, _, _)| !n.starts_with("dc")).collect();
    let bits: u32 = real.iter().map(|(_, _, w)| *w).sum();
    let (nb, na): (u32, u32) = (
        bdc.iter().map(|(_, w)| *w).sum(),
        adc.iter().map(|(_, w)| *w).sum(),
    );
    assert!(bits + nb + na <= 20, "{bits} {nb} {na}");
    let assign = |list: &[(String, ValueId, u32)], real_p: u64, dc_p: u64| {
        let mut at = 0;
        let mut dat = 0;
        let mut free = Vec::new();
        for (n, v, w) in list {
            let (src, pos) = if n.starts_with("dc") {
                (dc_p, &mut dat)
            } else {
                (real_p, &mut at)
            };
            let x = (src >> *pos) & ((1u64 << w) - 1);
            *pos += w;
            free.push((*v, Bits::from_u64(*w, x).unwrap()));
        }
        free
    };
    let get = |vals: &[(ValueId, sc_word::Val)], v: ValueId| {
        vals.iter().find(|(id, _)| *id == v).unwrap().1.clone()
    };
    for p in 0..1u64 << bits {
        // The input names of the two sides are the same, in the same order.
        let ra: Vec<(String, ValueId, u32)> = ia.clone();
        for ca in 0..1u64 << na {
            let va = ea.eval(&assign(&ra, p, ca)).unwrap();
            let target: Vec<_> = oa.iter().map(|v| get(&va, *v)).collect();
            let ok = (0..1u64 << nb).any(|cb| {
                let vb = eb.eval(&assign(&ib, p, cb)).unwrap();
                ob.iter()
                    .zip(&target)
                    .all(|(o, t)| refines(&get(&vb, *o), t))
            });
            if !ok {
                let vb = eb.eval(&assign(&ib, p, 0)).unwrap();
                let want: Vec<_> = ob.iter().map(|o| get(&vb, *o)).collect();
                return Err(format!(
                    "pattern {p}, choice {ca}: no original choice matches: before {want:?} after {target:?}"
                ));
            }
        }
    }
    Ok(())
}

/// The two modules lowered with the free values as inputs and proved equal output by output.
pub fn proved_equal(before: &WordIr, after: &WordIr) {
    if let Err(e) = try_proved_equal(before, after) {
        panic!("{e}");
    }
}

/// [`proved_equal`] as a result.
pub fn try_proved_equal(before: &WordIr, after: &WordIr) -> Result<(), String> {
    let (bf, _) = freed(before);
    let (af, _) = freed(after);
    let lb = lower(&bf, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let la = lower(&af, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let (mb, ma) = (lb.bit.modules()[0], la.bit.modules()[0]);
    let pairs = pair(
        &comb_cut(&lb.bit, mb),
        &comb_cut(&la.bit, ma),
        &name_key(&lb.bit, mb),
        &name_key(&la.bit, ma),
    )
    .unwrap();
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
        (&lb.bit, mb),
        (&la.bit, ma),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert_ne!(report.outputs.len(), 0);
    for (point, status) in &report.outputs {
        if status != &OutStatus::Equal {
            return Err(format!("{point:?}: {status:?}"));
        }
    }
    Ok(())
}

pub fn verified(ir: &WordIr) {
    let report = sc_word::verify(ir, &regions(), &sc_word::VerifyOptions::structural(1000));
    assert!(
        !report
            .diags
            .iter()
            .any(|d| d.severity() == sc_api::diag::Severity::Error),
        "{:#?}",
        report.diags
    );
}
