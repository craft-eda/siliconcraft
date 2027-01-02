//! Why this file is Rust: it counts the cells of a mapped netlist by their function class, which
//! no `CHECK` line of a netlist case can do without naming cells.
//!
//! One Booth row of the form `legalize_booth` emits (the selects `one`, `two` and the sign
//! `neg` as inputs, the multiplicand `x` of 8 signed bits, a row of `R = 10` bits: `t = sext(x)
//! ^ neg`, `t2 = concat(t[8:0], neg)`, `row = (one & t) | (two & t2)`) is lowered and mapped.
//! Bit `j` of the row is the AND-OR of `one`, `two`, `t[j]`, `t[j-1]`, bit 0 reads `neg` for
//! `t[-1]`, and bits 8 and 9 read the sign `t[7]` twice: `(one | two) & t[7]`, one node. With the
//! AND-OR cells of sky130 the area cover takes the XNOR for each `t[j]`, an inverter of each
//! select and one OAI22 for each of bits 1 to 7: one cell of the AND-OR class for each row bit
//! that reads two bits of `t`. Bit 0 is an OAI21 and a NAND2 of `two` and `neg` (the OAI22
//! would need `!neg`, one inverter more), and the sign bits one AOI21 of `!one`, `!two`,
//! `!t[7]`. With a library of NAND2, NOR2, XOR2 and the inverter only the map still succeeds,
//! each row bit two levels of NAND2, and the read-back proof of the pass (every run of `techmap`
//! in the host) shows it keeps the function.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Severity;
use craft_core::id::LibCellId;
use craft_db::{LibSet, LoadedLib, MasterRef};
use sc_synth::host::{IrText, WordText, run_techmap, run_text};
use sc_synth::matchlib::delay::AND_OR_22;
use sc_synth::{DontUse, MatchLib};

use super::common::fixture::libs;

/// The row, as the pass writes it for one digit whose selects are signals.
const ROW: &str = "sc.word 1
module \"top\" {
  %0 = input \"x\" : i8
  %1 = input \"one\" : i1
  %2 = input \"two\" : i1
  %3 = input \"neg\" : i1
  %4 = sext %0 : i10
  %5 = replicate %3, 10 : i10
  %6 = xor %4, %5 : i10
  %7 = replicate %1, 10 : i10
  %8 = and %7, %6 : i10
  %9 = replicate %2, 10 : i10
  %10 = extract %6, 0 : i9
  %11 = concat %10, %3 : i10
  %12 = and %9, %11 : i10
  %13 = or %8, %12 : i10
  output \"row\" %13
}
";

/// The class of a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    AndOr22,
    Xor2,
    Other(u8),
}

/// The cells of the netlist of the row mapped with `libs`, counted by class, and the names of
/// the cells of `Other`.
fn mapped(libs: &Arc<LibSet>) -> (BTreeMap<Class, u32>, Vec<String>, String) {
    let text = WordText::read(ROW, "row").unwrap();
    let full = Arc::new(super::common::fixture::libs().clone());
    let IrText::Bit(bit) = run_text(IrText::Word(text), "word(lower)", None, Some(&full)).unwrap()
    else {
        panic!("lower gives a Bit IR");
    };
    let made = run_techmap(&bit, "bit(techmap)", libs).unwrap();
    assert!(
        made.notes.iter().all(|n| n.severity() == Severity::Note),
        "{:?}",
        made.notes
    );
    let ml = MatchLib::new(libs, &DontUse::none()).unwrap();
    let in_class = |c: LibCellId, tt: u64, k: u8| ml.matches(tt, k).iter().any(|m| m.cell == c);
    let snap = made.db.snapshot();
    let d = &snap.design;
    let verilog = sc_io::verilog::write(d).unwrap();
    let mut counts = BTreeMap::new();
    let mut others = Vec::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        let class = if in_class(c, AND_OR_22, 4) {
            Class::AndOr22
        } else if in_class(c, 0b0110, 2) {
            Class::Xor2
        } else {
            let k = ml.cell_function(c).map_or(0, |f| f.0);
            others.push(libs.master(c).name.clone());
            Class::Other(k)
        };
        *counts.entry(class).or_insert(0) += 1;
    }
    (counts, others, verilog)
}

/// With the AND-OR cells of sky130 each row bit that reads two bits of `t` (1 to 7) is one cell
/// of the AND-OR class, each `t[j]` one cell of the XOR class, and the rest is the inverters of
/// the two selects, the NAND2 and OAI21 of bit 0 and the AOI21 of the sign bits.
#[test]
fn each_row_bit_is_one_and_or_cell_beside_the_shared_xor() {
    let libs = Arc::new(libs().clone());
    let (counts, others, v) = mapped(&libs);
    let want: BTreeMap<Class, u32> = [
        (Class::AndOr22, 7),
        (Class::Xor2, 8),
        (Class::Other(1), 2),
        (Class::Other(2), 1),
        (Class::Other(3), 2),
    ]
    .into_iter()
    .collect();
    assert_eq!(counts, want, "{others:?}\n{v}");
}

/// The library of sky130 with every cell but the 2-input NAND, NOR and XOR and the inverter
/// marked `dont_use`: no cell of the AND-OR class.
fn gates_only() -> Arc<LibSet> {
    let keep = [
        "sky130_fd_sc_hd__nand2_1",
        "sky130_fd_sc_hd__nor2_1",
        "sky130_fd_sc_hd__xor2_1",
        "sky130_fd_sc_hd__inv_1",
    ];
    let mut library = (*libs().libs[0].library).clone();
    for m in &mut library.masters {
        m.dont_use = !keep.contains(&m.name.as_str());
    }
    let lib = LoadedLib {
        path: "sky130-gates".to_owned(),
        digest: [0; 32],
        library: Arc::new(library),
    };
    Arc::new(LibSet::from_libraries("tt", vec![lib]).unwrap())
}

/// With no AND-OR cell the row still maps (the map proves the netlist against the Bit IR):
/// each row bit is two levels of NAND2 (`!(!(one & t[j]) & !(two & t[j-1]))`, 8 + 9 + 9 for bits
/// 0 to 7 and the sign), beside the 8 XOR2 of `t`, with no inverter.
#[test]
fn without_an_and_or_cell_the_row_maps_to_two_levels() {
    let libs = gates_only();
    let ml = MatchLib::new(&libs, &DontUse::none()).unwrap();
    assert!(ml.smallest(AND_OR_22, 4).is_none());
    let (counts, others, v) = mapped(&libs);
    let want: BTreeMap<Class, u32> = [(Class::Xor2, 8), (Class::Other(2), 26)]
        .into_iter()
        .collect();
    assert_eq!(counts, want, "{others:?}\n{v}");
    assert!(
        others.iter().all(|n| keep_name(n)),
        "a cell outside the library: {others:?}\n{v}"
    );
}

fn keep_name(n: &str) -> bool {
    ["nand2_1", "nor2_1", "inv_1"]
        .iter()
        .any(|k| n.ends_with(k))
}
