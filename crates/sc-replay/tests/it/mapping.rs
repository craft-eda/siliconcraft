//! The pairing of flops and ports with the bits of a trace.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    reason = "test code"
)]

use sc_replay::{OtherSeq, TraceBit, map_names};

fn bit(name: &str) -> TraceBit {
    TraceBit {
        name: name.to_owned(),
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
        bit("u.q[0]"),
        bit("u.q[1]"),
        bit("u.q[2]"), // a constant bit, no flop
        bit("u.q[3]"), // a bit with toggles, no flop
        bit("u.cnt_q[0]"),
        bit("u.dup"),
        bit("u.dup"),
        bit("u.s"),
        bit("u.w"),
        bit("clk_i"),
    ];
    let mut m = map_names(&flops, &[], &names(&["clk_i", "x_i"]), &bits);
    // The bits of a register with flops wait for their toggles, in trace order.
    assert_eq!(m.pending, vec![2, 3]);
    assert_eq!((m.bit_constant.n, m.bit_toggles.n), (0, 0));
    m.split_unpaired(&bits, &[0, 9]);
    assert!(m.pending.is_empty());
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
    assert_eq!(m.ports_unmatched.first, vec!["x_i"]);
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

/// Flops that synthesis duplicated (`q_reg` and `q__reg`, both read as `q`) all take the value of
/// the register, and the bit is paired once.
#[test]
fn a_register_that_synthesis_duplicated_gives_its_value_to_every_flop() {
    let flops = names(&["\\u/q_reg", "\\u/q__reg"]);
    let m = map_names(&flops, &[], &[], &[bit("u.q")]);
    assert_eq!((m.matched, m.ambiguous.n), (2, 0));
    assert_eq!(m.pairs, vec![(0, 0), (1, 0)]);
    assert_eq!(m.trace_matched, 1);
    assert_eq!(m.duplicated.n, 2);
    assert_eq!(m.trace_ambiguous.n, 0);
    let d = m.diagnostics();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "RPL0025");
    assert!(
        d[0].message.starts_with("2 flops share a register bit"),
        "{}",
        d[0].message
    );
    assert!(d[0].message.contains("\\u/q_reg"), "{}", d[0].message);
}

/// One diagnostic per class, in the order of the codes, with the count and the first names.
#[test]
fn every_class_of_the_pairing_has_its_code_with_the_count_and_the_first_names() {
    let flops = names(&[
        "\\u/q_reg[0]",      // matched
        "\\u/q_reg[7]",      // register in the trace, bit not (RPL0027)
        "\\u/gone_reg[0]",   // register not in the trace (RPL0029)
        "\\u/weird",         // no register name (RPL0030)
        "\\u/dup_reg",       // two trace bits of the name (RPL0026)
        "\\u/arr_reg[0][0]", // array register that does not fit (RPL0028)
        "\\u/arr_reg[1][1]",
    ]);
    let mut bits = vec![
        bit("u.q[0]"),
        bit("u.q[2]"),     // no flop, constant (RPL0033)
        bit("u.q[3]"),     // no flop, toggles (RPL0034)
        bit("u.cnt_q[0]"), // RPL0035
        bit("u.dup"),
        bit("u.dup"), // RPL0032
        bit("u.w"),   // RPL0036
        bit("p"),
        bit("p"), // two bits of the port name
    ];
    bits.extend(vector("u.arr", 5, true));
    let other = [OtherSeq {
        name: "g".to_owned(),
        kind: "clock gate",
    }];
    let mut m = map_names(&flops, &other, &names(&["p", "x_i"]), &bits);
    // Pending: `u.q[2]`, `u.q[3]` and the five bits of `u.arr`.
    assert_eq!(m.pending.len(), 7);
    m.split_unpaired(&bits, &[0, 4, 0, 0, 0, 0, 0]);
    let d = m.diagnostics();
    let by = |c: &str| {
        d.iter()
            .find(|d| d.code().as_str() == c)
            .unwrap_or_else(|| {
                panic!(
                    "no {c} in {:?}",
                    d.iter().map(|d| d.code().as_str()).collect::<Vec<_>>()
                )
            })
            .message
            .clone()
    };
    assert_eq!(
        by("RPL0026"),
        "1 flops have a register name that more than one trace bit holds and get no pair; the first: \\u/dup_reg"
    );
    assert!(
        by("RPL0027")
            .starts_with("1 flops are of a register that is in the trace without this bit"),
        "{}",
        by("RPL0027")
    );
    assert!(by("RPL0027").ends_with("\\u/q_reg[7]"));
    assert!(
        by("RPL0028").starts_with("2 flops are of an array register"),
        "{}",
        by("RPL0028")
    );
    assert!(by("RPL0029").ends_with("the first: \\u/gone_reg[0]"));
    assert!(by("RPL0030").ends_with("the first: \\u/weird"));
    assert_eq!(
        by("RPL0031"),
        "1 sequential cells are no flop and are not paired: 1 clock gate (g)"
    );
    assert!(
        by("RPL0032").starts_with("4 trace bits"),
        "{}",
        by("RPL0032")
    );
    assert!(
        by("RPL0032").contains("u.dup, u.dup, p, p"),
        "{}",
        by("RPL0032")
    );
    assert!(
        by("RPL0033").starts_with("6 trace bits"),
        "{}",
        by("RPL0033")
    );
    assert!(by("RPL0033").contains("u.q[2]"), "{}", by("RPL0033"));
    assert!(
        by("RPL0034").starts_with("1 trace bits"),
        "{}",
        by("RPL0034")
    );
    assert!(by("RPL0034").ends_with("the first: u.q[3]"));
    assert!(by("RPL0035").ends_with("the first: u.cnt_q[0]"));
    assert!(
        by("RPL0036").starts_with("1 trace bits"),
        "{}",
        by("RPL0036")
    );
    assert!(
        by("RPL0036").ends_with("the first: u.w"),
        "{}",
        by("RPL0036")
    );
    assert!(
        by("RPL0037").starts_with("1 port bits"),
        "{}",
        by("RPL0037")
    );
    assert!(by("RPL0037").ends_with("the first: x_i"));
    // The two trace bits that hold the name `p` pair with no port.
    assert!(by("RPL0038").ends_with("the first: p"), "{}", by("RPL0038"));
    // In the order of the codes.
    let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
    let mut sorted = codes.clone();
    sorted.sort_unstable();
    assert_eq!(codes, sorted);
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
    let mut m = map_names(&flops, &[], &[], &bits);
    m.split_unpaired(&bits, &vec![1; m.pending.len()]);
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
    let notes = m.diagnostics();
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
    let m = map_names(&names(&["\\u/q_reg"]), &[], &[], &[bit("u.q")]);
    assert!(m.diagnostics().is_empty());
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
        assert!(
            m.diagnostics()
                .iter()
                .all(|d| d.code().as_str() != "RPL0001")
        );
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
        bit("g.r.g_rf_flops[10].rf_reg_q[0]"),
        bit("a.imd_val_q[1][33]"),
    ];
    let m = map_names(&flops, &[], &[], &bits);
    assert_eq!((m.matched, m.trace_matched), (2, 2), "{}", m.render());
}
