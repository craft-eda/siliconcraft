//! The bank of cut sets of the driver host (`CutBank`) against the store of the serial loop
//! (`Scratch`) and against a fill of the body as it is: the parallel fill gives the sets of the
//! serial walk, and after edits `refresh` gives the sets a fill of the edited body gives, so a
//! set never names a node an edit removed, and the same decisions follow. Without the refresh the
//! stale sets differ from the fill, so the test can fail.

use sc_bit::BitIr;
use sc_bit::aiger::aig_to_module;
use sc_bit::flat::Serial;
use sc_logic::net::from_aig;
use sc_logic::parity::rewrite_inputs;
use sc_logic::prelude::*;
use sc_logic::rwr::{self, CutBank, RewriteParams, RewriteStats, Scratch};
use sc_logic::window::MffcScratch;
use sc_logic::{BitNet, Faults, Reader};

const P: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: false,
};

pub(super) fn modules() -> Vec<(BitIr, sc_bit::BModuleId)> {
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

fn same_sets<S: Storage>(net: &S, bank: &CutBank, want: &CutBank, what: &str) {
    for id in 0..net.num_ids() {
        if net.is_live(id) && net.cut_gate(id).is_some() {
            assert_eq!(
                bank.get(id).map(|c| c.to_vec()),
                want.get(id).map(|c| c.to_vec()),
                "{what}: the cut sets of node {id}"
            );
        }
    }
}

#[test]
fn the_parallel_fill_gives_the_sets_of_the_serial_walk() {
    for (mut ir, m) in modules() {
        let (net, _) = BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        let bank = CutBank::fill(&net).unwrap();
        let mut serial = Scratch::new(&net);
        for id in 0..net.num_ids() {
            if net.is_live(id) && net.cut_gate(id).is_some() {
                assert_eq!(
                    bank.get(id).map(|c| c.to_vec()),
                    serial.cut_set(&net, id).map(|c| c.to_vec()),
                    "node {id}"
                );
            }
        }
    }
}

/// Edits one root at a time, as the host does a wave of one root: the bank refreshed after the edit
/// equals a fill of the edited body, and decides as that fill does. The bank that is not
/// refreshed differs from the fill after some edit.
#[test]
fn after_edits_the_refreshed_bank_equals_a_fill_of_the_body_and_the_stale_one_does_not() {
    let (mut edits, mut stale_differs) = (0, 0);
    for (mut ir, m) in modules() {
        let (mut net, _) =
            BitNet::open_scratch_with(&mut ir, m, &Serial, Faults::default()).unwrap();
        net.start_reverse_levels();
        let mut bank = CutBank::fill(&net).unwrap();
        // the bank that no edit updates
        let stale = CutBank::fill(&net).unwrap();
        for id in 0..net.num_ids() {
            let mut mffc = MffcScratch::new();
            let Some(c) =
                rwr::evaluate_in(&net, id, P, &bank, &mut mffc, &mut RewriteStats::default())
            else {
                continue;
            };
            let readers: Vec<u32> = net
                .fanouts(id)
                .iter()
                .filter_map(|r| match r {
                    Reader::Gate(g) => Some(g),
                    Reader::Out(_) => None,
                })
                .collect();
            let mark = net.body().touched_mark();
            let before = net.num_ids();
            rwr::apply(&mut net, &c);
            let gone = net.take_unhashed();
            let mut frontier = readers;
            frontier.extend(net.body().touched_since(mark));
            frontier.extend(before..net.num_ids());
            bank.refresh(&net, &gone, &frontier);
            edits += 1;
            let fresh = CutBank::fill(&net).unwrap();
            same_sets(&net, &bank, &fresh, "refreshed");
            // the decisions over the refreshed bank are those over the fill
            let mut m2 = MffcScratch::new();
            for n in 0..net.num_ids() {
                let a =
                    rwr::evaluate_in(&net, n, P, &bank, &mut mffc, &mut RewriteStats::default());
                let b = rwr::evaluate_in(&net, n, P, &fresh, &mut m2, &mut RewriteStats::default());
                assert_eq!(format!("{a:?}"), format!("{b:?}"), "node {n}");
            }
            let differs = (0..net.num_ids()).any(|n| {
                net.is_live(n)
                    && net.cut_gate(n).is_some()
                    && stale.get(n).map(|c| c.to_vec()) != fresh.get(n).map(|c| c.to_vec())
            });
            stale_differs += usize::from(differs);
        }
    }
    assert!(edits > 0, "no edit: the test would pass on nothing");
    assert!(
        stale_differs > 0,
        "the sets never went stale: the test would pass without the refresh"
    );
}
