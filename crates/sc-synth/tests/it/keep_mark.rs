//! The keep mark: `(* keep *)` on a register becomes the keep flag of its instance in the map, and
//! the map removes no register. Why Rust: the map runs on a library set.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_core::id::InstId;
use sc_db::Db;
use sc_db::MasterRef;
use sc_synth::host::{BitText, run_techmap};

// ---- the map -------------------------------------------------------------------------------

const BIT: &str = "sc.bit 1\nmodule \"top\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  \
    %3 = input \"clk\" 0\n  %4 = and %1, %2\n  %5 = dff \"kept\" clk %3 d %4 keep\n  \
    %6 = dff \"dead\" clk %3 d %4\n  %7 = dff \"live\" clk %3 d %1\n  output \"y\" 0 %7\n}\n";

/// The names of the live instances of the netlist in `db`, with their keep flag.
fn instances(db: &Db) -> Vec<(String, bool)> {
    let snap = db.snapshot();
    let d = &snap.design;
    let mut v: Vec<(String, bool)> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| {
            (
                db.name(*d.insts.name.get(i)).to_owned(),
                d.insts.keep_of(InstId::new(i)),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn the_map_writes_the_keep_flag_onto_the_instance_of_a_kept_flop_only() {
    let libs = Arc::new(crate::map::libs().clone());
    let b = BitText::read(BIT, "b").unwrap();
    let made = run_techmap(&b, "bit(techmap)", &libs).unwrap();
    let got = instances(&made.db);
    let flops: Vec<&(String, bool)> = got.iter().filter(|(n, _)| n.ends_with("_reg")).collect();
    assert_eq!(
        flops,
        [
            &("dead_reg".to_owned(), false),
            &("kept_reg".to_owned(), true),
            &("live_reg".to_owned(), false)
        ],
        "{got:?}"
    );
}

/// The map removes no register: the flop that nothing reads and the kept flop both stay, the
/// kept one with the gate it reads (`dce` is where an unread flop goes).
#[test]
fn the_map_keeps_the_unread_flop_the_kept_flop_and_the_gate_of_the_kept_flop() {
    let libs = Arc::new(crate::map::libs().clone());
    let b = BitText::read(BIT, "b").unwrap();
    let made = run_techmap(&b, "bit(techmap)", &libs).unwrap();
    let names: Vec<String> = instances(&made.db).into_iter().map(|x| x.0).collect();
    for flop in ["dead_reg", "kept_reg", "live_reg"] {
        assert!(names.contains(&flop.to_owned()), "{names:?}");
    }
    let snap = made.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let gates = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter(|&i| match *d.insts.master.get(i) {
            MasterRef::LibCell(m) => libs.master(m).seq.is_none(),
            MasterRef::Module(_) => false,
        })
        .count();
    assert_eq!(
        gates, 1,
        "the AND gate that both unkept and kept flops read"
    );
}
