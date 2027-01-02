//! The builder of the pass description.

use craft_api::fact::Fact;
use craft_pass::{CheckKind, InPassRule, IrKind, OutputBy, PassMeta, Units};

#[test]
fn a_new_pass_has_nothing_declared() {
    const M: PassMeta = PassMeta::new("p", "a pass", IrKind::Word);
    assert_eq!(M.name, "p");
    assert_eq!(M.ir, IrKind::Word);
    assert!(M.reads.is_empty() && M.writes.is_empty() && M.knobs.is_empty());
    assert!(M.options.is_empty() && M.codes.is_empty() && M.phases.is_empty());
    assert_eq!(M.units, Units::Whole);
    assert_eq!(M.check_knob(), None);
}

#[test]
fn the_builder_sets_every_field_and_the_check_knob_follows_the_kind() {
    const M: PassMeta = PassMeta::new("p", "a pass", IrKind::Bit)
        .with_parts(&[Fact::Bit, Fact::Library], &[Fact::Bit])
        .with_knobs(&["synth", "sat"])
        .with_options(&[("width", "synth.clock_gating.min_width")])
        .with_codes(&["SYN0001"])
        .with_metrics(&["rounds"])
        .with_phases(&["keys"])
        .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
        .with_after(&["q"])
        .with_units(Units::PerUnit)
        .with_check(CheckKind::Claims {
            in_pass: InPassRule::FailUndecided,
            conflicts: "sat.inproc_conflicts",
        });
    assert_eq!(M.reads, &[Fact::Bit, Fact::Library]);
    assert_eq!(M.writes, &[Fact::Bit]);
    assert_eq!(M.options, &[("width", "synth.clock_gating.min_width")]);
    assert_eq!(M.facts.invalidates, &[Fact::Netlist]);
    assert_eq!(M.after, &["q"]);
    assert_eq!(M.units, Units::PerUnit);
    assert_eq!(M.check_knob(), Some("sat.inproc_conflicts"));
    let sim = M.with_check(CheckKind::Output {
        by: OutputBy::Simulate { patterns: "a.b" },
    });
    assert_eq!(sim.check_knob(), Some("a.b"));
    let prove = M.with_check(CheckKind::Output {
        by: OutputBy::Prove { conflicts: "c.d" },
    });
    assert_eq!(prove.check_knob(), Some("c.d"));
    // A structural check has no pattern count and no budget.
    assert_eq!(M.with_check(CheckKind::Structural).check_knob(), None);
}
