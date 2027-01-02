//! The scan analysis (`sc_synth::prefix_scan`): the (G, P) chains and the prefix-AND/OR patterns, one
//! test per pattern with a positive and a negative case. Each positive case is exhaustive over
//! every input at widths 1 to 4 against the reference evaluator: the recognised carries equal
//! the prefix form computed from their own `(g, p)` terms, and the recognised value equals the
//! Word evaluator.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::needless_bitwise_bool,
    clippy::struct_field_names,
    clippy::similar_names,
    reason = "tests; g, p are the generate and propagate terms, c the carries, x the operand"
)]

use craft_core::id::DpRegionId;
use craft_word::{Bits, Evaluator, OpKind, OpSpec, Val, ValueId, WModuleId, WordIr};
use sc_synth::prefix_scan::{ModuleScans, PatternKind, Scan, ScanCounts, ScanKind, Sig, analyse};

struct M {
    ir: WordIr,
    m: WModuleId,
    inputs: Vec<(ValueId, u32)>,
}

impl M {
    fn new() -> M {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        M {
            ir,
            m,
            inputs: Vec::new(),
        }
    }

    fn make(&mut self, spec: OpSpec<'_>) -> ValueId {
        let op = self.ir.add_op(self.m, spec, None, None).unwrap();
        ValueId::new(self.ir.op_results(op).start)
    }

    fn tagged(&mut self, spec: OpSpec<'_>, tag: DpRegionId) -> ValueId {
        let op = self.ir.add_op(self.m, spec, Some(tag), None).unwrap();
        ValueId::new(self.ir.op_results(op).start)
    }

    fn input(&mut self, name: &str, width: u32) -> ValueId {
        let v = self.make(OpSpec::Input { name, width });
        self.inputs.push((v, width));
        v
    }

    fn out(&mut self, name: &str, value: ValueId) {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value }, None, None)
            .unwrap();
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> ValueId {
        self.make(OpSpec::Nary { kind, args })
    }

    fn bit(&mut self, v: ValueId, i: u32) -> ValueId {
        self.make(OpSpec::Extract {
            a: v,
            low: i,
            width: 1,
        })
    }

    fn konst(&mut self, width: u32, v: u64) -> ValueId {
        let b = Bits::from_u64(width, v).unwrap();
        self.make(OpSpec::Const(&b))
    }

    /// The bits `bits` as one value, the first bit least significant.
    fn join(&mut self, bits: &[ValueId]) -> ValueId {
        if bits.len() == 1 {
            return bits[0];
        }
        let rev: Vec<ValueId> = bits.iter().rev().copied().collect();
        self.nary(OpKind::Concat, &rev)
    }

    /// Every assignment of the inputs, evaluated.
    fn each(&self, mut f: impl FnMut(u64, &[(ValueId, Val)])) {
        let total: u32 = self.inputs.iter().map(|i| i.1).sum();
        let ev = Evaluator::new(&self.ir, self.m).unwrap();
        for mask in 0..1u64 << total {
            let mut at = 0;
            let free: Vec<(ValueId, Bits)> = self
                .inputs
                .iter()
                .map(|(v, w)| {
                    let b = Bits::from_u64(*w, mask >> at & ((1 << w) - 1)).unwrap();
                    at += w;
                    (*v, b)
                })
                .collect();
            let vals = ev.eval(&free).unwrap();
            f(mask, &vals);
        }
    }
}

fn word_bit(vals: &[(ValueId, Val)], v: ValueId, bit: u32) -> bool {
    vals.iter()
        .find(|(x, _)| *x == v)
        .unwrap_or_else(|| panic!("value {v:?} was not evaluated"))
        .1
        .bits
        .bit(bit)
}

/// The prefix form of a chain: the carry after step `k` from the associative operator on the
/// `(g, p)` pairs of the steps `0..=k` and the carry in, not from the recurrence.
fn prefix_carry(gp: &[(bool, bool)], cin: bool, k: usize) -> bool {
    let (mut g, mut p) = (false, true);
    for (gi, pi) in &gp[..=k] {
        // (g, p) o (gi, pi) with the new step on the high side.
        g = gi | (pi & g);
        p &= pi;
    }
    g | (p & cin)
}

/// Checks `scan` for every assignment: each step is `g | (p & previous)`, the carries equal the
/// prefix form, and a carry that has a home equals the Word evaluator.
fn check_scan(m: &M, found: &ModuleScans, scan: &Scan) {
    // The signals to read; the network is evaluated node by node (a gate reads lower nodes).
    let mut sigs: Vec<Sig> = vec![scan.base];
    for s in &scan.steps {
        sigs.extend([s.g, s.p, s.out]);
    }
    sigs.extend(&scan.wrap);
    let aig = &found.aig;
    m.each(|mask, vals| {
        let rows: Vec<Vec<u64>> = found
            .aig
            .leaves()
            .iter()
            .map(|(v, b)| vec![if word_bit(vals, *v, *b) { u64::MAX } else { 0 }])
            .collect();
        let mut value = vec![false; aig.len()];
        for (i, r) in rows.iter().enumerate() {
            value[1 + i] = r[0] & 1 == 1;
        }
        for n in 1 + rows.len()..aig.len() {
            let g = aig.gate(n).unwrap();
            let v = |l: Sig| value[l.node() as usize] ^ l.is_compl();
            value[n] = match g.kind {
                craft_logic::Kind::And => v(g.fanins[0]) & v(g.fanins[1]),
                craft_logic::Kind::Xor => v(g.fanins[0]) ^ v(g.fanins[1]),
            };
        }
        let ev = |s: Sig| value[s.node() as usize] ^ s.is_compl();
        let cin = ev(scan.base);
        let gp: Vec<(bool, bool)> = scan.steps.iter().map(|s| (ev(s.g), ev(s.p))).collect();
        let mut prev = cin;
        let mut carries = Vec::new();
        for (k, s) in scan.steps.iter().enumerate() {
            carries.push(prev);
            let c = ev(s.out);
            assert_eq!(c, gp[k].0 | (gp[k].1 & prev), "step {k}, inputs {mask:#b}");
            assert_eq!(c, prefix_carry(&gp, cin, k), "prefix {k}, inputs {mask:#b}");
            if let Some(h) = found.aig.home(s.out) {
                let node = word_bit(vals, h.value, h.bit) ^ h.inverted;
                assert_eq!(c, node ^ s.out.is_compl(), "home of step {k}");
            }
            prev = c;
        }
        let top = ev(scan.steps.last().unwrap().out);
        for (k, w) in scan.wrap.iter().enumerate() {
            // The first step may take its carry in as the propagate term and the other way round.
            let hit = gp
                .iter()
                .zip(&carries)
                .any(|((g, p), c)| ev(*w) == (g | (p & top)) || ev(*w) == (g | (c & top)));
            assert!(hit, "wrap {k}, inputs {mask:#b}");
        }
    });
}

/// `c[k] = g[k] | (p[k] & c[k-1])` as a loop of one-bit ops.
fn loop_chain(n: u32) -> M {
    let mut m = M::new();
    let g = m.input("g", n);
    let p = m.input("p", n);
    let cin = m.input("cin", 1);
    let mut prev = cin;
    let mut cs = Vec::new();
    for k in 0..n {
        let (gk, pk) = (m.bit(g, k), m.bit(p, k));
        let a = m.nary(OpKind::And, &[pk, prev]);
        prev = m.nary(OpKind::Or, &[gk, a]);
        cs.push(prev);
    }
    let all = m.join(&cs);
    m.out("c", all);
    m
}

/// `c[k] = s[k] ? d[k] : c[k-1]`, a priority `mux` chain.
fn mux_chain(n: u32) -> M {
    let mut m = M::new();
    let s = m.input("s", n);
    let d = m.input("d", n);
    let cin = m.input("cin", 1);
    let mut prev = cin;
    let mut cs = Vec::new();
    for k in 0..n {
        let (sk, dk) = (m.bit(s, k), m.bit(d, k));
        prev = m.make(OpSpec::Mux {
            sel: sk,
            t: dk,
            f: prev,
        });
        cs.push(prev);
    }
    let all = m.join(&cs);
    m.out("c", all);
    m
}

fn one_scan(m: &M, steps: usize, kind: ScanKind) -> (ModuleScans, Scan) {
    let found = analyse(&m.ir, m.m, 2).unwrap();
    assert_eq!(found.scans.len(), 1, "{:?}", found.scans);
    let scan = found.scans[0].clone();
    assert_eq!(scan.steps.len(), steps);
    assert_eq!(scan.kind, kind);
    (found, scan)
}

#[test]
fn a_loop_chain_is_a_gp_scan_at_widths_2_to_4() {
    for n in 2..=4 {
        let m = loop_chain(n);
        let (found, scan) = one_scan(&m, n as usize, ScanKind::Gp);
        assert!(scan.clean && scan.wrap.is_empty());
        check_scan(&m, &found, &scan);
    }
}

#[test]
fn a_mux_chain_is_a_gp_scan_at_widths_2_to_4() {
    for n in 2..=4 {
        let m = mux_chain(n);
        let (found, scan) = one_scan(&m, n as usize, ScanKind::Gp);
        check_scan(&m, &found, &scan);
    }
}

#[test]
fn a_casez_style_chain_selects_by_compares() {
    // A casez over the low bits of `r` picks the first set bit: the selects are compares.
    for n in 2..=4u32 {
        let mut m = M::new();
        let r = m.input("r", n);
        let d = m.input("d", n);
        let cin = m.input("cin", 1);
        let mut prev = cin;
        let mut cs = Vec::new();
        for k in 0..n {
            let sel = m.bit(r, k);
            let dk = m.bit(d, k);
            let hit = m.nary(OpKind::Xor, &[sel, dk]);
            prev = m.make(OpSpec::Mux {
                sel: hit,
                t: dk,
                f: prev,
            });
            cs.push(prev);
        }
        let all = m.join(&cs);
        m.out("c", all);
        let (found, scan) = one_scan(&m, n as usize, ScanKind::Gp);
        check_scan(&m, &found, &scan);
    }
}

#[test]
fn leading_one_detectors_are_or_scans_and_thermometers_and_scans() {
    for n in 3..=4u32 {
        let mut m = M::new();
        let r = m.input("r", n);
        let mut prev = m.bit(r, 0);
        let mut cs = vec![prev];
        for k in 1..n {
            let b = m.bit(r, k);
            prev = m.nary(OpKind::Or, &[prev, b]);
            cs.push(prev);
        }
        let all = m.join(&cs);
        m.out("found", all);
        let found = analyse(&m.ir, m.m, 2).unwrap();
        assert_eq!(found.scans.len(), 1);
        let scan = &found.scans[0];
        assert_eq!(scan.kind, ScanKind::Or);
        assert_eq!(scan.steps.len() as u32, n - 1);
        check_scan(&m, &found, scan);
    }
    for n in 3..=4u32 {
        let mut m = M::new();
        let r = m.input("r", n);
        let mut prev = m.bit(r, 0);
        let mut cs = vec![prev];
        for k in 1..n {
            let b = m.bit(r, k);
            prev = m.nary(OpKind::And, &[prev, b]);
            cs.push(prev);
        }
        let all = m.join(&cs);
        m.out("all_below", all);
        let found = analyse(&m.ir, m.m, 2).unwrap();
        assert_eq!(found.scans.len(), 1);
        assert_eq!(found.scans[0].kind, ScanKind::And);
        check_scan(&m, &found, &found.scans[0]);
    }
}

#[test]
fn a_round_robin_arbiter_has_a_wrap() {
    for n in 2..=4u32 {
        let mut m = M::new();
        let g = m.input("g", n);
        let p = m.input("p", n);
        let cin = m.input("cin", 1);
        let mut prev = cin;
        let mut cs = Vec::new();
        for k in 0..n {
            let (gk, pk) = (m.bit(g, k), m.bit(p, k));
            let a = m.nary(OpKind::And, &[pk, prev]);
            prev = m.nary(OpKind::Or, &[gk, a]);
            cs.push(prev);
        }
        let top = prev;
        let mut ws = Vec::new();
        for k in 0..n {
            let (gk, pk) = (m.bit(g, k), m.bit(p, k));
            let a = m.nary(OpKind::And, &[pk, top]);
            ws.push(m.nary(OpKind::Or, &[gk, a]));
        }
        let (all, wall) = (m.join(&cs), m.join(&ws));
        m.out("c", all);
        m.out("w", wall);
        let (found, scan) = one_scan(&m, n as usize, ScanKind::Gp);
        assert_eq!(scan.wrap.len(), n as usize, "every wrapped carry is found");
        check_scan(&m, &found, &scan);
    }
}

#[test]
fn a_priority_mux_over_wide_data_is_one_group_of_lanes() {
    let (n, w) = (3u32, 2u32);
    let mut m = M::new();
    let s = m.input("s", n);
    let d = m.input("d", n * w);
    let mut prev = m.konst(w, 0);
    for k in 0..n {
        let sk = m.bit(s, k);
        let dk = m.make(OpSpec::Extract {
            a: d,
            low: k * w,
            width: w,
        });
        prev = m.make(OpSpec::Mux {
            sel: sk,
            t: dk,
            f: prev,
        });
    }
    m.out("y", prev);
    let found = analyse(&m.ir, m.m, 2).unwrap();
    assert_eq!(found.scans.len(), w as usize, "one chain per data bit");
    let counts = ScanCounts::of(&found);
    assert_eq!((counts.groups, counts.lanes), (1, w), "{counts:?}");
    for s in &found.scans {
        check_scan(&m, &found, s);
    }
}

#[test]
fn a_chain_that_skips_a_carry_is_shorter() {
    let n = 4;
    let mut m = M::new();
    let g = m.input("g", n);
    let p = m.input("p", n);
    let cin = m.input("cin", 1);
    let mut cs: Vec<ValueId> = Vec::new();
    for k in 0..n {
        // Step 2 reads the carry of step 0, not of step 1.
        let prev = match k {
            0 => cin,
            2 => cs[0],
            _ => cs[k as usize - 1],
        };
        let (gk, pk) = (m.bit(g, k), m.bit(p, k));
        let a = m.nary(OpKind::And, &[pk, prev]);
        cs.push(m.nary(OpKind::Or, &[gk, a]));
    }
    let all = m.join(&cs);
    m.out("c", all);
    assert_eq!(analyse(&m.ir, m.m, 4).unwrap().scans, vec![]);
}

#[test]
fn an_xor_chain_and_a_reduction_are_no_scans() {
    let mut m = M::new();
    let a = m.input("a", 4);
    let mut prev = m.bit(a, 0);
    let mut cs = vec![prev];
    for k in 1..4 {
        let b = m.bit(a, k);
        prev = m.nary(OpKind::Xor, &[prev, b]);
        cs.push(prev);
    }
    let all = m.join(&cs);
    m.out("parity", all);
    assert!(
        analyse(&m.ir, m.m, 2).unwrap().scans.is_empty(),
        "g reads the carry"
    );
    let mut m = M::new();
    let a = m.input("a", 4);
    let bits: Vec<ValueId> = (0..4).map(|k| m.bit(a, k)).collect();
    let all = m.nary(OpKind::And, &bits);
    m.out("all", all);
    assert!(
        analyse(&m.ir, m.m, 2).unwrap().scans.is_empty(),
        "only the last is read"
    );
}

#[test]
fn an_extra_reader_of_an_inner_node_makes_the_chain_unclean() {
    let n = 3;
    let mut m = M::new();
    let g = m.input("g", n);
    let p = m.input("p", n);
    let cin = m.input("cin", 1);
    let mut prev = cin;
    let mut cs = Vec::new();
    let mut inner = None;
    for k in 0..n {
        let (gk, pk) = (m.bit(g, k), m.bit(p, k));
        let a = m.nary(OpKind::And, &[pk, prev]);
        if k == 1 {
            inner = Some(a);
        }
        prev = m.nary(OpKind::Or, &[gk, a]);
        cs.push(prev);
    }
    let all = m.join(&cs);
    m.out("c", all);
    m.out("extra", inner.unwrap());
    let (_, scan) = one_scan(&m, n as usize, ScanKind::Gp);
    assert!(!scan.clean);
}

#[test]
fn the_analysis_changes_nothing_and_counts_marked_ops() {
    let mut m = M::new();
    let x = m.input("x", 4);
    let neg = m.nary(OpKind::Neg, &[x]);
    m.out("y", neg);
    let before = m.ir.clone();
    let found = analyse(&m.ir, m.m, 1).unwrap();
    assert!(m.ir.content_eq(&before));
    assert_eq!(found.patterns.len(), 1);
    assert!(!found.patterns[0].marked);

    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    let tag = t.add_dp_region("r0");
    let _ = t.commit("regions");
    let mut m = M::new();
    let x = m.input("x", 4);
    let neg = m.tagged(
        OpSpec::Nary {
            kind: OpKind::Neg,
            args: &[x],
        },
        tag,
    );
    m.out("y", neg);
    let found = analyse(&m.ir, m.m, 1).unwrap();
    assert!(found.patterns[0].marked);
}

// ---- the prefix-AND and prefix-OR patterns ------------------------------------------------

/// Builds a pattern over `x` (and `c` for the conditional kinds), returns the value.
fn build(m: &mut M, kind: PatternKind, form: u32, w: u32) -> ValueId {
    let x = m.input("x", w);
    let c = m.input("c", 1);
    let one = m.konst(w, 1);
    let ones = m.konst(w, u64::MAX >> (64 - w));
    let neg = |m: &mut M| m.nary(OpKind::Neg, &[x]);
    let dec = |m: &mut M| m.nary(OpKind::Sub, &[x, one]);
    let inc = |m: &mut M| m.nary(OpKind::Add, &[x, one]);
    let y = match kind {
        PatternKind::Neg if form == 0 => neg(m),
        PatternKind::Neg => {
            let nx = m.nary(OpKind::Not, &[x]);
            m.nary(OpKind::Add, &[nx, one])
        }
        PatternKind::Increment => inc(m),
        PatternKind::Decrement => match form {
            0 => dec(m),
            _ => m.nary(OpKind::Add, &[x, ones]),
        },
        PatternKind::CondNegate => match form {
            0 => {
                let n = neg(m);
                m.make(OpSpec::Mux { sel: c, t: n, f: x })
            }
            1 => {
                let n = neg(m);
                m.make(OpSpec::Mux { sel: c, t: x, f: n })
            }
            _ => {
                let r = m.make(OpSpec::Replicate { a: c, count: w });
                let xr = m.nary(OpKind::Xor, &[x, r]);
                m.nary(OpKind::Sub, &[xr, r])
            }
        },
        PatternKind::Abs => {
            let n = neg(m);
            let s = m.bit(x, w - 1);
            m.make(OpSpec::Mux { sel: s, t: n, f: x })
        }
        PatternKind::IsolateLowest => {
            let n = neg(m);
            m.nary(OpKind::And, &[x, n])
        }
        PatternKind::ClearLowest => {
            let d = dec(m);
            m.nary(OpKind::And, &[d, x])
        }
        PatternKind::SetLowestClear => {
            let i = inc(m);
            m.nary(OpKind::Or, &[x, i])
        }
        PatternKind::MaskUpTo => {
            let d = dec(m);
            m.nary(OpKind::Xor, &[x, d])
        }
        PatternKind::MaskBelow => {
            let d = dec(m);
            let nx = m.nary(OpKind::Not, &[x]);
            m.nary(OpKind::And, &[nx, d])
        }
    };
    m.out("y", y);
    y
}

type Form = dyn Fn(PatternKind, u64, bool, u32) -> u64;

/// Whether the pattern found at `y` equals `form` for every input.
fn pattern_matches(m: &M, kind: PatternKind, y: ValueId, w: u32, form: &Form) -> bool {
    let found = analyse(&m.ir, m.m, 1).unwrap();
    let Some(hit) = found
        .patterns
        .iter()
        .find(|p| ValueId::new(m.ir.op_results(p.root).start) == y)
    else {
        panic!("no pattern at the result: {:?}", found.patterns);
    };
    assert_eq!(hit.kind, kind);
    assert_eq!(hit.width, w);
    assert_eq!(found.patterns.len(), 1, "{:?}", found.patterns);
    let mut ok = true;
    m.each(|mask, vals| {
        let x = mask & ((1 << w) - 1);
        let c = if kind == PatternKind::Abs {
            x >> (w - 1) & 1 == 1
        } else {
            (mask >> w & 1 == 1) ^ hit.cond_inverted
        };
        let want = form(kind, x, c, w);
        let got = (0..w).fold(0u64, |a, i| a | u64::from(word_bit(vals, y, i)) << i);
        ok &= want == got;
    });
    ok
}

fn real(k: PatternKind, x: u64, c: bool, w: u32) -> u64 {
    k.prefix_form(x, c, w)
}

#[test]
fn every_pattern_equals_its_prefix_form_at_widths_1_to_4() {
    let forms = |k| match k {
        PatternKind::Neg | PatternKind::Decrement => 2,
        PatternKind::CondNegate => 3,
        _ => 1,
    };
    for kind in PatternKind::ALL {
        for w in 1..=4u32 {
            if kind == PatternKind::Abs && w < 2 {
                continue;
            }
            for form in 0..forms(kind) {
                if w == 1 && kind == PatternKind::Decrement && form == 1 {
                    continue; // x + 1 and x - 1 are one op at one bit
                }
                let mut m = M::new();
                let y = build(&mut m, kind, form, w);
                assert!(
                    pattern_matches(&m, kind, y, w, &real),
                    "{kind:?} form {form} width {w}"
                );
            }
        }
    }
}

#[test]
fn a_wrong_prefix_form_fails_the_check() {
    // An AND prefix for the OR prefix of the negation, and the decrement with the prefix of x.
    let wrong = |k: PatternKind, x: u64, c: bool, w: u32| match k {
        PatternKind::Neg | PatternKind::Decrement => PatternKind::Increment.prefix_form(x, c, w),
        _ => k.prefix_form(x, c, w),
    };
    for kind in [PatternKind::Neg, PatternKind::Decrement] {
        let mut m = M::new();
        let y = build(&mut m, kind, 0, 3);
        assert!(!pattern_matches(&m, kind, y, 3, &wrong), "{kind:?}");
    }
}

#[test]
fn near_misses_are_no_patterns() {
    // x + 2, x & -y, a conditional negate of another value, a plain add.
    let mut m = M::new();
    let x = m.input("x", 4);
    let y = m.input("y", 4);
    let c = m.input("c", 1);
    let two = m.konst(4, 2);
    let plus2 = m.nary(OpKind::Add, &[x, two]);
    let ny = m.nary(OpKind::Neg, &[y]);
    let mixed = m.nary(OpKind::And, &[x, ny]);
    let sel = m.make(OpSpec::Mux {
        sel: c,
        t: ny,
        f: x,
    });
    let sum = m.nary(OpKind::Add, &[x, y]);
    for (n, v) in [("a", plus2), ("b", mixed), ("c", sel), ("d", sum)] {
        m.out(n, v);
    }
    let kinds: Vec<PatternKind> = analyse(&m.ir, m.m, 1)
        .unwrap()
        .patterns
        .iter()
        .map(|p| p.kind)
        .collect();
    assert_eq!(kinds, vec![PatternKind::Neg], "only -y itself");
}

#[test]
fn an_inner_op_with_another_reader_is_shared_and_stays_a_hit() {
    let mut m = M::new();
    let x = m.input("x", 4);
    let neg = m.nary(OpKind::Neg, &[x]);
    let iso = m.nary(OpKind::And, &[x, neg]);
    m.out("iso", iso);
    m.out("neg", neg);
    let found = analyse(&m.ir, m.m, 1).unwrap();
    let kinds: Vec<(PatternKind, bool)> =
        found.patterns.iter().map(|p| (p.kind, p.shared)).collect();
    assert!(
        kinds.contains(&(PatternKind::IsolateLowest, true)),
        "{kinds:?}"
    );
    assert!(kinds.contains(&(PatternKind::Neg, false)), "{kinds:?}");
}
