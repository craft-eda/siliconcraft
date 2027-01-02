//! The bank of cut sets of the driver host (`CutBank`) against the store of the serial loop
//! (`Scratch`): the sets it makes before a wave are those of the serial walk, after edits every
//! set it holds that a site reads is the one a fresh walk of the edited body makes, the marks
//! above an edit stay at the edit, and what it holds follows the frontier of the walk, not the
//! body. Each rule has a fault of `BankFaults` that a test fails on.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use super::build::Mod;
use craft_bit::BitIr;
use craft_bit::aiger::aig_to_module;
use craft_bit::flat::Serial;
use craft_logic::cut_bank::BankFaults;
use craft_logic::net::from_aig;
use craft_logic::parity::rewrite_inputs;
use craft_logic::prelude::*;
use craft_logic::rwr::{self, CutBank, RewriteParams, RewriteStats, Scratch};
use craft_logic::window::MffcScratch;
use craft_logic::{BitNet, Faults, Kind, LocalLit};
use std::collections::BTreeMap;

const P: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: false,
};

/// A bank that frees a set as soon as the walk leaves it: the rules of the frontier are tested
/// without the lag of the default.
fn bank_of<S: Storage>(net: &S) -> CutBank {
    let mut bank = CutBank::new(net);
    bank.set_free_lag(0);
    bank
}

pub(super) fn modules() -> Vec<(BitIr, craft_bit::BModuleId)> {
    rewrite_inputs()
        .iter()
        .take(12)
        .filter_map(|(_, a)| {
            let x = from_aig(a).ok()?;
            let mut ir = BitIr::new();
            let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").ok()?;
            Some((ir, m))
        })
        .collect()
}

fn gates<S: Storage>(net: &S) -> Vec<u32> {
    (0..net.num_ids())
        .filter(|&id| net.is_live(id) && net.cut_gate(id).is_some())
        .collect()
}

/// The value of `n` over the assignment of the leaves of a cut.
fn value<S: Storage>(
    net: &S,
    n: u32,
    leaves: &[(u32, bool)],
    memo: &mut BTreeMap<u32, bool>,
) -> bool {
    if let Some(&(_, v)) = leaves.iter().find(|&&(l, _)| l == n) {
        return v;
    }
    if n == 0 {
        return false;
    }
    if let Some(&v) = memo.get(&n) {
        return v;
    }
    let Some((kind, f)) = net.cut_gate(n) else {
        panic!("node {n} is no gate and no leaf of the cut");
    };
    let [a, b] = f.map(|l| value(net, l.node(), leaves, memo) ^ l.is_compl());
    let v = if kind == Kind::And { a & b } else { a ^ b };
    memo.insert(n, v);
    v
}

/// Every cut of the set of `n` whose leaves are alive has the function of `n` over its leaves.
fn assert_sound<S: Storage>(net: &S, bank: &CutBank, n: u32) -> usize {
    let Some(set) = bank.get(n) else { return 0 };
    let mut checked = 0;
    for cut in set
        .iter()
        .filter(|c| c.leaves().iter().all(|&l| net.is_live(l)))
    {
        for row in 0..1u32 << cut.num_leaves() {
            let leaves: Vec<(u32, bool)> = cut
                .leaves()
                .iter()
                .enumerate()
                .map(|(i, &l)| (l, row >> i & 1 == 1))
                .collect();
            let v = value(net, n, &leaves, &mut BTreeMap::new());
            assert_eq!(
                cut.truth() >> row & 1 == 1,
                v,
                "node {n} cut {:?}",
                cut.leaves()
            );
        }
        checked += 1;
    }
    checked
}

#[test]
fn before_any_edit_the_sets_are_those_of_the_serial_walk() {
    for (mut ir, m) in modules() {
        let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        let mut bank = bank_of(&net);
        // the sites of a wave are made, a node of the cone below them too
        let all = gates(&net);
        for wave in all.chunks(7) {
            bank.prepare(&net, wave).unwrap();
            let mut serial = Scratch::new(&net);
            for &id in wave {
                assert_eq!(
                    bank.get(id).map(|c| c.to_vec()),
                    serial.cut_set(&net, id).map(|c| c.to_vec()),
                    "node {id}"
                );
            }
        }
    }
}

/// Edits one root at a time, as the host does a wave of one root. The set of a site is the one a
/// fresh walk of the edited body makes, so every cut of it has the function of the site over live
/// leaves.
#[test]
fn after_edits_every_cut_with_live_leaves_has_the_function_of_its_node() {
    let (mut edits, mut checked) = (0, 0);
    for (mut ir, m) in modules() {
        let (mut net, _) =
            BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        net.start_reverse_levels();
        let mut bank = bank_of(&net);
        for id in 0..net.num_ids() {
            if !net.is_live(id) || net.cut_gate(id).is_none() {
                continue;
            }
            bank.prepare(&net, &[id]).unwrap();
            checked += assert_sound(&net, &bank, id);
            assert_eq!(
                bank.get(id).map(|c| c.to_vec()),
                Scratch::new(&net).cut_set(&net, id).map(|c| c.to_vec()),
                "node {id}"
            );
            let mut mffc = MffcScratch::new();
            let Some(c) =
                rwr::evaluate_in(&net, id, P, &bank, &mut mffc, &mut RewriteStats::default())
            else {
                continue;
            };
            let before = net.num_ids();
            rwr::apply(&mut net, &c);
            let gone = net.take_unhashed();
            let new: Vec<u32> = (before..net.num_ids()).collect();
            bank.note_splice(&net, &gone, &new);
            edits += 1;
        }
    }
    assert!(edits > 0, "no edit: the test would pass on nothing");
    assert!(checked > 0);
}

/// Every set made again has a cause that the counters name: the node held a stale set, an edit
/// had dropped its set, or its set had been freed. Edits one root at a time on every module.
#[test]
fn a_set_made_again_is_counted_under_the_cause_that_lost_it() {
    let (mut again, mut freed_again, mut dropped_again) = (0, 0, 0);
    for (mut ir, m) in modules() {
        let (mut net, _) =
            BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        net.start_reverse_levels();
        let mut bank = bank_of(&net);
        for id in 0..net.num_ids() {
            if !net.is_live(id) || net.cut_gate(id).is_none() {
                continue;
            }
            bank.prepare(&net, &[id]).unwrap();
            let mut mffc = MffcScratch::new();
            let Some(c) =
                rwr::evaluate_in(&net, id, P, &bank, &mut mffc, &mut RewriteStats::default())
            else {
                continue;
            };
            let before = net.num_ids();
            rwr::apply(&mut net, &c);
            let gone = net.take_unhashed();
            let new: Vec<u32> = (before..net.num_ids()).collect();
            bank.note_splice(&net, &gone, &new);
        }
        let st = bank.stats();
        assert_eq!(
            st.made_again,
            st.made_after_free + st.made_after_drop + st.made_stale,
            "every set made again has one cause"
        );
        again += st.made_again;
        freed_again += st.made_after_free;
        dropped_again += st.made_after_drop;
    }
    assert!(again > 0, "no set was made again: the test checks nothing");
    assert!(
        freed_again + dropped_again > 0,
        "no cause besides a stale set was seen"
    );
}

/// `c0 = a & b`, `y = c0 & a` (equal to `c0`), `z = y & c`, then a chain of `LEN` gates over `z`.
const LEN: u32 = 2000;

fn chain() -> (Mod, [LocalLit; 3], LocalLit) {
    let mut m = Mod::new(3 + LEN);
    let (a, b, c) = (m.input(0), m.input(1), m.input(2));
    let c0 = m.and(a, b);
    let y = m.and(c0, a);
    let z = m.and(y, c);
    let mut top = z;
    for k in 0..LEN {
        top = m.and(top, m.input(3 + k));
    }
    m.add_output(top);
    m.add_output(y);
    (m, [c0, y, z], top)
}

/// The edit `y -> c0` rewires `z`; the gates above it are the readers of `z`. Every gate asked for
/// after the edit has the set of a fresh walk of the edited body (the set of the exact bank of a
/// fill), also a gate whose set was held before the edit and one that reads the edit through a node
/// whose set was freed.
type Sets = Vec<Vec<craft_logic::cut::Cut>>;

fn stale_run(faults: BankFaults) -> (Vec<u32>, Sets, Sets) {
    let (m, [c0, y, z], _) = chain();
    let mut net = m.net();
    net.start_reverse_levels();
    let mut bank = bank_of(&net);
    bank.set_faults(faults);
    let all = gates(&net);
    bank.prepare(&net, &all).unwrap();
    // the second gate above z holds its set; the sets below it are freed
    let g2 = all.iter().copied().find(|&g| g > z.node()).unwrap() + 1;
    bank.prepare(&net, &[g2]).unwrap();
    net.replace(y.node(), c0, true);
    let gone = net.take_unhashed();
    bank.note_splice(&net, &gone, &[]);
    let sites = [z.node(), g2 - 1, g2, g2 + 1, g2 + 2];
    bank.prepare(&net, &sites).unwrap();
    let mut serial = Scratch::new(&net);
    let held = sites
        .iter()
        .map(|&n| bank.get(n).unwrap().to_vec())
        .collect();
    let fresh = sites
        .iter()
        .map(|&n| serial.cut_set(&net, n).unwrap().to_vec())
        .collect();
    (sites.to_vec(), held, fresh)
}

#[test]
fn after_an_edit_the_sets_above_it_are_those_of_a_fresh_walk() {
    let (sites, held, fresh) = stale_run(BankFaults::default());
    for (i, n) in sites.iter().enumerate() {
        assert_eq!(held[i], fresh[i], "node {n}");
    }
}

#[test]
fn a_set_above_an_edit_that_is_kept_names_the_dead_node() {
    let (sites, held, fresh) = stale_run(BankFaults {
        keep_stale: true,
        ..BankFaults::default()
    });
    assert_ne!(held, fresh, "the sets above the edit are not made again");
    // g2 (the middle site) keeps the cut over the dead node that its fresh set does not have
    let (_, [_, y, _], _) = chain();
    assert!(
        held[2].iter().any(|c| c.leaves().contains(&y.node())),
        "the kept set of {} names the dead y",
        sites[2]
    );
    assert!(fresh[2].iter().all(|c| !c.leaves().contains(&y.node())));
}

/// An edit marks the nodes above it up to the nodes that were never made: a long chain above an
/// edit costs the sets that are asked for and the stale ones below them, once.
#[test]
fn an_edit_makes_the_stale_sets_below_a_site_once() {
    let (m, [c0, y, _], top) = chain();
    let mut net = m.net();
    net.start_reverse_levels();
    let mut bank = bank_of(&net);
    bank.prepare(&net, &gates(&net)).unwrap();
    net.replace(y.node(), c0, true);
    let gone = net.take_unhashed();
    bank.note_splice(&net, &gone, &[]);
    let made = bank.stats().made;
    bank.prepare(&net, &[top.node()]).unwrap();
    let after = bank.stats().made - made;
    assert!(after <= u64::from(LEN) + 3, "{after} sets made");
    bank.prepare(&net, &[top.node()]).unwrap();
    assert_eq!(
        bank.stats().made - made,
        after,
        "a clean set is not made again"
    );
}

#[test]
fn a_set_of_a_node_an_edit_took_out_of_the_table_is_dropped() {
    let run = |faults| {
        let (m, [c0, y, z], _) = chain();
        let mut net = m.net();
        net.start_reverse_levels();
        let mut bank = bank_of(&net);
        bank.set_faults(faults);
        bank.prepare(&net, &gates(&net)).unwrap();
        net.replace(y.node(), c0, true);
        let gone = net.take_unhashed();
        assert!(gone.contains(&z.node()), "z is rewired");
        bank.note_splice(&net, &gone, &[]);
        bank.prepare(&net, &[z.node()]).unwrap();
        bank.get(z.node()).unwrap().to_vec()
    };
    let fresh = run(BankFaults::default());
    let kept = run(BankFaults {
        keep_gone: true,
        ..BankFaults::default()
    });
    assert_ne!(fresh, kept, "the set of the rewired gate is made again");
    // the set of the rewired gate is what the serial store makes after the same edit
    let (m, [c0, y, z], _) = chain();
    let mut net = m.net();
    net.replace(y.node(), c0, true);
    let mut serial = Scratch::new(&net);
    assert_eq!(
        fresh,
        serial.cut_set(&net, z.node()).unwrap().to_vec(),
        "same cuts as the lazy serial loop"
    );
}

#[test]
fn a_gate_that_an_edit_rewires_is_a_reader_of_its_fanins_without_a_set() {
    let run = |faults| {
        let (m, [c0, y, z], _) = chain();
        let mut net = m.net();
        net.start_reverse_levels();
        let mut bank = bank_of(&net);
        bank.set_faults(faults);
        // every set is made, then the walk is above c0 and the sets below it are freed
        bank.prepare(&net, &gates(&net)).unwrap();
        net.replace(y.node(), c0, true);
        let gone = net.take_unhashed();
        bank.note_splice(&net, &gone, &[]);
        bank.prepare(&net, &[z.node()]).unwrap();
        bank.stats().made_again
    };
    // `z` now reads `c0`, which the readers of before no longer hold: its set is kept for it
    let counted = run(BankFaults::default());
    let not_counted = run(BankFaults {
        readers_not_counted: true,
        ..BankFaults::default()
    });
    assert_eq!(counted, 1, "only the dropped set of z is made again");
    assert!(
        not_counted > counted,
        "c0 was freed under the gate that reads it"
    );
}

#[test]
fn a_site_keeps_its_set_for_its_decision() {
    let run = |faults| {
        let (m, _, top) = chain();
        let net = m.net();
        let mut bank = bank_of(&net);
        bank.set_faults(faults);
        bank.prepare(&net, &[top.node()]).unwrap();
        bank.get(top.node()).is_some()
    };
    assert!(
        run(BankFaults::default()),
        "the top is read by an output only"
    );
    assert!(
        !run(BankFaults {
            free_made_sites: true,
            ..BankFaults::default()
        }),
        "freed at once, the decision finds no set"
    );
}

/// `depth` layers of `width` gates, each reading two of the layer below; the sites are the gates
/// in id order, 16 in a wave, as a walk over the body.
fn layered(width: u32, depth: u32) -> Mod {
    let mut m = Mod::new(width);
    let mut layer: Vec<LocalLit> = (0..width).map(|i| m.input(i)).collect();
    for l in 0..depth {
        let next: Vec<LocalLit> = (0..width as usize)
            .map(|i| {
                let a = layer[i].not_if(l % 2 == 1);
                m.and(a, layer[(i + 1) % width as usize])
            })
            .collect();
        layer = next;
    }
    for &l in &layer {
        m.add_output(l);
    }
    m
}

fn held_peak(width: u32, depth: u32, faults: BankFaults) -> u64 {
    let m = layered(width, depth);
    let net = m.net();
    let mut bank = bank_of(&net);
    bank.set_faults(faults);
    for wave in gates(&net).chunks(16) {
        bank.prepare(&net, wave).unwrap();
    }
    bank.stats().held_peak
}

/// What the bank holds follows the width of the frontier of the walk, not the number of gates:
/// four times the depth holds about the same sets. With no freeing it holds one for each gate.
#[test]
fn the_sets_held_follow_the_frontier_and_not_the_body() {
    let w = 64;
    let (d1, d4) = (
        held_peak(w, 40, BankFaults::default()),
        held_peak(w, 160, BankFaults::default()),
    );
    assert!(d1 <= u64::from(w) * 6, "{d1} sets held for width {w}");
    assert!(
        d4 <= d1 + u64::from(w),
        "{d4} sets at 4 times the depth, {d1} at 1"
    );
    let never = held_peak(
        w,
        160,
        BankFaults {
            never_free: true,
            ..BankFaults::default()
        },
    );
    assert!(
        never > u64::from(w) * 100,
        "{never} sets held when none is freed"
    );
}

/// The layered body walked in waves of 16 with edits between the waves: every few waves a gate
/// ahead of the walk is replaced by an input, which rewires its readers and takes the cone it
/// alone read out of the table. A gate that is counted twice, or counted and then dead, would
/// keep the sets of its fanins for good; the sets held stay within the frontier.
#[test]
fn edits_do_not_pin_the_sets_below_the_walk() {
    let width = 64u32;
    let m = layered(width, 160);
    let mut net = m.net();
    net.start_reverse_levels();
    let mut bank = bank_of(&net);
    let all = gates(&net);
    for (i, wave) in all.chunks(16).enumerate() {
        bank.prepare(&net, wave).unwrap();
        if i % 3 == 0 {
            let ahead = all[(i * 16 + 40 * width as usize / 8).min(all.len() - 1)];
            if net.is_live(ahead) && net.num_fanouts(ahead) > 0 {
                let before = net.num_ids();
                net.replace(ahead, m.input(u32::try_from(i).unwrap() % width), true);
                let gone = net.take_unhashed();
                let new: Vec<u32> = (before..net.num_ids()).collect();
                bank.note_splice(&net, &gone, &new);
            }
        }
    }
    let held = bank.stats().held_peak;
    assert!(
        held <= u64::from(width) * 6,
        "{held} sets held for width {width} with edits"
    );
}

/// The marks of an edit stay at the edit: a chain whose upper part was never made costs the readers
/// of the nodes made, and none above them.
#[test]
fn the_marks_of_an_edit_stop_at_the_nodes_that_were_never_made() {
    let (m, [c0, y, z], top) = chain();
    let mut net = m.net();
    net.start_reverse_levels();
    let mut bank = bank_of(&net);
    // only the gates up to z are made
    let low: Vec<u32> = gates(&net).into_iter().filter(|&g| g <= z.node()).collect();
    bank.prepare(&net, &low).unwrap();
    net.replace(y.node(), c0, true);
    let gone = net.take_unhashed();
    bank.note_splice(&net, &gone, &[]);
    let s = bank.stats();
    assert!(
        s.marked <= 2 && s.scanned <= 16,
        "{} marked, {} readers looked at under {LEN} gates that were never made",
        s.marked,
        s.scanned
    );
    bank.prepare(&net, &[top.node()]).unwrap();
}

/// A set that no reader needs any more stays while it is within the lag of the walk, and is
/// freed when the walk is further on: none with the whole body in the lag, some with a short
/// lag, more with none.
#[test]
fn a_set_within_the_lag_of_the_walk_is_not_freed() {
    let freed_with = |lag: u32| {
        let m = layered(40, 40);
        let net = m.net();
        let mut bank = CutBank::new(&net);
        bank.set_free_lag(lag);
        for wave in gates(&net).chunks(16) {
            bank.prepare(&net, wave).unwrap();
        }
        bank.stats().freed
    };
    let (none, short, all) = (freed_with(0), freed_with(200), freed_with(u32::MAX));
    assert!(none > 0, "with no lag the sets behind the walk are freed");
    assert!(
        0 < short && short < none,
        "a lag of 200 frees some and holds some: {short} of {none}"
    );
    assert_eq!(all, 0, "with the whole body in the lag none is freed");
}

/// A set made for a node whose set was freed counts as made after a free; one made after an edit
/// dropped the node's set counts as made after a drop, and not the other way round.
#[test]
fn a_set_made_again_is_counted_as_after_a_free_or_after_a_drop() {
    let (m, [_, _, _], top) = chain();
    let net = m.net();
    let mut bank = bank_of(&net);
    bank.prepare(&net, &gates(&net)).unwrap();
    // the walk moves on: the sets of the nodes behind it that every reader holds are freed
    bank.prepare(&net, &[top.node()]).unwrap();
    let freed = bank.stats().freed;
    assert!(freed > 0, "nothing was freed");
    let c0 = gates(&net)[0];
    assert!(bank.get(c0).is_none(), "the set of the first gate is freed");
    bank.prepare(&net, &[c0]).unwrap();
    let st = bank.stats();
    assert_eq!(
        (
            st.made_again,
            st.made_after_free,
            st.made_after_drop,
            st.made_stale
        ),
        (1, 1, 0, 0)
    );

    let (m, [c0, y, z], _) = chain();
    let mut net = m.net();
    net.start_reverse_levels();
    let mut bank = bank_of(&net);
    bank.prepare(&net, &gates(&net)).unwrap();
    net.replace(y.node(), c0, true);
    let gone = net.take_unhashed();
    bank.note_splice(&net, &gone, &[]);
    bank.prepare(&net, &[z.node()]).unwrap();
    let st = bank.stats();
    assert_eq!(
        (
            st.made_again,
            st.made_after_free,
            st.made_after_drop,
            st.made_stale
        ),
        (1, 0, 1, 0)
    );
}

/// 32 independent chains of 1 to 32 gates (the last gate of chain `c` is at level `c + 1`) and
/// the last gate of each: the sets of the others are made first, then the sets of the 32 tops in
/// one wave. The tops have 32 different levels but depend on nothing in the wave, so they are one
/// round. Gives the rounds the wave of the tops took and the sets of the tops.
fn rounds_of_the_tops(faults: BankFaults) -> (u64, Vec<Vec<Vec<u32>>>) {
    let mut m = Mod::new(34);
    let mut tops = Vec::new();
    for c in 0..32u32 {
        let mut x = m.input(c);
        for j in 0..=c {
            let b = m.input(32 + j % 2);
            x = m.and(x, b);
        }
        tops.push(x.node());
        m.add_output(x);
    }
    let net = m.net();
    let mut bank = bank_of(&net);
    bank.set_faults(faults);
    let rest: Vec<u32> = gates(&net)
        .into_iter()
        .filter(|g| !tops.contains(g))
        .collect();
    for wave in rest.chunks(64) {
        bank.prepare(&net, wave).unwrap();
    }
    let before = bank.stats();
    bank.prepare(&net, &tops).unwrap();
    let after = bank.stats();
    assert_eq!(
        after.made - before.made,
        32,
        "the sets of the tops are made"
    );
    let sets = tops
        .iter()
        .map(|&t| {
            bank.get(t)
                .unwrap()
                .iter()
                .map(|c| c.leaves().to_vec())
                .collect()
        })
        .collect();
    (after.rounds - before.rounds, sets)
}

#[test]
fn the_sets_of_a_wave_are_made_in_rounds_of_their_own_depth() {
    let (local, local_sets) = rounds_of_the_tops(BankFaults::default());
    assert_eq!(local, 1);
    let global = BankFaults {
        global_rounds: true,
        ..BankFaults::default()
    };
    let (rounds, global_sets) = rounds_of_the_tops(global);
    assert_eq!(rounds, 32, "one round for each level");
    assert_eq!(local_sets, global_sets, "the rounds do not change the sets");
}
