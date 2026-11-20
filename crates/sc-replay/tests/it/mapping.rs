//! The pairing of flops and ports with the bits of a trace.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use sc_replay::{OtherSeq, TraceBit, map_names};

fn bit(name: &str, toggles: u64) -> TraceBit {
    TraceBit {
        name: name.to_owned(),
        toggles,
        width: 1,
        zero_based: true,
        var: 0,
        position: 0,
    }
}

/// The bits `name[0]` to `name[width-1]` of one variable.
fn vector(name: &str, width: u32, zero_based: bool) -> Vec<TraceBit> {
    (0..width)
        .map(|i| TraceBit {
            name: format!("{name}[{i}]"),
            toggles: 1,
            width,
            zero_based,
            var: 0,
            position: i,
        })
        .collect()
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn every_other_sequential_cell_is_a_class_with_first_names() {
    let other: Vec<OtherSeq> = [
        ("l0", "latch"),
        ("l1", "latch"),
        ("g0", "clock gate"),
        ("n0", "flop with no next-state function"),
    ]
    .iter()
    .map(|(n, k)| OtherSeq {
        name: (*n).to_owned(),
        kind: k,
    })
    .collect();
    let m = map_names(&[], &other, &[], &[]);
    assert_eq!(m.other_seq["latch"].n, 2);
    assert_eq!(m.other_seq["latch"].first, vec!["l0", "l1"]);
    assert_eq!(m.other_seq["clock gate"].first, vec!["g0"]);
    assert_eq!(m.other_seq["flop with no next-state function"].n, 1);
    let text = m.render();
    assert!(
        text.contains("other sequential cells (no flop): 4"),
        "{text}"
    );
    assert!(text.contains("latch: 2\n    first: l0, l1"), "{text}");
}

#[test]
fn flops_pair_by_the_register_rule_and_every_class_is_counted() {
    let flops = names(&[
        "\\u/q_reg[0]",    // matched
        "\\u/q_reg[1]",    // matched
        "\\u/q_reg[7]",    // the register is in the trace, this bit not
        "\\u/gone_reg[0]", // no such register in the trace
        "\\u/weird",       // no register name
        "\\u/dup_reg",     // two trace bits of the name
        "\\u/s_reg",       // scalar, matched to `s`
    ]);
    let bits = vec![
        bit("u.q[0]", 3),
        bit("u.q[1]", 4),
        bit("u.q[2]", 0), // a constant bit, no flop
        bit("u.q[3]", 9), // a bit with toggles, no flop
        bit("u.cnt_q[0]", 1),
        bit("u.dup", 1),
        bit("u.dup", 1),
        bit("u.s", 2),
        bit("u.w", 5),
        bit("clk_i", 0),
    ];
    let m = map_names(&flops, &[], &names(&["clk_i", "x_i"]), &bits);
    assert_eq!(m.flops, 7);
    assert_eq!(m.matched, 3);
    assert_eq!(m.pairs, vec![(0, 0), (1, 1), (6, 7)]);
    assert_eq!(m.bit_absent.first, vec!["\\u/q_reg[7]"]);
    assert_eq!(m.register_absent.n, 1);
    assert_eq!(m.unreadable.n, 1);
    assert_eq!(m.ambiguous.n, 1);
    assert_eq!(m.trace_matched, 3);
    assert_eq!(m.bit_constant.first, vec!["u.q[2]"]);
    assert_eq!(m.bit_toggles.first, vec!["u.q[3]"]);
    // The two bits of the ambiguous name are a class of their own: no merge made them.
    assert_eq!(m.trace_ambiguous.first, vec!["u.dup", "u.dup"]);
    assert_eq!(m.register_named.first, vec!["u.cnt_q[0]"]);
    assert_eq!(m.not_register.first, vec!["u.w", "clk_i"]);
    assert_eq!((m.ports, m.ports_matched), (2, 1));
    assert_eq!(m.port_pairs, vec![(0, 9)]);
    assert_eq!(m.ports_unmatched, vec!["x_i"]);
    // Every flop and every trace bit is in exactly one class.
    assert_eq!(
        m.matched
            + m.packed.n
            + m.ambiguous.n
            + m.bit_absent.n
            + m.array_unfit.n
            + m.register_absent.n
            + m.unreadable.n,
        m.flops
    );
    assert_eq!(
        m.trace_matched
            + m.trace_ambiguous.n
            + m.bit_constant.n
            + m.bit_toggles.n
            + m.register_named.n
            + m.not_register.n,
        m.trace_bits
    );
}

#[test]
fn two_flops_of_one_trace_bit_leave_the_bit_ambiguous() {
    // `q_reg` and `q__reg` (the clash name) both read as `q`.
    let flops = names(&["\\u/q_reg", "\\u/q__reg"]);
    let m = map_names(&flops, &[], &[], &[bit("u.q", 1)]);
    assert_eq!((m.matched, m.ambiguous.n), (0, 2));
    assert_eq!(m.trace_ambiguous.first, vec!["u.q"]);
    assert_eq!(m.bit_toggles.n, 0);
}

/// The flops of an array register of 3 elements of 32 bits, as the routed netlist names them
/// (only the elements and bits that have a flop).
fn array_flops(elements: &[i64], bits: &[i64]) -> Vec<String> {
    let mut v = Vec::new();
    for e in elements {
        for b in bits {
            v.push(format!("\\f/rdata_q_reg[{e}][{b}]"));
        }
    }
    v
}

#[test]
fn an_array_register_pairs_with_its_vector_by_the_packed_array_layout() {
    // `rdata_q_reg[1][5]` is bit 1 * 32 + 5 = 37 of the 96-bit vector.
    let flops = array_flops(&[0, 1, 2], &[0, 5, 31]);
    let bits = vector("f.rdata_q", 96, true);
    let m = map_names(&flops, &[], &[], &bits);
    assert_eq!((m.matched, m.packed.n, m.array_unfit.n), (0, 9, 0));
    assert_eq!(m.packed.first[0], "\\f/rdata_q_reg[0][0]");
    let pair_of = |name: &str| {
        let fi = flops.iter().position(|f| f == name).unwrap();
        let ti = m.pairs.iter().find(|p| p.0 == fi).unwrap().1;
        bits[ti].name.clone()
    };
    assert_eq!(pair_of("\\f/rdata_q_reg[1][5]"), "f.rdata_q[37]");
    assert_eq!(pair_of("\\f/rdata_q_reg[2][31]"), "f.rdata_q[95]");
    assert_eq!(pair_of("\\f/rdata_q_reg[0][0]"), "f.rdata_q[0]");
    assert_eq!(m.trace_matched, 9);
    // The other 87 bits have no flop: counted, none lost.
    assert_eq!(m.bit_toggles.n, 87);
    let text = m.render();
    assert!(
        text.contains("paired by the packed-array layout (element * width + bit): 9"),
        "{text}"
    );
}

#[test]
fn the_layout_assumption_is_a_note_with_the_count_of_flops_it_paired() {
    let flops = array_flops(&[0, 1, 2], &[0, 5, 31]);
    let m = map_names(&flops, &[], &[], &vector("f.rdata_q", 96, true));
    let notes = m.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "RPL0001");
    assert!(
        notes[0].message.starts_with("9 flops of array registers"),
        "{}",
        notes[0].message
    );
    assert!(
        notes[0]
            .message
            .contains("outer range of the RTL array descends"),
        "{}",
        notes[0].message
    );
    // No array register, no note.
    let m = map_names(&names(&["\\u/q_reg"]), &[], &[], &[bit("u.q", 1)]);
    assert!(m.notes().is_empty());
}

#[test]
fn an_array_register_whose_numbers_do_not_fit_stays_unpaired_and_named() {
    let flops = array_flops(&[0, 1, 2], &[0, 5, 31]);
    // 3 * 32 is 96: a vector of 97 bits, of 95 bits, one that is not `[w-1:0]`.
    for (width, zero_based) in [(97, true), (95, true), (96, false)] {
        let m = map_names(&flops, &[], &[], &vector("f.rdata_q", width, zero_based));
        assert_eq!(
            (m.packed.n, m.array_unfit.n, m.pairs.len()),
            (0, 9, 0),
            "{width} {zero_based}"
        );
        assert_eq!(m.array_unfit.first[0], "\\f/rdata_q_reg[0][0]");
        assert!(m.notes().is_empty());
    }
    // Two variables of the name (the widths differ) are no vector.
    let mut bits = vector("f.rdata_q", 96, true);
    bits[0].width = 8;
    let m = map_names(&flops, &[], &[], &bits);
    assert_eq!((m.packed.n, m.array_unfit.n), (0, 9));
}

#[test]
fn a_flop_in_a_generate_scope_and_an_array_pair_with_their_trace_bits() {
    let flops = names(&[
        "\\g.r/g_rf_flops[10].rf_reg_q_reg[0]",
        "\\a/imd_val_q_reg[1][33]",
    ]);
    let bits = vec![
        bit("g.r.g_rf_flops[10].rf_reg_q[0]", 1),
        bit("a.imd_val_q[1][33]", 1),
    ];
    let m = map_names(&flops, &[], &[], &bits);
    assert_eq!((m.matched, m.trace_matched), (2, 2), "{}", m.render());
}
