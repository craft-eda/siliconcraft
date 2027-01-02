//! The walk of the facts of a command over its parts.

use craft_api::fact::{Fact, FactSet, FrameFacts};
use craft_pass::walk;

fn set(f: &[Fact]) -> FactSet {
    f.iter().copied().collect()
}

#[test]
fn a_fact_a_part_provides_is_not_required_by_the_whole() {
    let d = walk(&[
        FrameFacts::new(&[Fact::Rtl], &[Fact::Word], &[]),
        FrameFacts::new(&[Fact::Word], &[], &[]),
        FrameFacts::new(&[Fact::Word], &[], &[]),
    ]);
    assert_eq!(d.requires, set(&[Fact::Rtl]));
    assert_eq!(d.provides, set(&[Fact::Word]));
    assert_eq!(d.invalidates, set(&[]));
}

#[test]
fn a_fact_that_a_later_part_breaks_is_not_provided_and_one_that_it_makes_again_is() {
    let d = walk(&[
        FrameFacts::new(&[], &[Fact::Netlist], &[]),
        FrameFacts::new(&[Fact::Bit], &[], &[Fact::Netlist]),
    ]);
    assert_eq!(d.provides, set(&[]));
    assert_eq!(d.invalidates, set(&[Fact::Netlist]));
    let d = walk(&[
        FrameFacts::new(&[Fact::Bit], &[], &[Fact::Netlist]),
        FrameFacts::new(&[], &[Fact::Netlist], &[]),
    ]);
    assert_eq!(d.provides, set(&[Fact::Netlist]));
    assert_eq!(d.invalidates, set(&[]));
}

#[test]
fn a_fact_needed_twice_is_required_once() {
    let d = walk(&[
        FrameFacts::new(&[Fact::Bit], &[], &[]),
        FrameFacts::new(&[Fact::Bit], &[], &[]),
    ]);
    assert_eq!(d.requires, set(&[Fact::Bit]));
}

#[test]
fn no_part_gives_no_fact() {
    let d = walk(&[]);
    assert_eq!(d.requires, set(&[]));
    assert_eq!(d.provides, set(&[]));
    assert_eq!(d.invalidates, set(&[]));
}

#[test]
fn a_fact_required_after_a_part_broke_it_is_unsatisfiable() {
    let d = walk(&[
        FrameFacts::new(&[], &[], &[Fact::Netlist]),
        FrameFacts::new(&[Fact::Netlist], &[], &[]),
    ]);
    assert_eq!(d.unsatisfiable, set(&[Fact::Netlist]));
    // Made again in between, it is satisfiable.
    let d = walk(&[
        FrameFacts::new(&[], &[], &[Fact::Netlist]),
        FrameFacts::new(&[], &[Fact::Netlist], &[]),
        FrameFacts::new(&[Fact::Netlist], &[], &[]),
    ]);
    assert_eq!(d.unsatisfiable, set(&[]));
}
