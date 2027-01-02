//! The merge of a plain `case` whose labels are constants with no x or z bit (IEEE 1800-2023
//! 12.5): no two labels with different values match together, so the hits are exclusive and
//! each variable takes the value of the entry that hits, as one `onehot_mux` over the hits (the
//! choice of its form is left to the passes); every other selection keeps the priority chain.

use std::collections::HashMap;

use super::*;

/// The most `mux` ops on a path from an input to an output of the top module.
fn mux_depth(l: &Lowered) -> usize {
    let ir = &l.ir;
    let mut memo: HashMap<craft_word::OpId, usize> = HashMap::new();
    let mut best = 0;
    for out in ir.ops_of(l.tops[0]) {
        if ir.op_kind(out) != OpKind::Output {
            continue;
        }
        let mut stack = vec![(out, false)];
        while let Some((op, done)) = stack.pop() {
            if memo.contains_key(&op) {
                continue;
            }
            let args: Vec<craft_word::OpId> =
                ir.op_args(op).into_iter().map(|v| ir.value_op(v)).collect();
            if done {
                let below = args.iter().map(|a| memo[a]).max().unwrap_or(0);
                let own = usize::from(ir.op_kind(op) == OpKind::Mux);
                memo.insert(op, below + own);
            } else {
                stack.push((op, true));
                stack.extend(
                    args.into_iter()
                        .filter(|a| !memo.contains_key(a))
                        .map(|a| (a, false)),
                );
            }
        }
        best = best.max(memo[&out]);
    }
    best
}

/// The values 0 to 15 in hex.
const HEX16: [&str; 16] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "a", "b", "c", "d", "e", "f",
];
/// The values 0 to 7 in hex.
const HEX: [&str; 8] = ["0", "1", "2", "3", "4", "5", "6", "7"];

/// A label: width, signed, value in hex.
type Label = (u32, bool, &'static str);

/// `case (s)` over a selector `s` of `sel` (width, signed) with items of `labels`, item `k`
/// giving `y = k + 1`, and a default `y = 15` when `default` is set; `y` has 4 bits.
fn const_case(sel: (u32, bool), items: &[&[Label]], default: bool) -> Exchange {
    let vals: Vec<u32> = (1..=items.len())
        .map(|k| u32::try_from(k).unwrap())
        .collect();
    const_case_with(sel, items, &vals, default)
}

/// [`const_case`] with item `k` giving `y = vals[k]`.
fn const_case_with(sel: (u32, bool), items: &[&[Label]], vals: &[u32], default: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let ts = b.bits(sel.0, sel.1, false);
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let s = m.input("s", ts);
    let y = m.output("y", t4);
    let rs = rd(&mut m, s);
    let mut built: Vec<(Vec<u32>, u32)> = Vec::new();
    for (k, labels) in items.iter().enumerate() {
        let ks: Vec<u32> = labels
            .iter()
            .map(|(w, sg, hex)| {
                let t = m.bits(*w, *sg, false);
                m.konst(t, hex)
            })
            .collect();
        let v = kw(&mut m, 4, &format!("{:x}", vals[k]));
        built.push((ks, asg(&mut m, y, v)));
    }
    let def = if default {
        let v = kw(&mut m, 4, "f");
        Some(asg(&mut m, y, v))
    } else {
        None
    };
    let refs: Vec<(&[u32], u32)> = built.iter().map(|(ks, b)| (ks.as_slice(), *b)).collect();
    let body = stmt_case(&mut m, CaseKind::Case, Check::None, rs, &refs, def);
    m.proc_comb(body);
    m.done();
    b.finish(&[0])
}

/// `v` of `from` bits in `to` bits, sign-extended when `signed`.
fn ext(v: u128, from: u32, to: u32, signed: bool) -> u128 {
    let mask = |w: u32| (1u128 << w) - 1;
    if signed && (v >> (from - 1)) & 1 == 1 {
        (v | (mask(to) & !mask(from))) & mask(to)
    } else {
        v & mask(from)
    }
}

/// What `y` is for selector value `s` by the rule of 12.5: the first item with a label equal
/// to the selector, both in the wider width and sign-extended only when both are signed.
fn reference(sel: (u32, bool), items: &[&[Label]], default: bool, s: u128) -> Option<u128> {
    for (k, labels) in items.iter().enumerate() {
        for (w, sg, hex) in *labels {
            let c = u128::from_str_radix(hex, 16).unwrap();
            let wide = sel.0.max(*w);
            let sgn = sel.1 && *sg;
            if ext(s, sel.0, wide, sgn) == ext(c, *w, wide, sgn) {
                return Some(k as u128 + 1);
            }
        }
    }
    default.then_some(15)
}

/// Lowers a case without a default and checks every selector value against [`reference`]: a
/// selector value that no item matches keeps the old value 9 of the latch that the paths
/// without an assignment make (`RTL0204`), and none is made when the items cover every value.
fn check_held(sel: (u32, bool), items: &[&[Label]], vals: &[u32]) {
    let l = lowered(&const_case_with(sel, items, vals, false));
    assert_clean(&l);
    let latches = storage(&l, OpKind::Latch);
    let mut state = Storage::new();
    for id in &latches {
        state.insert(*id, 9);
    }
    assert_eq!(
        of(&l.diags, &RTL0204).len(),
        latches.len().min(1),
        "{}",
        text(&l)
    );
    for s in 0..(1u128 << sel.0) {
        let hit = items.iter().position(|labels| {
            labels.iter().any(|(w, sg, hex)| {
                let c = u128::from_str_radix(hex, 16).unwrap();
                let wide = sel.0.max(*w);
                let sgn = sel.1 && *sg;
                ext(s, sel.0, wide, sgn) == ext(c, *w, wide, sgn)
            })
        });
        let (out, _) = run_state(&l, &[("s", s)], &state);
        match hit {
            Some(k) => assert_eq!(out["y"], u128::from(vals[k]), "s={s}\n{}", text(&l)),
            None => assert_eq!(out["y"], 9, "s={s}: no item matches\n{}", text(&l)),
        }
    }
}

/// Lowers the case and checks every selector value against [`reference`].
fn check_all(sel: (u32, bool), items: &[&[Label]], default: bool) -> Lowered {
    let l = lowered(&const_case(sel, items, default));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for s in 0..(1u128 << sel.0) {
        let want = reference(sel, items, default, s).expect("a value for every selector");
        assert_eq!(run(&l, &[("s", s)])["y"], want, "s={s:#b}\n{}", text(&l));
    }
    l
}

#[test]
fn distinct_constants_merge_as_one_onehot_mux_of_the_hits() {
    // case (s) with eight distinct 4-bit labels and a default: nine entries, one `onehot_mux`
    // whose select is the eight compares and the else, no `and` and no `mux`.
    let items: [&[Label]; 8] = [
        &[(4, false, "7")],
        &[(4, false, "0")],
        &[(4, false, "c")],
        &[(4, false, "3")],
        &[(4, false, "9")],
        &[(4, false, "1")],
        &[(4, false, "e")],
        &[(4, false, "5")],
    ];
    let l = check_all((4, false), &items, true);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    // Items that cover every value of a two-state selector need no default: eight entries.
    let labels: Vec<[Label; 1]> = HEX.iter().map(|h| [(3, false, *h)]).collect();
    let items: Vec<&[Label]> = labels.iter().map(<[Label; 1]>::as_slice).collect();
    let l = check_all((3, false), &items, false);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
}

#[test]
fn entries_with_the_same_value_stay_entries_of_the_onehot_mux() {
    // Eight labels whose items give two values: one `onehot_mux` of eight entries; `canonicalize`
    // joins the equal entries (rule `onehot_same`). With a third value (the default) it is the
    // same op.
    let items: [&[Label]; 8] = [
        &[(3, false, "0")],
        &[(3, false, "1")],
        &[(3, false, "2")],
        &[(3, false, "3")],
        &[(3, false, "4")],
        &[(3, false, "5")],
        &[(3, false, "6")],
        &[(3, false, "7")],
    ];
    let vals = [1, 2, 1, 2, 2, 1, 1, 2];
    let l = lowered(&const_case_with((3, false), &items, &vals, false));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    for s in 0..8u128 {
        assert_eq!(
            run(&l, &[("s", s)])["y"],
            u128::from(vals[s as usize]),
            "s={s}"
        );
    }
    // A default of a third value: the labels 0 to 3 only.
    let l = lowered(&const_case_with((3, false), &items[..4], &vals[..4], true));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    for s in 0..8u128 {
        let want = if s < 4 {
            u128::from(vals[s as usize])
        } else {
            15
        };
        assert_eq!(run(&l, &[("s", s)])["y"], want, "s={s}");
    }
}

#[test]
fn duplicate_labels_keep_the_first_item() {
    // case (s) 1: 1; 2, 1: 2; 1: 3; 3: 4; default: 15. The later labels 1 are dead and make
    // no compare, item 3 has no label left, so four entries remain, with four values.
    let items: [&[Label]; 4] = [
        &[(2, false, "1")],
        &[(2, false, "2"), (2, false, "1")],
        &[(2, false, "1")],
        &[(2, false, "3")],
    ];
    let l = check_all((2, false), &items, true);
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::Icmp), 3, "{}", text(&l));
}

#[test]
fn labels_compare_in_the_wider_width_and_shared_sign() {
    // A signed 2-bit selector. 3'sb111 matches s = -1, and so do the duplicates 2'sb11 and
    // 3'b011 (unsigned: the selector is zero-extended). 3'b111 (unsigned) matches nothing, nor
    // does 3'sb010; 2'b10 and its duplicate 3'sb110 match s = 2'b10.
    let items: [&[Label]; 7] = [
        &[(3, true, "7")],
        &[(2, true, "3")],
        &[(3, false, "3")],
        &[(3, false, "7")],
        &[(2, false, "2")],
        &[(3, true, "6")],
        &[(3, true, "2")],
    ];
    let l = check_all((2, true), &items, true);
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
}

#[test]
fn non_constant_labels_keep_the_priority_chain() {
    // case (1'b1) s[0]: y = a; s[1]: y = b; en: y = c; default: y = d. The labels can match
    // together, so the first that matches wins: a chain of depth 3.
    let ex = comb_module(|m, v| {
        let (a, b, c, d, s, en, y) = (v[0], v[1], v[2], v[3], v[4], v[5], v[6]);
        let one = kw(m, 1, "1");
        let (s0, s1, re) = (bit(m, s, 2, 0), bit(m, s, 2, 1), rd(m, en));
        let (ra, rb, rc, rdd) = (rd(m, a), rd(m, b), rd(m, c), rd(m, d));
        let (ya, yb, yc, yd) = (asg(m, y, ra), asg(m, y, rb), asg(m, y, rc), asg(m, y, rdd));
        stmt_case(
            m,
            CaseKind::Case,
            Check::None,
            one,
            &[(&[s0], ya), (&[s1], yb), (&[re], yc)],
            Some(yd),
        )
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(mux_depth(&l), 3, "{}", text(&l));
    for s in 0..4u128 {
        for en in 0..2u128 {
            let want = if s & 1 == 1 {
                1
            } else if s & 2 == 2 {
                2
            } else if en == 1 {
                4
            } else {
                8
            };
            let ins = [("s", s), ("en", en), ("a", 1), ("b", 2), ("c", 4), ("d", 8)];
            assert_eq!(run(&l, &ins)["y"], want, "s={s} en={en}");
        }
    }
}

#[test]
fn casez_with_overlapping_wildcards_keeps_the_priority_chain() {
    // casez (a) 4'b111?: b; 4'b11??: c; 4'b1???: d; default: a. Every label matches 4'b1111,
    // so the first wins: a chain of depth 3.
    let ex = comb_module(|m, v| {
        let (a, b, c, d, y) = (v[0], v[1], v[2], v[3], v[6]);
        let sel = rd(m, a);
        let t4 = m.bits(4, false, true);
        let ks = [
            m.xconst(t4, "e", "0", "1"),
            m.xconst(t4, "c", "0", "3"),
            m.xconst(t4, "8", "0", "7"),
        ];
        let (rb, rc, rdd, ra) = (rd(m, b), rd(m, c), rd(m, d), rd(m, a));
        let (yb, yc, yd, ya) = (asg(m, y, rb), asg(m, y, rc), asg(m, y, rdd), asg(m, y, ra));
        stmt_case(
            m,
            CaseKind::Casez,
            Check::None,
            sel,
            &[(&ks[0..1], yb), (&ks[1..2], yc), (&ks[2..3], yd)],
            Some(ya),
        )
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    assert_eq!(mux_depth(&l), 3, "{}", text(&l));
    for a in 0..16u128 {
        let want = if a >= 0xe {
            1
        } else if a >= 0xc {
            2
        } else if a >= 0x8 {
            4
        } else {
            a
        };
        let ins = [("a", a), ("b", 1), ("c", 2), ("d", 4)];
        assert_eq!(run(&l, &ins)["y"], want, "a={a:#06b}");
    }
}

#[test]
fn tree_equals_the_chain_on_small_cases() {
    // Every case of up to three items over a 2-bit selector, with the labels drawn from the
    // values 0 to 3 (each item one or two labels, duplicates included), with and without a
    // default, against the rule of 12.5 at every selector value.
    let mut seen = 0;
    for n in 1..=3usize {
        for pick in 0..(16u32.pow(u32::try_from(n).unwrap())) {
            let items: Vec<Vec<Label>> = (0..n)
                .map(|k| {
                    let p = (pick >> (4 * k)) & 15;
                    let (x, y) = ((p & 3) as usize, (p >> 2) as usize);
                    if x == y {
                        vec![(2, false, HEX[x])]
                    } else {
                        vec![(2, false, HEX[x]), (2, false, HEX[y])]
                    }
                })
                .collect();
            let refs: Vec<&[Label]> = items.iter().map(Vec::as_slice).collect();
            check_all((2, false), &refs, true);
            let vals: Vec<u32> = (1..=n).map(|k| u32::try_from(k).unwrap()).collect();
            check_held((2, false), &refs, &vals);
            seen += 1;
        }
    }
    assert_eq!(seen, 16 + 256 + 4096);
}

#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "test indices are small"
)]
fn random_cases_with_few_values_equal_the_rule_at_every_selector_value() {
    // 2 to 9 items over a selector of 2, 3 or 4 bits, labels drawn with repeats, results drawn
    // from three values so that entries share values, with a default and without one (the
    // paths that match nothing keep the old value): the first item with the label wins.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for round in 0..300 {
        let bits = 2 + (round % 3) as u32;
        let n = 2 + (next() % 8) as usize;
        let labels: Vec<[Label; 1]> = (0..n)
            .map(|_| [(bits, false, HEX16[(next() % (1 << bits)) as usize])])
            .collect();
        let vals: Vec<u32> = (0..n).map(|_| 1 + (next() % 3) as u32).collect();
        let items: Vec<&[Label]> = labels.iter().map(<[Label; 1]>::as_slice).collect();
        if round % 2 == 0 {
            check_held((bits, false), &items, &vals);
            continue;
        }
        let l = lowered(&const_case_with((bits, false), &items, &vals, true));
        assert_eq!(l.diags, Vec::new(), "round {round}");
        assert_clean(&l);
        for s in 0..(1u128 << bits) {
            let want = labels
                .iter()
                .position(|lb| u128::from_str_radix(lb[0].2, 16).unwrap() == s)
                .map_or(15, |k| u128::from(vals[k]));
            assert_eq!(
                run(&l, &[("s", s)])["y"],
                want,
                "round {round} s={s}\n{}",
                text(&l)
            );
        }
    }
}

#[test]
fn two_and_three_entries_are_one_onehot_mux_of_their_hits() {
    let a: [Label; 1] = [(2, false, "0")];
    let b: [Label; 1] = [(2, false, "1")];
    // Two entries (one item and the default) with two values: one `onehot_mux`; `canonicalize`
    // makes it a `mux` (rule `onehot_pair`).
    let l = check_all((2, false), &[&a], true);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    // Three entries with three values: one `onehot_mux`.
    let l = check_all((2, false), &[&a, &b], true);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    assert_eq!(count(&l, OpKind::And), 0, "{}", text(&l));
    // Two entries over a one-bit selector that the labels cover: no default, no latch.
    let (z, o): ([Label; 1], [Label; 1]) = ([(1, false, "0")], [(1, false, "1")]);
    let l = check_all((1, false), &[&z, &o], false);
    assert_eq!(count(&l, OpKind::Mux), 0, "{}", text(&l));
    assert_eq!(count(&l, OpKind::OnehotMux), 1, "{}", text(&l));
    // Three entries with a default that does not cover: the paths that match nothing hold.
    check_held((2, false), &[&a, &b], &[1, 2]);
}

#[test]
fn a_variable_assigned_in_only_some_arms_keeps_its_earlier_value_elsewhere() {
    // z = 0; case (s) 0: begin y = 1; z = 5; end 1: y = 2; 2: begin y = 3; z = 6; end 3: y = 4;
    let mut b = ExBuilder::new();
    let (t4, t2) = (b.bits(4, false, false), b.bits(2, false, false));
    let mut m = b.module("t");
    let s = m.input("s", t2);
    let (y, z) = (m.output("y", t4), m.output("z", t4));
    let z0 = kw(&mut m, 4, "0");
    let init = asg(&mut m, z, z0);
    let mut arms = Vec::new();
    for (k, (yv, zv)) in [("1", Some("5")), ("2", None), ("3", Some("6")), ("4", None)]
        .into_iter()
        .enumerate()
    {
        let v = kw(&mut m, 4, yv);
        let mut body = vec![asg(&mut m, y, v)];
        if let Some(zv) = zv {
            let v = kw(&mut m, 4, zv);
            body.push(asg(&mut m, z, v));
        }
        let lab = kw(&mut m, 2, &k.to_string());
        arms.push((lab, m.stmt_block(&body)));
    }
    let sel = rd(&mut m, s);
    let items: Vec<(Vec<u32>, u32)> = arms.iter().map(|(l, b)| (vec![*l], *b)).collect();
    let refs: Vec<(&[u32], u32)> = items.iter().map(|(l, b)| (l.as_slice(), *b)).collect();
    let case = stmt_case(&mut m, CaseKind::Case, Check::None, sel, &refs, None);
    let all = m.stmt_block(&[init, case]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for s in 0..4u128 {
        let out = run(&l, &[("s", s)]);
        assert_eq!(out["y"], s + 1, "s={s}");
        assert_eq!(out["z"], [5, 0, 6, 0][s as usize], "s={s}");
    }
}

#[test]
fn a_break_in_an_arm_leaves_the_loop_on_the_paths_of_that_arm() {
    // y = 0; for (i = 0; i < 4; i++) case (s) 0: y = y + 1; 1: break; 2: y = y + 2; 3: y = y;
    let ex = comb_module(|m, v| {
        let (s, y) = (v[4], v[6]);
        let t4 = m.bits(4, false, false);
        let i = m.var("i", VarKind::Local, t4);
        let z = kw(m, 4, "0");
        let s0 = asg(m, y, z);
        let mut arms = Vec::new();
        for k in 0..4u32 {
            let lab = kw(m, 2, &k.to_string());
            let body = match k {
                1 => m.stmt(Stmt::Break { span: span() }),
                3 => {
                    let ry = rd(m, y);
                    asg(m, y, ry)
                }
                _ => {
                    let (ry, c) = (rd(m, y), kw(m, 4, if k == 0 { "1" } else { "2" }));
                    let sum = m.binary(BinOp::Add, ry, c);
                    asg(m, y, sum)
                }
            };
            arms.push((vec![lab], body));
        }
        let sel = rd(m, s);
        let refs: Vec<(&[u32], u32)> = arms.iter().map(|(l, b)| (l.as_slice(), *b)).collect();
        let case = stmt_case(m, CaseKind::Case, Check::None, sel, &refs, None);
        let lp = for_loop(m, i, 4, "4", case);
        m.stmt_block(&[s0, lp])
    });
    let l = lowered(&ex);
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for (s, want) in [(0u128, 4u128), (1, 0), (2, 8), (3, 0)] {
        assert_eq!(run(&l, &[("s", s)])["y"], want, "s={s}");
    }
}

#[test]
fn a_return_in_an_arm_leaves_the_function_on_the_paths_of_that_arm() {
    // function f(x); g = 1; case (x) 0: return 5; 1: g = 2; 2: g = 3; 3: g = g; endcase
    // f = 6; endfunction; y = f(a); o = g.
    let mut b = ExBuilder::new();
    let t4 = b.bits(4, false, false);
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let (y, o) = (m.output("y", t4), m.output("o", t4));
    let g = m.var("g", VarKind::Variable, t4);
    let x = local_var(&mut m, "x", 4);
    let r = local_var(&mut m, "f", 4);
    let one = kw(&mut m, 4, "1");
    let s1 = asg(&mut m, g, one);
    let mut arms = Vec::new();
    for k in 0..4u32 {
        let lab = kw(&mut m, 4, &k.to_string());
        let body = match k {
            0 => {
                let five = kw(&mut m, 4, "5");
                m.stmt(Stmt::Return {
                    e: Some(five),
                    span: span(),
                })
            }
            3 => {
                let rg = rd(&mut m, g);
                asg(&mut m, g, rg)
            }
            _ => {
                let v = kw(&mut m, 4, &(k + 1).to_string());
                asg(&mut m, g, v)
            }
        };
        arms.push((vec![lab], body));
    }
    let sel = rd(&mut m, x);
    let refs: Vec<(&[u32], u32)> = arms.iter().map(|(l, b)| (l.as_slice(), *b)).collect();
    let case = stmt_case(&mut m, CaseKind::Case, Check::None, sel, &refs, None);
    let six = kw(&mut m, 4, "6");
    let s3 = asg(&mut m, r, six);
    let body = m.stmt_block(&[s1, case, s3]);
    let f = m.sub("f", Some(r), &[(PortDir::In, x)], body);
    let ra = rd(&mut m, a);
    let c = call(&mut m, f, &[ra], 4);
    let sy = asg(&mut m, y, c);
    let rg = rd(&mut m, g);
    let so = asg(&mut m, o, rg);
    let all = m.stmt_block(&[sy, so]);
    m.proc_comb(all);
    m.done();
    let l = lowered(&b.finish(&[0]));
    assert_eq!(l.diags, Vec::new());
    assert_clean(&l);
    for a in 0..16u128 {
        let out = run(&l, &[("a", a)]);
        let (wy, wo) = match a {
            0 => (5, 1),
            1 => (6, 2),
            2 => (6, 3),
            _ => (6, 1),
        };
        assert_eq!((out["y"], out["o"]), (wy, wo), "a={a}");
    }
}
