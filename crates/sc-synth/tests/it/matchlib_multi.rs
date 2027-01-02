//! Cells with several outputs in the usable library: the index of every wiring, the
//! classification of every such cell and the delay of each arc.

#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    reason = "tests; a failed unwrap is the failure, an empty list is asserted as such, a fixture is long"
)]

use std::collections::BTreeSet;

use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{
    ArcKind, FnVar, Function, Master, MasterClass, MasterPin, Nldm, PinDirection, PinUse, Sense,
    TimingArc,
};
use sc_synth::matchlib::delay::{arc_delays_ps, pin_delays_ps};
use sc_synth::matchlib::npn::{self, Transform, mask};
use sc_synth::{DontUse, MatchLib, MultiMatch, MultiReason, Reason};

use super::matchlib::{
    AND2, NAND2, NOR2, OR2, XOR2, built, comb, lib, master, name, names, pin, sky130,
};

const HA_SUM: u64 = 0b0110;
const HA_COUT: u64 = 0b1000;
const FA_SUM: u64 = 0x96;
const FA_COUT: u64 = 0xE8;

/// A combinational cell with `k` inputs `A`, `B`, ... and outputs given by name, the pins of
/// their variables and a table over those variables.
fn multi_vars(name: &str, area: f64, k: u8, outs: &[(&str, &[u16], u64)]) -> Master {
    let mut pins: Vec<MasterPin> = (0..k)
        .map(|i| pin(&char::from(b'A' + i).to_string(), PinDirection::Input, None))
        .collect();
    for (n, vars, bits) in outs {
        pins.push(pin(
            n,
            PinDirection::Output,
            Some(Function::TruthTable {
                vars: vars.iter().map(|v| FnVar::Pin(*v)).collect(),
                bits: *bits,
            }),
        ));
    }
    master(name, area, pins)
}

/// As [`multi_vars`], every output a function of all inputs.
fn multi(name: &str, area: f64, k: u8, outs: &[(&str, u64)]) -> Master {
    let all: Vec<u16> = (0..u16::from(k)).collect();
    let outs: Vec<(&str, &[u16], u64)> =
        outs.iter().map(|(n, b)| (*n, all.as_slice(), *b)).collect();
    multi_vars(name, area, k, &outs)
}

fn ha() -> Master {
    multi("ha_1", 12.0, 2, &[("COUT", HA_COUT), ("SUM", HA_SUM)])
}

fn fa() -> Master {
    multi("fa_1", 20.0, 3, &[("COUT", FA_COUT), ("SUM", FA_SUM)])
}

fn reason_of(libs: &LibSet, cell: &str) -> Option<MultiReason> {
    lib(libs, &DontUse::none())
        .multi_left_out()
        .iter()
        .find(|l| l.name == cell)
        .map(|l| l.reason)
}

/// The value of an output table of a cell under a wiring at leaf row `w`, by the documentation
/// of `MultiMatch` and without `npn`.
fn wired(bits: u64, k: u8, m: &MultiMatch, w: u32) -> u64 {
    let mut idx = 0u32;
    for i in 0..usize::from(k) {
        let v = ((w >> m.perm[i]) & 1) ^ u32::from((m.in_neg >> i) & 1);
        idx |= v << i;
    }
    (bits >> idx) & 1
}

/// The wirings of `tt`, each checked row by row against the cell outputs and the anchor.
fn checked(libs: &LibSet, ml: &MatchLib, tt: u64, k: u8) -> Vec<MultiMatch> {
    let ms = ml.multi_matches(tt, k);
    for m in &ms {
        let cell = ml
            .multi_cells()
            .iter()
            .find(|c| c.cell == m.cell)
            .unwrap_or_else(|| panic!("{} is not indexed", name(libs, m.cell)));
        assert_eq!(m.outputs.len(), cell.outputs.len());
        for (o, c) in m.outputs.iter().zip(&cell.outputs) {
            assert_eq!(o.pin, c.pin);
            for w in 0..(1u32 << k) {
                assert_eq!(
                    (o.table >> w) & 1,
                    wired(c.bits, k, m, w),
                    "{} pin {} row {w}",
                    name(libs, m.cell),
                    o.pin
                );
            }
        }
        let want = if m.out_neg { !tt } else { tt } & mask(k);
        assert_eq!(
            m.outputs[m.queried].table & mask(k),
            want,
            "{}",
            name(libs, m.cell)
        );
    }
    ms
}

fn pin_named(m: &Master, n: &str) -> u16 {
    u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap()
}

#[test]
fn a_half_adder_with_both_inputs_negated_pairs_xor_with_or() {
    let libs = built(vec![ha()]);
    let ml = lib(&libs, &DontUse::none());
    let cell = libs.cell("ha_1").unwrap();
    let c = libs.master(cell);
    let (sum, cout) = (pin_named(c, "SUM"), pin_named(c, "COUT"));
    let idx = |m: &MultiMatch, p: u16| m.outputs.iter().position(|o| o.pin == p).unwrap();
    // COUT (the AND) is the anchor: the lower pin of the two outputs that read both inputs.
    assert_eq!(
        ml.multi_cells()[0].outputs[ml.multi_cells()[0].anchor].pin,
        cout
    );
    // An OR node is the anchor with both inputs and the output negated; its partner is the XOR.
    let ms = checked(&libs, &ml, OR2, 2);
    assert_eq!(
        ms.len(),
        2,
        "the two input orders; the negations are forced"
    );
    for m in &ms {
        assert_eq!(m.in_neg, 0b11);
        assert!(m.out_neg);
        assert_eq!(
            m.phase(idx(m, sum), XOR2),
            Some(false),
            "xor(!a, !b) = a ^ b"
        );
        assert_eq!(
            m.phase(idx(m, cout), OR2),
            Some(true),
            "COUT(!a, !b) = !(a | b)"
        );
        assert_eq!(m.phase(idx(m, cout), NOR2), Some(false));
        assert_eq!(m.phase(idx(m, cout), AND2), None);
    }
    // An AND node: inputs as they are, partner XOR again.
    let ms = checked(&libs, &ml, AND2, 2);
    assert_eq!(ms.len(), 2);
    for m in &ms {
        assert_eq!((m.in_neg, m.out_neg), (0, false));
        assert_eq!(m.phase(idx(m, sum), XOR2), Some(false));
        assert_eq!(m.phase(idx(m, cout), NAND2), Some(true));
    }
    // One input negated (a & !b): the partner is the XNOR of the leaves seen through that wiring.
    let ms = checked(&libs, &ml, 0b0010, 2);
    assert_eq!(
        ms.len(),
        2,
        "negate input 0, or swap the inputs and negate input 1"
    );
    for m in &ms {
        assert_eq!(m.in_neg.count_ones(), 1);
        assert_eq!(m.phase(idx(m, sum), XOR2), Some(true));
    }
    // The XOR is queried through SUM too: 2 input orders, 4 negations.
    let ms = checked(&libs, &ml, XOR2, 2);
    assert_eq!(ms.len(), 8);
    for m in &ms {
        assert_eq!(
            libs.master(cell).pins[usize::from(m.outputs[m.queried].pin)].name,
            "SUM"
        );
    }
    let both = ms.iter().filter(|m| m.in_neg == 0b11).collect::<Vec<_>>();
    assert_eq!(both.len(), 2);
    for m in both {
        assert_eq!(
            m.phase(idx(m, cout), OR2),
            Some(true),
            "COUT(!a, !b) = !(a | b)"
        );
    }
}

#[test]
fn a_full_adder_is_never_a_one_output_cell() {
    let libs = built(vec![fa(), comb("xor3_1", 24.0, 3, FA_SUM)]);
    let ml = lib(&libs, &DontUse::none());
    let fa_id = libs.cell("fa_1").unwrap();
    assert!(!ml.matchable().contains(&fa_id));
    assert!(!ml.comb_cells().any(|c| c == fa_id));
    for tt in [FA_SUM, FA_COUT, !FA_SUM & 0xFF, !FA_COUT & 0xFF] {
        assert!(!names(&libs, &ml.matches(tt, 3)).contains(&"fa_1".to_owned()));
        assert!(!names(&libs, &ml.matches_all(tt, 3)).contains(&"fa_1".to_owned()));
    }
    assert!(ml.multi_cells().iter().any(|c| c.cell == fa_id));
    // The majority is the anchor: with all inputs and the output negated it is the same cell.
    let ms = checked(&libs, &ml, FA_COUT, 3);
    assert!(ms.iter().all(|m| m.cell == fa_id));
    assert_eq!(ms.len(), 12, "6 input orders, plain or all negated");
    assert_eq!(ms[0].k, 3);
    let sum = libs
        .master(fa_id)
        .pins
        .iter()
        .position(|p| p.name == "SUM")
        .unwrap();
    let i = ms[0]
        .outputs
        .iter()
        .position(|o| usize::from(o.pin) == sum)
        .unwrap();
    assert_eq!(ms[0].phase(i, FA_SUM), Some(false));
    // The negated majority is the same class; xor3(!a, !b, !c) is the complement of the sum.
    let neg = ms.iter().find(|m| m.in_neg == 0b111).unwrap();
    assert!(neg.out_neg);
    assert_eq!(neg.phase(i, FA_SUM), Some(true));
    // An XOR3 finds the full adder through SUM, for a sum with no carry partner.
    let ms = checked(&libs, &ml, FA_SUM, 3);
    assert_eq!(ms.len(), 48, "6 input orders, 8 negations");
    assert!(ms.iter().all(|m| m.cell == fa_id));
    let cout = libs
        .master(fa_id)
        .pins
        .iter()
        .position(|p| p.name == "COUT")
        .unwrap();
    let j = ms[0]
        .outputs
        .iter()
        .position(|o| usize::from(o.pin) == cout)
        .unwrap();
    assert_eq!(ms[0].queried, i);
    assert!(
        ms.iter()
            .any(|m| m.in_neg == 0 && m.phase(j, FA_COUT) == Some(false))
    );
    // The one-output XOR3 is not indexed.
    assert!(
        ml.multi_cells()
            .iter()
            .all(|c| libs.master(c.cell).name != "xor3_1")
    );
}

#[test]
fn the_anchor_reads_the_most_inputs_then_the_lowest_pin() {
    // SUM reads A, B and C; COUT reads only A and B.
    let libs = built(vec![multi_vars(
        "x_1",
        10.0,
        3,
        &[
            ("P", &[0, 1], 0b1000),
            ("Q", &[0, 1, 2], FA_SUM),
            ("R", &[0, 1, 2], FA_COUT),
        ],
    )]);
    let ml = lib(&libs, &DontUse::none());
    let c = &ml.multi_cells()[0];
    assert_eq!(c.outputs.len(), 3);
    assert_eq!(
        libs.master(c.cell).pins[usize::from(c.outputs[c.anchor].pin)].name,
        "Q"
    );
    // P is expanded over all three inputs: A & B, whatever C is.
    assert_eq!(c.outputs[0].bits, 0b1000_1000);
    assert!(ml.multi_left_out().is_empty());
    assert!(!checked(&libs, &ml, FA_SUM, 3).is_empty());
}

#[test]
fn every_left_out_cell_has_its_own_reason() {
    let mut block = ha();
    block.name = "block_1".into();
    block.class = MasterClass::Block;
    let mut no_area = ha();
    no_area.name = "noarea_1".into();
    no_area.area_um2 = None;
    let mut no_lib = ha();
    no_lib.name = "nolib_1".into();
    no_lib.has_liberty = false;
    let mut flagged = ha();
    flagged.name = "flag_1".into();
    flagged.dont_use = true;
    let mut tri = ha();
    tri.name = "tri_1".into();
    tri.pins[2].three_state = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b10,
    });
    let mut inout = ha();
    inout.name = "inout_1".into();
    inout.pins.push(pin("ZIO", PinDirection::Inout, None));
    let mut supply = ha();
    supply.name = "supply_1".into();
    let mut vdd = pin("ZVDD", PinDirection::Inout, None);
    vdd.use_ = PinUse::Power;
    supply.pins.push(vdd);
    let mut nofn = ha();
    nofn.name = "nofn_1".into();
    nofn.pins[3].function = None;
    let mut aig_pin = ha();
    aig_pin.name = "outvar_1".into();
    aig_pin.pins[3].function = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(2)],
        bits: 0b10,
    });
    let seven: Vec<u16> = (0..7).collect();
    let wide = multi_vars(
        "wide_1",
        9.0,
        7,
        &[("P", &seven[..6], 1), ("Q", &seven[1..], 2)],
    );
    let tie = multi_vars("tie_1", 3.0, 0, &[("HI", &[], 1), ("LO", &[], 0)]);
    let constant = multi_vars("const_1", 9.0, 2, &[("P", &[0, 1], HA_SUM), ("Q", &[], 1)]);
    let unread = multi_vars(
        "unread_1",
        9.0,
        3,
        &[("P", &[0, 1], HA_SUM), ("Q", &[0, 1], HA_COUT)],
    );
    let misses = multi_vars(
        "misses_1",
        9.0,
        3,
        &[("P", &[0, 1], HA_SUM), ("Q", &[1, 2], HA_COUT)],
    );
    let libs = built(vec![
        ha(),
        block,
        no_area,
        no_lib,
        flagged,
        tri,
        inout,
        supply,
        nofn,
        aig_pin,
        wide,
        tie,
        constant,
        unread,
        misses,
    ]);
    let ml = lib(&libs, &DontUse::none());
    let got: Vec<(String, MultiReason)> = ml
        .multi_left_out()
        .iter()
        .map(|l| (l.name.clone(), l.reason))
        .collect();
    let want = [
        ("block_1", MultiReason::NotCore),
        ("const_1", MultiReason::ConstantOutput),
        ("flag_1", MultiReason::Unusable(Reason::Flag)),
        ("inout_1", MultiReason::SignalInout),
        ("misses_1", MultiReason::AnchorMissesInput),
        ("noarea_1", MultiReason::NoArea),
        ("nofn_1", MultiReason::NoFunction),
        ("nolib_1", MultiReason::NoLiberty),
        ("outvar_1", MultiReason::NoFunction),
        ("tie_1", MultiReason::NoInputs),
        ("tri_1", MultiReason::ThreeState),
        ("unread_1", MultiReason::InputUnread),
        ("wide_1", MultiReason::TooManyInputs),
    ];
    // Ascending by cell ID, which is by name in this library.
    assert_eq!(
        got,
        want.iter()
            .map(|(n, r)| ((*n).to_owned(), *r))
            .collect::<Vec<_>>()
    );
    // The half adder and the cell with a supply pin are indexed.
    let indexed: Vec<_> = ml
        .multi_cells()
        .iter()
        .map(|c| name(&libs, c.cell))
        .collect();
    assert_eq!(indexed, ["ha_1", "supply_1"]);
}

#[test]
fn an_anchor_that_misses_an_input_is_left_out() {
    // P reads A, B and C, Q reads B, C and D: no output reads all four inputs.
    let libs = built(vec![multi_vars(
        "misses_1",
        9.0,
        4,
        &[("P", &[0, 1, 2], FA_SUM), ("Q", &[1, 2, 3], FA_COUT)],
    )]);
    assert_eq!(
        reason_of(&libs, "misses_1"),
        Some(MultiReason::AnchorMissesInput)
    );
}

#[test]
fn a_dont_use_pattern_leaves_a_cell_out_with_the_reason() {
    let libs = built(vec![ha(), fa()]);
    let d = DontUse::new(&["fa_*".to_owned()]).unwrap();
    let ml = lib(&libs, &d);
    assert_eq!(ml.multi_cells().len(), 1);
    assert_eq!(ml.multi_left_out().len(), 1);
    assert_eq!(ml.multi_left_out()[0].name, "fa_1");
    assert_eq!(
        ml.multi_left_out()[0].reason,
        MultiReason::Unusable(Reason::Pattern)
    );
}

/// Every cell of `libs` with two or more output pins is classified once; returns the names of
/// the indexed ones and the left out with reasons.
fn classify_all(libs: &LibSet, d: &DontUse) -> (Vec<String>, Vec<(String, MultiReason)>) {
    let ml = lib(libs, d);
    let outputs = |m: &Master| {
        m.pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .count()
    };
    let want: BTreeSet<LibCellId> = (0..libs.cell_count())
        .map(LibCellId::new)
        .filter(|id| outputs(libs.master(*id)) >= 2)
        .collect();
    let indexed: Vec<LibCellId> = ml.multi_cells().iter().map(|c| c.cell).collect();
    let left: Vec<LibCellId> = ml.multi_left_out().iter().map(|c| c.cell).collect();
    let mut all: Vec<LibCellId> = indexed.iter().chain(&left).copied().collect();
    all.sort();
    assert_eq!(
        all.len(),
        want.len(),
        "a cell is classified twice or not at all"
    );
    assert_eq!(all.into_iter().collect::<BTreeSet<_>>(), want);
    assert!(indexed.windows(2).all(|w| w[0] < w[1]));
    assert!(left.windows(2).all(|w| w[0] < w[1]));
    // None of them is a one-output cell of the classes.
    let matchable = ml.matchable();
    assert!(want.iter().all(|c| !matchable.contains(c)));
    (
        indexed.iter().map(|c| name(libs, *c).to_owned()).collect(),
        ml.multi_left_out()
            .iter()
            .map(|l| (l.name.clone(), l.reason))
            .collect(),
    )
}

#[test]
fn every_multi_output_cell_of_sky130_is_classified() {
    let libs = sky130();
    let (indexed, left) = classify_all(libs, &DontUse::none());
    let p = "sky130_fd_sc_hd__";
    for c in [
        "fa_1", "fa_2", "fa_4", "fah_1", "fahcin_1", "fahcon_1", "ha_1", "ha_2", "ha_4",
    ] {
        assert!(indexed.contains(&format!("{p}{c}")), "{c}");
    }
    assert!(!indexed.is_empty());
    // A flop with Q and Q_N is a cell with two outputs that is not combinational.
    assert!(
        left.iter()
            .any(|(n, r)| n == &format!("{p}dfxbp_1") && *r == MultiReason::Sequential)
    );
    // Only reasons that name something: no cell is left out for a reason the kit does not show.
    let reasons: BTreeSet<String> = left.iter().map(|(_, r)| format!("{r:?}")).collect();
    eprintln!(
        "sky130 indexed {}, left out {}: {reasons:?}",
        indexed.len(),
        left.len()
    );
    for (n, r) in &left {
        assert!(
            matches!(
                r,
                MultiReason::Sequential | MultiReason::Unusable(_) | MultiReason::NoInputs
            ),
            "{n}: {}",
            r.text()
        );
    }
}

#[test]
fn every_multi_output_cell_of_asap7_is_classified() {
    let libs = crate::common::fixture::asap7_libs();
    let (indexed, left) = classify_all(libs, &DontUse::none());
    eprintln!("asap7 indexed {indexed:?}\nleft out {left:?}");
    assert!(indexed.iter().any(|n| n.starts_with("FAx1")));
    assert!(indexed.iter().any(|n| n.starts_with("HAxp5")));
    for (n, r) in &left {
        assert!(
            matches!(
                r,
                MultiReason::Sequential | MultiReason::Unusable(_) | MultiReason::NoInputs
            ),
            "{n}: {}",
            r.text()
        );
    }
}

/// A target equal to the anchor of every indexed cell under a pseudo-random transform finds the
/// cell, with every wiring checked row by row.
fn every_cell_is_found(libs: &LibSet) {
    let ml = lib(libs, &DontUse::none());
    let mut s = 0x1234_5678_9abc_def1u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for c in ml.multi_cells() {
        let k = u8::try_from(c.inputs.len()).unwrap();
        for _ in 0..4 {
            let mut t = Transform::identity();
            for i in (1..usize::from(k)).rev() {
                t.perm
                    .swap(i, usize::try_from(next() % (i as u64 + 1)).unwrap());
            }
            t.in_neg = u8::try_from(next() % (1 << k)).unwrap();
            t.out_neg = next() & 1 == 1;
            let tt = npn::apply(c.outputs[c.anchor].bits, k, &t);
            let ms = checked(libs, &ml, tt, k);
            assert!(
                ms.iter().any(|m| m.cell == c.cell),
                "{} not found",
                name(libs, c.cell)
            );
            assert!(ms.windows(2).all(|w| w[0].area <= w[1].area));
            // Deterministic: the same call gives the same list.
            assert_eq!(ms, ml.multi_matches(tt, k));
        }
    }
}

#[test]
fn every_wiring_of_every_indexed_cell_is_exact() {
    every_cell_is_found(sky130());
    every_cell_is_found(crate::common::fixture::asap7_libs());
}

#[test]
fn sky130_ha_with_both_inputs_negated_pairs_xor_with_or() {
    let libs = sky130();
    let ml = lib(libs, &DontUse::none());
    let id = libs.cell("sky130_fd_sc_hd__ha_1").unwrap();
    let m = libs.master(id);
    let (sum, cout) = (pin_named(m, "SUM"), pin_named(m, "COUT"));
    let ms = checked(libs, &ml, OR2, 2);
    let mine: Vec<_> = ms.iter().filter(|x| x.cell == id).collect();
    assert_eq!(mine.len(), 2);
    for x in mine {
        let at = |p: u16| x.outputs.iter().position(|o| o.pin == p).unwrap();
        assert_eq!(x.in_neg, 0b11);
        assert_eq!(x.phase(at(sum), XOR2), Some(false));
        assert_eq!(x.phase(at(cout), OR2), Some(true));
    }
}

#[test]
fn sky130_fa_is_not_a_one_output_cell() {
    let libs = sky130();
    let ml = lib(libs, &DontUse::none());
    let id = libs.cell("sky130_fd_sc_hd__fa_1").unwrap();
    assert!(!ml.matchable().contains(&id));
    for tt in [FA_SUM, FA_COUT] {
        assert!(!ml.matches(tt, 3).iter().any(|m| m.cell == id));
        assert!(!ml.matches_all(tt, 3).iter().any(|m| m.cell == id));
    }
    let ms = checked(libs, &ml, FA_COUT, 3);
    let m = libs.master(id);
    let sum = pin_named(m, "SUM");
    let plain = ms.iter().find(|x| x.cell == id && x.in_neg == 0).unwrap();
    let i = plain.outputs.iter().position(|o| o.pin == sum).unwrap();
    assert_eq!(plain.phase(i, FA_SUM), Some(false));
}

#[test]
fn the_arcs_are_per_input_and_output_pin_from_the_liberty_data() {
    let libs = sky130();
    let ml = lib(libs, &DontUse::none());
    let id = libs.cell("sky130_fd_sc_hd__fa_1").unwrap();
    let m = libs.master(id);
    let lb = &libs.libs[libs.lib_of(id).0].library;
    let c = ml.multi_cells().iter().find(|c| c.cell == id).unwrap();
    // 3 inputs x 2 outputs, ascending, all finite and positive.
    assert_eq!(c.arcs.len(), 6);
    assert!(
        c.arcs
            .windows(2)
            .all(|w| (w[0].from, w[0].to) < (w[1].from, w[1].to))
    );
    let cout = pin_named(m, "COUT");
    let sum = pin_named(m, "SUM");
    for a in &c.arcs {
        assert!(a.ps.is_finite() && a.ps > 0.0);
        assert!([cout, sum].contains(&a.to));
    }
    // The per-input value of `pin_delays_ps` is the largest over the outputs.
    let per_pin = pin_delays_ps(lb, m, 4.0);
    for pin in ["A", "B", "CIN"] {
        let p = pin_named(m, pin);
        let worst = c
            .arcs
            .iter()
            .filter(|a| a.from == p)
            .map(|a| a.ps)
            .fold(0.0, f64::max);
        assert_eq!(per_pin[usize::from(p)].unwrap().to_bits(), worst.to_bits());
    }
    // The sum and the carry of the cell have different delays from every input.
    for pin in ["A", "B", "CIN"] {
        let p = pin_named(m, pin);
        let at = |o: u16| c.arcs.iter().find(|a| a.from == p && a.to == o).unwrap().ps;
        assert_ne!(at(cout).to_bits(), at(sum).to_bits(), "{pin}");
    }
    assert_eq!(arc_delays_ps(lb, m, 4.0), c.arcs);
    assert!(arc_delays_ps(lb, m, 8.0)[0].ps >= c.arcs[0].ps);
}

#[test]
fn an_arc_without_delay_data_is_absent() {
    let mut cell = ha();
    let libs = {
        // One arc, A -> SUM, with neither a fit nor a table: it has no delay, not 0 ps.
        cell.arcs = vec![TimingArc {
            from: 0,
            to: 3,
            kind: ArcKind::Combinational,
            sense: Sense::Non,
            when: None,
            tables: std::sync::Arc::new(Nldm::default()),
            fit: None,
            sdf: None,
        }];
        built(vec![cell])
    };
    let ml = lib(&libs, &DontUse::none());
    let c = &ml.multi_cells()[0];
    assert_eq!(c.arcs, []);
}

#[test]
fn the_index_is_the_same_on_every_build() {
    let libs = sky130();
    let a = lib(libs, &DontUse::none());
    let b = lib(libs, &DontUse::none());
    assert_eq!(a.multi_cells(), b.multi_cells());
    assert_eq!(a.multi_left_out(), b.multi_left_out());
    for c in a.multi_cells() {
        let k = u8::try_from(c.inputs.len()).unwrap();
        let t = c.outputs[c.anchor].bits;
        assert_eq!(a.multi_matches(t, k), b.multi_matches(t, k));
    }
    assert!(a.multi_matches(0, 0).is_empty());
    assert!(a.multi_matches(1, 7).is_empty());
}
