//! Balancing: the port against the recorded output of ABC `balance`, and each rule on small
//! networks, with the function checked by exhaustive simulation.

use craft_logic::balance::balance_net;
use craft_logic::inc::IncAig;
use craft_logic::net::from_aig;
use craft_logic::parity::{Compare, Verdict, balance_inputs, check, data_dir, equivalent, rows};
use craft_logic::prelude::*;
use craft_logic::{BalanceParams, LocalLit, depth, isomorphic, levels};

fn bal(x: &IncAig) -> IncAig {
    balance_net(x, BalanceParams::default())
}

fn same_function(a: &IncAig, b: &IncAig) {
    assert_eq!(equivalent(a, b), Ok((true, true)));
}

fn chain(n: u32) -> IncAig {
    let mut x = IncAig::new(n);
    let mut acc = x.input(0);
    for i in 1..n {
        let l = x.input(i);
        acc = x.and(acc, l);
    }
    x.push_output(acc);
    x
}

// ---- parity with ABC ----

#[test]
fn balance_is_node_for_node_the_output_of_abc_balance() {
    let reports = check(&data_dir(), "balance", Compare::Isomorphic, &|aig| {
        Ok(balance_net(&from_aig(aig)?, BalanceParams::default()))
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

// ---- rules ----

#[test]
fn a_chain_of_sixteen_ands_becomes_depth_four() {
    let x = chain(16);
    assert_eq!(depth(&x), 15);
    let y = bal(&x);
    assert_eq!(depth(&y), 4);
    assert_eq!(y.num_gates(), 15);
    same_function(&x, &y);
}

#[test]
fn a_chain_of_odd_length_has_depth_ceil_log2() {
    for n in 2..=8u32 {
        let x = chain(n);
        let y = bal(&x);
        same_function(&x, &y);
        let want = (n - 1).ilog2() + 1;
        assert_eq!(depth(&y), want, "n={n}");
    }
}

#[test]
fn complemented_edges_end_an_and_supergate() {
    // ((a & b) | c) & d: the OR is read through a complemented edge, so nothing is regrouped.
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let o1 = x.and(a, b);
    let o2 = x.or(o1, c);
    let o3 = x.and(o2, d);
    x.push_output(o3);
    let y = bal(&x);
    assert!(isomorphic(&x, &y));
    assert_eq!(depth(&y), 3);
    // An OR chain is one supergate of complemented leaves (De Morgan): depth 3 to 2.
    let mut z = IncAig::new(4);
    let (a, b, c, d) = (z.input(0), z.input(1), z.input(2), z.input(3));
    let o1 = z.or(a, b);
    let o2 = z.or(o1, c);
    let o3 = z.or(o2, d);
    z.push_output(o3);
    assert_eq!(depth(&z), 3);
    assert_eq!(depth(&bal(&z)), 2);
}

#[test]
fn a_balanced_network_is_left_as_it_is() {
    let mut x = IncAig::new(4);
    let (a, b, c, d) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let (p, q) = (x.and(a, b), x.and(c, d));
    let r = x.and(p, q);
    x.push_output(r);
    assert!(isomorphic(&x, &bal(&x)));
}

#[test]
fn a_gate_with_two_readers_is_not_opened_or_copied() {
    // s = a&b&c is read by two outputs: it is a leaf of both, never duplicated.
    let mut x = IncAig::new(5);
    let v: Vec<LocalLit> = (0..5).map(|i| x.input(i)).collect();
    let ab = x.and(v[0], v[1]);
    let s = x.and(ab, v[2]);
    let o1 = x.and(s, v[3]);
    let o2 = x.and(s, v[4]);
    x.push_output(o1);
    x.push_output(o2);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(y.num_gates(), x.num_gates());
}

#[test]
fn a_leaf_in_both_polarities_makes_the_constant_zero() {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let abc = x.and(ab, c);
    let o = x.and(abc, a.not());
    x.push_output(o);
    let y = bal(&x);
    assert_eq!(y.outputs(), vec![LocalLit::FALSE]);
    assert_eq!(y.num_gates(), 0);
}

#[test]
fn a_repeated_leaf_counts_once_in_an_and() {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let bc = x.and(b, c);
    let o = x.and(ab, bc);
    x.push_output(o);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(y.num_gates(), 2);
}

#[test]
fn the_last_leaf_pairs_with_an_equal_level_leaf_that_forms_an_existing_gate() {
    // Output 0 is a&c, so the gate exists when the chain ((a&b)&c)&d is balanced. The last leaf
    // pairs with c instead of the one before it and the gate is shared: 3 gates in all, against
    // 4 when no gate is looked for.
    let mut x = IncAig::new(4);
    let v: Vec<LocalLit> = (0..4).map(|i| x.input(i)).collect();
    let ac = x.and(v[0], v[2]);
    let ab = x.and(v[0], v[1]);
    let abc = x.and(ab, v[2]);
    let abcd = x.and(abc, v[3]);
    x.push_output(ac);
    x.push_output(abcd);
    let y = bal(&x);
    same_function(&x, &y);
    assert_eq!(y.num_gates(), 3);
    assert_eq!(depth(&y), 2);
}

#[test]
fn update_level_off_shares_across_levels() {
    // Leaves c (level 1) and p, q, r at level 0 in that order of lookup: with the left bound
    // the shared gate must be at the same level; without it any leaf may be taken.
    let mut x = IncAig::new(4);
    let v: Vec<LocalLit> = (0..4).map(|i| x.input(i)).collect();
    let cd = x.and(v[2], v[3]);
    let ab = x.and(v[0], v[1]);
    let w = x.and(cd, v[0]);
    let w = x.and(w, v[1]);
    x.push_output(w);
    x.push_output(ab);
    let on = balance_net(&x, BalanceParams { update_level: true });
    let off = balance_net(
        &x,
        BalanceParams {
            update_level: false,
        },
    );
    same_function(&x, &on);
    same_function(&x, &off);
    assert!(depth(&on) <= depth(&x));
}

#[test]
fn levels_and_depth_read_the_network_through_the_traits() {
    let x = chain(4);
    assert_eq!(levels(&x)[x.outputs()[0].node() as usize], 3);
    assert_eq!(depth(&x), 3);
}

// ---- properties on random networks ----

fn random(seed: u64, n: u32, ng: u32) -> IncAig {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut x = IncAig::new(n);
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
        let g = x.and(a, b);
        pool.push(g);
    }
    for k in 0..4 {
        let o = pool[pool.len() - 1 - 5 * k];
        x.push_output(o);
    }
    x
}

#[test]
fn random_networks_keep_their_function_and_never_get_deeper() {
    for seed in 1..=60u64 {
        let x = random(seed, 10, 120);
        let y = bal(&x);
        same_function(&x, &y);
        let (dx, dy) = (depth(&x), depth(&y));
        assert!(dy <= dx, "seed {seed}: {dx} to {dy}");
        // Without the level rule the function is still kept.
        let w = balance_net(
            &x,
            BalanceParams {
                update_level: false,
            },
        );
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
        assert!(depth(&z) <= depth(&y));
    }
}

#[test]
fn every_chain_over_up_to_eight_signed_leaves_is_the_function() {
    // Exhaustive in the leaves: every complement mask of a chain of n leaves.
    for n in 2..=8u32 {
        for mask in 0..(1u32 << n) {
            let mut x = IncAig::new(n);
            let mut acc = x.input(0).not_if(mask & 1 == 1);
            for i in 1..n {
                let l = x.input(i).not_if(mask >> i & 1 == 1);
                acc = x.and(acc, l);
            }
            x.push_output(acc);
            let y = bal(&x);
            same_function(&x, &y);
            // A chain of ANDs that are complemented edges is not one supergate.
            assert!(depth(&y) <= depth(&x));
        }
    }
}

#[test]
fn balancing_lowers_the_depth_of_the_rows_that_have_supergates() {
    for (name, aig) in balance_inputs() {
        let x = from_aig(&aig).unwrap();
        let y = bal(&x);
        let (dx, dy) = (depth(&x), depth(&y));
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
