//! The bridge to AIGER.

use crate::systems::*;
use fc_ts::{Init, NameKind, Target, Ts, TsBuilder, replay};
use sc_aiger::{Aig, AigAnd, AigLatch, Format, Reset};

fn roundtrip(ts: &Ts) -> Ts {
    let aig = ts.to_aig().expect("no initial literal");
    let bytes = sc_aiger::write(&aig, Format::Binary).expect("binary order");
    let back = sc_aiger::read(&bytes, "t.aig").expect("reads");
    let (ts2, notes) = Ts::from_aig(&back).expect("converts");
    assert!(notes.is_empty());
    ts2
}

#[test]
fn every_system_survives_the_file() {
    for ts in [
        counter(),
        latch_input(),
        free_bad(),
        no_regs(),
        toggle(),
        fair(),
    ] {
        assert_eq!(roundtrip(&ts), ts);
    }
}

#[test]
fn names_survive_the_file() {
    let mut b = TsBuilder::new(1, 1);
    let (x, r) = (b.input(0), b.reg(0));
    b.set_next(0, x);
    b.safety(r);
    b.assume(!x);
    b.justice(&[r]);
    b.fairness(x);
    for (k, n) in [
        (NameKind::Input, "en"),
        (NameKind::Reg, "state"),
        (NameKind::Safety, "p_bad"),
        (NameKind::Assumption, "a_no_en"),
        (NameKind::Justice, "live"),
        (NameKind::Fairness, "fair"),
    ] {
        b.name(k, 0, n);
    }
    let ts = build(b);
    let back = roundtrip(&ts);
    assert_eq!(back.names.get(NameKind::Reg, 0), Some("state"));
    assert_eq!(back.names.get(NameKind::Safety, 0), Some("p_bad"));
    assert_eq!(back, ts);
}

#[test]
fn an_initial_literal_cannot_be_written() {
    let e = lit_init().to_aig().unwrap_err();
    assert_eq!(e.code().as_str(), "FCT0009");
}

#[test]
fn an_older_file_reads_its_outputs_as_bad_states() {
    // `aag 1 0 1 2 0`: a latch that toggles, outputs l and !l.
    let aig = sc_aiger::read(b"aag 1 0 1 2 0\n2 3\n2\n3\n", "t.aag").expect("reads");
    let (ts, notes) = Ts::from_aig(&aig).expect("converts");
    assert_eq!(ts.safety().len(), 2);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "FCT0006");
    // Bad 0 is `l`: fails at depth 1; bad 1 is `!l`: fails at depth 0.
    assert_eq!(
        replay(&ts, Target::Safety(1), &trace(&[F], &[&[]], None)),
        Ok(())
    );
    assert_eq!(
        replay(&ts, Target::Safety(0), &trace(&[F], &[&[], &[]], None)),
        Ok(())
    );
}

#[test]
fn outputs_are_ignored_when_bad_states_exist() {
    let aig = sc_aiger::read(b"aag 1 0 1 1 0 1\n2 3\n2\n3\n", "t.aag").expect("reads");
    let (ts, notes) = Ts::from_aig(&aig).expect("converts");
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].code().as_str(),
        "FCT0012",
        "the output is dropped, with a note"
    );
    assert_eq!(ts.safety().len(), 1);
    assert_eq!(ts.safety()[0].raw(), 3);
}

#[test]
fn positions_and_reset_follow_the_file() {
    // Two latches, the second uninitialised; gates in reverse dependency order and numbered out of order.
    let aig = Aig {
        max_var: 9,
        inputs: vec![8],
        latches: vec![
            AigLatch {
                lit: 6,
                next: 10,
                reset: Reset::One,
            },
            AigLatch {
                lit: 4,
                next: 2,
                reset: Reset::Uninit,
            },
        ],
        bad: vec![18],
        ands: vec![
            AigAnd {
                lhs: 18,
                rhs0: 16,
                rhs1: 6,
            },
            AigAnd {
                lhs: 16,
                rhs0: 8,
                rhs1: 4,
            },
            AigAnd {
                lhs: 10,
                rhs0: 8,
                rhs1: 6,
            },
        ],
        ..Aig::default()
    };
    // Literal 2 is not defined: must be refused.
    assert_eq!(
        Ts::from_aig(&aig).unwrap_err()[0].code().as_str(),
        "FCT0003"
    );
    let mut aig = aig;
    aig.latches[1].next = 4;
    let (ts, _) = Ts::from_aig(&aig).expect("converts");
    assert_eq!(ts.num_inputs(), 1);
    assert_eq!(ts.reg_inits(), &[Init::One, Init::Free]);
    // Node order: const, input, r0 (lit 6), r1 (lit 4), then ANDs by dependency: 16, 18, 10.
    assert_eq!(
        ts.and_fanins(4).unwrap().map(fc_ts::Lit::raw),
        [6, 2],
        "larger literal first: r1, then the input"
    );
    let bad = ts.safety()[0];
    assert_eq!(bad.node(), 5);
    assert_eq!(ts.and_fanins(5).unwrap()[0].node(), 4);
    // The function is the same as in the file: bad = (x & r1) & r0 with r1 free, r0 = 1.
    assert_eq!(
        replay(&ts, Target::Safety(0), &trace(&[T, T], &[&[T]], None)),
        Ok(())
    );
    assert_eq!(
        replay(&ts, Target::Safety(0), &trace(&[F, T], &[&[T]], None)),
        Err(fc_ts::ReplayError::InitValue { reg: 0 })
    );
    assert_eq!(
        replay(&ts, Target::Safety(0), &trace(&[T, F], &[&[T]], None)),
        Err(fc_ts::ReplayError::NotBad)
    );
}

#[test]
fn outputs_beside_justice_are_dropped_with_a_note() {
    // A latch that toggles, one output, one justice property {latch}; no bad states.
    let aig = sc_aiger::read(b"aag 1 0 1 1 0 0 0 1\n2 3\n2\n1\n2\n", "t.aag").expect("reads");
    let (ts, notes) = Ts::from_aig(&aig).expect("converts");
    assert_eq!(ts.safety().len(), 0, "the output is not a bad state");
    assert_eq!(ts.num_justice(), 1);
    assert_eq!(
        notes.iter().map(|d| d.code().as_str()).collect::<Vec<_>>(),
        ["FCT0012"]
    );
}

#[test]
fn every_reset_form_and_the_positions() {
    // Three latches: reset 0 (no field), reset 1, uninitialised (the literal itself).
    let aig = sc_aiger::read(b"aag 3 0 3 0 0 1\n2 2\n4 4 1\n6 6 6\n2\n", "t.aag").expect("reads");
    let (ts, _) = Ts::from_aig(&aig).expect("converts");
    assert_eq!(ts.reg_inits(), &[Init::Zero, Init::One, Init::Free]);
}
