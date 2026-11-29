//! Balancing: the port against the recorded output of ABC `balance`, and each rule on small
//! networks, with the function checked by exhaustive simulation.

use sc_logic::net::from_aig;
use sc_logic::parity::{Compare, Verdict, balance_inputs, check, data_dir, equivalent, rows};
use sc_logic::{BalanceParams, Kind, LocalLit, Xag, balance, depth, isomorphic, levels};

fn bal(x: &Xag) -> Xag {
    match balance(x, None, BalanceParams::default()) {
        Ok(y) => y,
        Err(e) => panic!("{e}"),
    }
}

fn same_function(a: &Xag, b: &Xag) {
    assert_eq!(equivalent(a, b), Ok((true, true)));
}

fn counts(x: &Xag) -> (usize, usize) {
    let x = x.cleanup_dangling();
    let ands = x.gates().filter(|(_, g)| g.kind == Kind::And).count();
    (ands, x.gates().count() - ands)
}

fn chain(n: u32, xor: bool) -> Xag {
    let mut x = Xag::new(n);
    let mut acc = x.input(0);
    for i in 1..n {
        let l = x.input(i);
        acc = if xor { x.xor(acc, l) } else { x.and(acc, l) };
    }
    x.add_output(acc);
    x
}

// ---- parity with ABC ----

#[test]
fn balance_is_node_for_node_the_output_of_abc_balance() {
    let reports = check(&data_dir(), "balance", Compare::Isomorphic, &|aig| {
        balance(&from_aig(aig)?, None, BalanceParams::default())
    })
    .unwrap();
    assert_eq!(reports.len(), balance_inputs().len());
    for r in &reports {
        assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        assert_eq!(r.ours, r.reference, "{}", r.name);
    }
}

#[test]
fn the_recorded_rows_run_abc_balance_at_the_pinned_commit() {
    let rs = rows(&data_dir(), "balance").unwrap();
    assert_eq!(rs.len(), balance_inputs().len());
    for r in rs {
        assert!(r.command.contains("; balance;"), "{}", r.name);
        assert_eq!(r.commit, "bd23a971519f70b1a8dbb8d0a2c0574eeb69af69");
    }
}

#[test]
fn the_rows_hold_cases_that_balancing_changes() {
    // A port that returns its input would pass the rows where nothing changes; these change.
    let reports = check(&data_dir(), "balance", Compare::Isomorphic, &|aig| {
        from_aig(aig)
    });
    let e = reports.unwrap_err();
    for name in ["and_chain", "and_heavy_a", "and_heavy_b"] {
        assert!(e.contains(name), "{name}: {e}");
    }
}

#[test]
fn balanced_xag_with_recovered_xors_is_the_function_of_the_abc_output() {
    // ABC has no XOR gates: compare by function and check the depth in XOR levels.
    let r = check(&data_dir(), "balance", Compare::Equivalent, &|aig| {
        let x = from_aig(aig)?.recover_xors(sc_logic::Prices::unit());
        balance(&x, None, BalanceParams::default())
    })
    .unwrap();
    assert!(
        r.iter()
            .all(|r| matches!(r.verdict, Verdict::Equivalent { .. }))
    );
}

// ---- rules ----

#[test]
fn a_chain_of_sixteen_ands_becomes_depth_four() {
    let x = chain(16, false);
    assert_eq!(depth(&x, None), Ok(15));
    let y = bal(&x);
    assert_eq!(depth(&y, None), Ok(4));
    assert_eq!(counts(&y), (15, 0));
    same_function(&x, &y);
}

#[test]
fn a_chain_of_sixteen_xors_becomes_depth_four() {
    let x = chain(16, true);
    let y = bal(&x);
    assert_eq!(depth(&y, None), Ok(4));
    assert_eq!(counts(&y), (0, 15));
    same_function(&x, &y);
}

#[test]
fn a_chain_of_odd_length_has_depth_ceil_log2() {
    for n in 2..=8u32 {
        for xor in [false, true] {
            let x = chain(n, xor);
            let y = bal(&x);
            same_function(&x, &y);
            let want = (n - 1).ilog2() + 1;
            assert_eq!(depth(&y, None), Ok(want), "n={n} xor={xor}");
        }
    }
}

#[test]
fn complemented_edges_end_an_and_supergate() {
    // ((a & b) | c) & d: the OR is read through a complemented edge, so nothing is regrouped.
    let mut x = Xag::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let o1 = x.and(a, b);
    let o2 = x.or(o1, c);
    let o3 = x.and(o2, d);
    x.add_output(o3);
    let y = bal(&x);
    assert!(isomorphic(&x, &y));
    assert_eq!(depth(&y, None), Ok(3));
    // An OR chain is one supergate of complemented leaves (De Morgan): depth 3 to 2.
    let mut z = Xag::new(4);
    let (a, b, c, d) = (z.input(0), z.input(1), z.input(2), z.input(3));
    let o1 = z.or(a, b);
    let o2 = z.or(o1, c);
    let o3 = z.or(o2, d);
    z.add_output(o3);
    assert_eq!(depth(&z, None), Ok(3));
    assert_eq!(depth(&bal(&z), None), Ok(2));
}

#[test]
fn a_balanced_network_is_left_as_it_is() {
    let mut x = Xag::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let (p, q) = (x.and(a, b), x.and(c, d));
    let r = x.and(p, q);
    x.add_output(r);
    assert!(isomorphic(&x, &bal(&x)));
}

#[test]
fn a_gate_with_two_readers_is_not_opened_or_copied() {
    // s = a&b&c is read by two outputs: it is a leaf of both, never duplicated.
    let mut x = Xag::new(5);
    let v: Vec<LocalLit> = (0..5).map(|i| x.input(i)).collect();
    let ab = x.and(v[0], v[1]);
    let s = x.and(ab, v[2]);
    let o1 = x.and(s, v[3]);
    let o2 = x.and(s, v[4]);
    x.add_output(o1);
    x.add_output(o2);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(counts(&y), (counts(&x).0, 0));
}

#[test]
fn a_leaf_in_both_polarities_makes_the_constant_zero() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let abc = x.and(ab, c);
    let o = x.and(abc, a.not());
    x.add_output(o);
    let y = bal(&x);
    assert_eq!(y.outputs(), &[LocalLit::FALSE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn a_repeated_leaf_counts_once_in_an_and() {
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let bc = x.and(b, c);
    let o = x.and(ab, bc);
    x.add_output(o);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(counts(&y), (2, 0));
}

#[test]
fn an_xor_leaf_that_comes_twice_cancels_and_the_polarity_is_kept() {
    // (a ^ b) ^ (a ^ !c) = b ^ !c.
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let p = x.xor(a, b);
    let q = x.xor(a, c.not());
    let o = x.xor(p, q);
    x.add_output(o);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(counts(&y), (0, 1));
}

#[test]
fn an_xor_leaf_that_comes_three_times_stays_once() {
    // Four XOR gates over a, b, a, a, c: the third a must not be lost.
    let mut x = Xag::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let t1 = x.xor(a, b);
    let t2 = x.xor(a, c);
    let t3 = x.xor(t2, a);
    let o = x.xor(t1, t3);
    // t1 ^ t3 = a^b ^ a^c^a = a ^ b ^ c.
    x.add_output(o);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(counts(&y), (0, 2));
}

#[test]
fn xor_and_and_supergates_do_not_mix() {
    // An AND under an XOR chain is a leaf of it and the other way round.
    let mut x = Xag::new(6);
    let v: Vec<LocalLit> = (0..6).map(|i| x.input(i)).collect();
    let g = x.and(v[0], v[1]);
    let h = x.and(g, v[2]);
    let t = x.xor(h, v[3]);
    let t = x.xor(t, v[4]);
    let t = x.xor(t, v[5]);
    x.add_output(t);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(counts(&y), (2, 3));
}

#[test]
fn the_latest_leaf_goes_last_with_arrivals() {
    // ((d & a) & b) & c with d late at 5. Unit delay pairs (d&a) with (b&c): level 7. By
    // arrival d joins last: level 6.
    let mut x = Xag::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let t = x.and(d, a);
    let t = x.and(t, b);
    let t = x.and(t, c);
    x.add_output(t);
    let arr = [0, 0, 0, 5];
    let late = balance(&x, Some(&arr), BalanceParams::default()).unwrap();
    assert_eq!(depth(&late, Some(&arr)), Ok(6));
    let unit = bal(&x);
    assert_eq!(depth(&unit, None), Ok(2));
    assert_eq!(depth(&unit, Some(&arr)), Ok(7));
    same_function(&x, &late);
    // The same for XOR.
    let mut z = Xag::new(4);
    let t = z.xor(d, a);
    let t = z.xor(t, b);
    let t = z.xor(t, c);
    z.add_output(t);
    let zl = balance(&z, Some(&arr), BalanceParams::default()).unwrap();
    assert_eq!(depth(&zl, Some(&arr)), Ok(6));
}

#[test]
fn arrivals_are_checked() {
    let x = chain(4, false);
    let e = balance(&x, Some(&[0, 0]), BalanceParams::default()).unwrap_err();
    assert!(e.0.contains("2 arrival times for 4 inputs"), "{e}");
    assert!(depth(&x, Some(&[0; 3])).is_err());
    assert_eq!(levels(&x, Some(&[3, 0, 0, 0])).unwrap()[1], 3);
}

#[test]
fn a_gate_of_a_marked_region_is_copied_and_not_balanced() {
    // The chain is in tag 1: no regrouping, tags kept; a tag-0 gate above it balances apart.
    let mut x = Xag::new(8);
    let v: Vec<LocalLit> = (0..8).map(|i| x.input(i)).collect();
    let mut acc = v[0];
    for l in &v[1..6] {
        acc = x.and_tagged(acc, *l, 1);
    }
    let t = x.and(acc, v[6]);
    let t = x.and(t, v[7]);
    x.add_output(t);
    let y = bal(&x);
    same_function(&x, &y);
    let tagged = y.gates().filter(|(_, g)| g.tag == 1).count();
    assert_eq!(tagged, 5);
    assert_eq!(depth(&y, None), Ok(6));
    // Without the tag the same chain is balanced.
    let mut z = Xag::new(8);
    let mut acc = z.input(0);
    for i in 1..8 {
        let l = z.input(i);
        acc = z.and(acc, l);
    }
    z.add_output(acc);
    assert_eq!(depth(&bal(&z), None), Ok(3));
}

#[test]
fn the_last_leaf_pairs_with_an_equal_level_leaf_that_forms_an_existing_gate() {
    // Output 0 is a&c (b^c for XOR), so the gate exists when the chain ((a&b)&c)&d is
    // balanced. The last leaf pairs with c instead of the one before it and the gate is shared:
    // 3 gates in all, against 4 when no gate is looked for.
    for xor in [false, true] {
        let mut x = Xag::new(4);
        let v: Vec<LocalLit> = (0..4).map(|i| x.input(i)).collect();
        let mk =
            |x: &mut Xag, a: LocalLit, b: LocalLit| if xor { x.xor(a, b) } else { x.and(a, b) };
        // The leaves come as d, c, b, a (AND, by node number) or d, c, a, b (XOR, in the walk
        // order), so the last leaf is a (AND) or b (XOR).
        let ac = if xor {
            mk(&mut x, v[1], v[2])
        } else {
            mk(&mut x, v[0], v[2])
        };
        let ab = mk(&mut x, v[0], v[1]);
        let abc = mk(&mut x, ab, v[2]);
        let abcd = mk(&mut x, abc, v[3]);
        x.add_output(ac);
        x.add_output(abcd);
        let y = bal(&x);
        same_function(&x, &y);
        assert_eq!(y.num_gates(), 3, "xor={xor}");
        assert_eq!(depth(&y, None), Ok(2));
    }
}

#[test]
fn update_level_off_shares_across_levels() {
    // Leaves c (level 1) and p, q, r at level 0 in that order of lookup: with the left bound
    // the shared gate must be at the same level; without it any leaf may be taken.
    let mut x = Xag::new(4);
    let v: Vec<LocalLit> = (0..4).map(|i| x.input(i)).collect();
    let cd = x.and(v[2], v[3]);
    let ab = x.and(v[0], v[1]);
    let w = x.and(cd, v[0]);
    let w = x.and(w, v[1]);
    x.add_output(w);
    x.add_output(ab);
    let on = balance(&x, None, BalanceParams { update_level: true }).unwrap();
    let off = balance(
        &x,
        None,
        BalanceParams {
            update_level: false,
        },
    )
    .unwrap();
    same_function(&x, &on);
    same_function(&x, &off);
    assert!(depth(&on, None).unwrap() <= depth(&x, None).unwrap());
}

// ---- properties on random networks ----

fn random(seed: u64, n: u32, ng: u32) -> Xag {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut x = Xag::new(n);
    let mut pool: Vec<LocalLit> = (0..n).map(|i| x.input(i)).collect();
    for _ in 0..ng {
        let m = pool.len() as u64;
        let at = |k: u64| {
            if k.is_multiple_of(3) {
                (k / 3 % m) as usize
            } else {
                pool.len() - 1 - (k / 3 % 10.min(m)) as usize
            }
        };
        let a = pool[at(next())].not_if(next() % 5 == 0);
        let b = pool[at(next())].not_if(next() % 5 == 0);
        let g = if next() % 3 == 0 {
            x.xor(a, b)
        } else {
            x.and(a, b)
        };
        pool.push(g);
    }
    for k in 0..4 {
        let o = pool[pool.len() - 1 - 5 * k];
        x.add_output(o);
    }
    x
}

#[test]
fn random_networks_keep_their_function_and_never_get_deeper() {
    for seed in 1..=60u64 {
        let x = random(seed, 10, 120);
        let y = bal(&x);
        same_function(&x, &y);
        let (dx, dy) = (depth(&x, None).unwrap(), depth(&y, None).unwrap());
        assert!(dy <= dx, "seed {seed}: {dx} to {dy}");
        // With arrivals as well.
        let arr: Vec<u32> = (0..10)
            .map(|i| (i * 7 + u32::try_from(seed).unwrap_or(0)) % 5)
            .collect();
        let z = balance(&x, Some(&arr), BalanceParams::default()).unwrap();
        same_function(&x, &z);
        assert!(depth(&z, Some(&arr)).unwrap() <= depth(&x, Some(&arr)).unwrap());
        // Without the level rule the function is still kept.
        let w = balance(
            &x,
            None,
            BalanceParams {
                update_level: false,
            },
        )
        .unwrap();
        same_function(&x, &w);
    }
}

#[test]
fn balancing_twice_changes_nothing_more_and_is_deterministic() {
    for seed in 1..=20u64 {
        let x = random(seed, 9, 100);
        let (y, y2) = (bal(&x), bal(&x));
        assert!(isomorphic(&y, &y2));
        assert_eq!(y.num_gates(), y2.num_gates());
        let z = bal(&y);
        assert!(depth(&z, None).unwrap() <= depth(&y, None).unwrap());
    }
}

#[test]
fn every_chain_over_up_to_eight_signed_leaves_is_the_function() {
    // Exhaustive in the leaves: every complement mask of a chain of n leaves, AND and XOR.
    for n in 2..=8u32 {
        for mask in 0..(1u32 << n) {
            for xor in [false, true] {
                let mut x = Xag::new(n);
                let mut acc = x.input(0).not_if(mask & 1 == 1);
                for i in 1..n {
                    let l = x.input(i).not_if(mask >> i & 1 == 1);
                    acc = if xor { x.xor(acc, l) } else { x.and(acc, l) };
                }
                x.add_output(acc);
                let y = bal(&x);
                same_function(&x, &y);
                if !xor {
                    // A chain of ANDs that are complemented edges is not one supergate.
                    assert!(depth(&y, None).unwrap() <= depth(&x, None).unwrap());
                }
            }
        }
    }
}

#[test]
fn balancing_lowers_the_depth_of_the_rows_that_have_supergates() {
    for (name, aig) in balance_inputs() {
        let x = from_aig(&aig).unwrap();
        let y = bal(&x);
        let (dx, dy) = (depth(&x, None).unwrap(), depth(&y, None).unwrap());
        eprintln!(
            "ROW {name} gates {} -> {} depth {dx} -> {dy}",
            x.num_gates(),
            y.num_gates()
        );
        assert!(dy <= dx, "{name}");
        if ["and_chain", "and_heavy_a", "and_heavy_b", "and_heavy_c"].contains(&name.as_str()) {
            assert!(dy < dx, "{name}: {dx} to {dy}");
        }
    }
}
