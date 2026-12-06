//! The bank of cut sets of the driver host (`CutBank`) against the store of the serial loop
//! (`Scratch`): the same sets for every gate before an edit, and after the same edits the same
//! sets (the update follows the rule of the serial loop: the sets of nodes out of the table go,
//! the nodes the edit made get theirs, the rest stay), so the same decisions.

use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::parity::rewrite_inputs;
use sc_logic::prelude::*;
use sc_logic::rwr::{self, CutBank, LevelBound, RewriteParams, Scratch};
use sc_logic::window::MffcScratch;

fn nets() -> Vec<IncAig> {
    rewrite_inputs()
        .iter()
        .take(12)
        .filter_map(|(_, a)| {
            let mut n = from_aig(a).ok()?;
            n.cleanup();
            Some(n)
        })
        .collect()
}

const P: RewriteParams = RewriteParams {
    update_level: true,
    use_zeros: false,
};

fn same_sets(net: &IncAig, bank: &CutBank, serial: &mut Scratch, what: &str) {
    for id in 0..net.num_ids() {
        if !net.is_live(id) || net.cut_gate(id).is_none() {
            continue;
        }
        let want = serial.cut_set(net, id).map(<[_]>::to_vec);
        assert_eq!(
            bank.get(id).map(<[_]>::to_vec),
            want,
            "{what}: the cut sets of node {id}"
        );
    }
}

#[test]
fn the_parallel_fill_gives_the_sets_of_the_serial_walk() {
    for net in nets() {
        let bank = CutBank::fill(&net).unwrap();
        same_sets(&net, &bank, &mut Scratch::new(&net), "fill");
    }
}

#[test]
fn after_the_same_edits_the_bank_and_the_serial_store_agree_and_decide_alike() {
    let mut edits = 0;
    for net in nets() {
        let mut host = net.clone();
        let mut ser = net;
        let mut bank = CutBank::fill(&host).unwrap();
        let mut scratch = Scratch::new(&ser);
        // the serial store makes every set before the first edit, as the bank does
        same_sets(&host, &bank, &mut scratch, "start");
        for id in 0..ser.num_ids() {
            let mut m = MffcScratch::new();
            let a = rwr::evaluate_in(&host, id, P, LevelBound::Root, &bank, &mut m);
            let b = rwr::evaluate_bounded(&ser, id, P, LevelBound::Root, &mut scratch);
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "node {id}");
            let (Some(a), Some(b)) = (a, b) else { continue };
            let before = host.num_ids();
            rwr::apply(&mut host, &a);
            let gone = host.take_unhashed();
            bank.after_edit(&host, &gone, before..host.num_ids());
            rwr::apply(&mut ser, &b);
            for gone in ser.take_unhashed() {
                scratch.forget(gone);
            }
            edits += 1;
            same_sets(&host, &bank, &mut scratch, "after an edit");
        }
    }
    assert!(edits > 0, "no edit: the test would pass on nothing");
}
