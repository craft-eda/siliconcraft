//! The strategy commands, the mappings, `name_format` and `set_partial_on_translation`
//! (Task 6a): candidates with their class, `-update` (5.10), the legacy and deprecated options
//! (Annex D), the empty `-instance` name (8.3.4).

use craft_api::diag::Severity;
use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::model::{
    AppliesTo, Boundary, Clamp, Detail, Direction, Endpoint, Granularity, Location, NameFormat,
    PartialOn, Real, Ref, Rule, Sense, Strategy, StrategyKind, Trigger, strategies,
};

use crate::{View, codes, run_in};

fn parsed(text: &str) -> sc_upf::expr::Expr {
    sc_upf::expr::parse_in(text, &sc_upf::Scope::root("top")).unwrap()
}

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u2", "mod_a")],
        &[("", "ff0"), ("u1", "ff1")],
    )
    .port("", "clk", Some(Direction::In))
    .port("u1", "d", Some(Direction::In))
    .port("u1", "q", Some(Direction::Out))
    .net("", "iso_en")
    .net("", "iso_b")
    .net("", "save")
    .net("u1", "state")
    .process("u1", "p_state")
}

/// Two domains, two supply nets and two sets.
const PRE: &str = "create_power_domain PD -elements {u1}; create_power_domain PD2 -elements {u2}; create_supply_net vdd; create_supply_net vss; create_supply_net v2; create_supply_set SS -function {power vdd} -function {ground vss}; create_supply_set SS2 -function {power v2} -function {ground vss};\n";

fn read(text: &str) -> crate::Run {
    run_in(&format!("{PRE}{text}"), &[], design())
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

fn one(text: &str) -> Strategy {
    let run = read(text);
    let mut s = strategies(run.ok().0);
    assert_eq!(s.len(), 1, "{s:#?}");
    s.remove(0)
}

fn iso(s: &Strategy) -> &sc_upf::model::Isolation {
    match &s.detail {
        Detail::Isolation(i) => i,
        d => panic!("{d:?}"),
    }
}

fn ret(s: &Strategy) -> &sc_upf::model::Retention {
    match &s.detail {
        Detail::Retention(r) => r,
        d => panic!("{d:?}"),
    }
}

#[test]
fn strategies_are_kept_as_candidates_with_their_class() {
    let s = one(
        "set_isolation I1 -domain PD -elements {u1/d u1/q[3] u1 u1/ff1/D} -exclude_elements {u1/q} -isolation_supply SS\n",
    );
    let classes: Vec<Granularity> = s.candidates().iter().map(|c| c.class).collect();
    assert_eq!(
        classes,
        [
            Granularity::Whole,
            Granularity::Part,
            Granularity::Instance,
            Granularity::Whole
        ]
    );
    let els = s.elements.as_ref().unwrap();
    assert_eq!(els[0].target.path, p("u1/d"));
    assert_eq!(els[1].target.path, p("u1/q"));
    assert_eq!(els[1].target.part.as_deref(), Some("[3]"));
    assert_eq!(els[3].target.path, p("u1/ff1/D"));
    // 5.7.4.2: an isolation strategy has no transitive class, even for a hierarchical instance.
    assert!(
        !s.candidates()
            .iter()
            .any(|c| c.class == Granularity::Transitive)
    );
    // 5.7.3 d) is the explicit instance, e) the instances included below it: a hierarchical
    // instance gives both candidates, a flip-flop (a leaf cell) only d).
    let r = one("set_retention T -domain PD -elements {u1 u1/ff1} -retention_condition {save}\n");
    let c: Vec<_> = r
        .candidates()
        .iter()
        .map(|c| (c.class, c.element.unwrap().target.path.clone()))
        .collect();
    assert_eq!(
        c,
        [
            (Granularity::Instance, p("u1")),
            (Granularity::Transitive, p("u1")),
            (Granularity::Instance, p("u1/ff1")),
        ]
    );
    assert!(Granularity::Instance < Granularity::Transitive);
    // The excluded elements are kept and do not make candidates (5.7.9).
    assert_eq!(s.exclude.as_ref().unwrap()[0].target.path, p("u1/q"));
    // No `-elements` is the whole domain; `{}` is a list of nothing, not the same.
    let run = read(
        "set_isolation A -domain PD -isolation_supply SS\nset_isolation B -domain PD -elements {} -isolation_supply SS\n",
    );
    let s = strategies(run.ok().0);
    assert_eq!(s[0].elements, None);
    assert_eq!(s[0].candidates()[0].class, Granularity::Domain);
    assert!(s[0].candidates()[0].element.is_none());
    assert_eq!(s[1].elements, Some(vec![]));
    assert_eq!(s[1].candidates(), [] as [sc_upf::model::Candidate<'_>; 0]);
    // A strategy is recorded, not resolved: the command is in the model as it was written.
    let cmds = run
        .ok()
        .0
        .commands
        .iter()
        .filter(|c| matches!(c.kind, CommandKind::SetStrategy(_)))
        .count();
    assert_eq!(cmds, 2);
    // The resolved intent keeps both as candidates with the same classes: the whole domain
    // for the first, nothing for the empty list.
    let (i, _) = sc_upf::resolve(run.ok().0, &design(), 1).unwrap();
    assert_eq!(i.strategies.len(), 2);
    assert_eq!(i.strategies[0].candidates[0].class, Granularity::Domain);
    assert_eq!(
        i.strategies[1].candidates,
        [] as [sc_upf::intent::StrategyCandidate; 0]
    );
}

#[test]
fn a_dot_and_a_pin_of_a_lower_boundary_instance_have_their_class() {
    let s = one("set_isolation I -domain PD -elements {. u1/ff1/Q} -isolation_supply SS\n");
    let c: Vec<_> = s.candidates().iter().map(|c| c.class).collect();
    assert_eq!(c, [Granularity::Instance, Granularity::Whole]);
    let m = fails(
        "set_isolation I -domain PD -elements {u1/nothing} -isolation_supply SS\n",
        "UPF0044",
    );
    assert!(
        m.contains("`u1/nothing`") && m.contains("no instance or port"),
        "{m}"
    );
}

#[test]
fn isolation_options_are_recorded() {
    let s = one(
        "set_isolation I -domain PD -source PD2 -sink SS2 -diff_supply_only FALSE -use_functional_equivalence -applies_to outputs -applies_to_boundary lower -applies_to_clamp any -applies_to_sink_off_clamp 1 -applies_to_source_off_clamp Z -force_isolation -location parent -clamp_value {0 1} -isolation_signal {iso_en iso_b} -isolation_sense {low HIGH} -isolation_supply {SS SS2} -name_prefix pre_ -name_suffix _suf\n",
    );
    assert_eq!(s.kind, StrategyKind::Isolation);
    assert_eq!(s.name, p("I"));
    assert_eq!(s.domain, p("PD"));
    assert_eq!(s.source, Some(Endpoint::Domain(p("PD2"))));
    assert_eq!(
        s.sink,
        Some(Endpoint::Supply(Ref {
            path: p("SS2"),
            handle: vec![]
        }))
    );
    assert_eq!(s.diff_supply_only, Some(false));
    assert_eq!(s.use_functional_equivalence, Some(true));
    assert_eq!(s.applies_to, Some(AppliesTo::Outputs));
    assert_eq!(s.applies_to_boundary, Some(Boundary::Lower));
    assert_eq!(s.applies_to_clamp, Some(Clamp::Any));
    assert_eq!(s.applies_to_sink_off_clamp, Some(Clamp::One));
    assert_eq!(s.applies_to_source_off_clamp, Some(Clamp::Z));
    assert_eq!(s.location(), Location::Parent);
    assert_eq!(s.name_prefix.as_deref(), Some("pre_"));
    assert_eq!(s.name_suffix.as_deref(), Some("_suf"));
    let i = iso(&s);
    assert!(i.force_isolation && !i.no_isolation);
    assert_eq!(i.clamp_value, Some(vec![Clamp::Zero, Clamp::One]));
    assert_eq!(i.isolation_signal.as_ref().unwrap().len(), 2);
    assert_eq!(i.isolation_sense, Some(vec![Sense::Low, Sense::High]));
    assert_eq!(i.isolation_supply.as_ref().unwrap().len(), 2);
    // The defaults are in accessors, not in the record.
    let d = one("set_isolation I -domain PD -isolation_supply {}\n");
    assert_eq!(d.diff_supply_only, None);
    assert!(d.diff_supply_only() && d.use_functional_equivalence());
    assert_eq!(d.boundary(), Boundary::Both);
    assert_eq!(d.location(), Location::SelfDomain);
    // An empty `-isolation_supply` is a value (6.45), not an absent option.
    assert_eq!(iso(&d).isolation_supply, Some(vec![]));
}

#[test]
fn an_instance_pair_with_the_empty_string_is_kept() {
    let s = one(
        "set_isolation I -domain PD -isolation_supply {} -instance {{u1/ff1 u1/d} {{} u1/q}}\n",
    );
    assert_eq!(s.instances.len(), 2);
    assert_eq!(s.instances[0].instance, Some(p("u1/ff1")));
    assert_eq!(s.instances[0].target.as_ref().unwrap().path, p("u1/d"));
    assert_eq!(s.instances[1].instance, None);
    assert_eq!(s.instances[1].target.as_ref().unwrap().path, p("u1/q"));
    let m = fails(
        "set_isolation I -domain PD -isolation_supply {} -instance {{u9 u1/d}}\n",
        "UPF0044",
    );
    assert!(m.contains("`u9`") && m.contains("not an instance"), "{m}");
    let m = fails(
        "set_isolation I -domain PD -isolation_supply {} -instance {{u1/ff1}}\n",
        "UPF0033",
    );
    assert!(m.contains("has 1 words"), "{m}");
}

#[test]
fn update_folds_into_the_strategy_of_the_same_scope() {
    let run = read(
        "set_isolation I -domain PD -elements {u1/d} -clamp_value 0\nset_isolation I -domain PD -update -elements {u1/q} -exclude_elements {u1/d} -isolation_supply SS -clamp_value 0\n",
    );
    let s = strategies(run.ok().0);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].elements.as_ref().unwrap().len(), 2);
    assert_eq!(s[0].exclude.as_ref().unwrap().len(), 1);
    assert_eq!(iso(&s[0]).isolation_supply.as_ref().unwrap().len(), 1);
    // Both commands are recorded as written, the second as an update.
    let ups: Vec<bool> = run
        .ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::SetStrategy(s) => Some(s.update),
            _ => None,
        })
        .collect();
    assert_eq!(ups, [false, true]);
    let m = fails("set_isolation I -domain PD -update\n", "UPF0029");
    assert!(m.contains("`/I`"), "{m}");
    let m = fails(
        "set_isolation I -domain PD\nset_isolation I -domain PD\n",
        "UPF0030",
    );
    assert!(m.contains("needs `-update`"), "{m}");
    let m = fails(
        "set_isolation I -domain PD -clamp_value 0\nset_isolation I -domain PD -update -clamp_value 1\n",
        "UPF0031",
    );
    assert!(m.contains("`-clamp_value`"), "{m}");
    // The domain is part of the identity: another domain is no update of it.
    fails(
        "set_isolation I -domain PD\nset_isolation I -domain PD2 -update\n",
        "UPF0029",
    );
    // The scope is not: the name is unique in its domain (5.3.3.3).
    read("set_isolation I -domain PD\nset_scope u1\nset_isolation I -domain /PD -update\n").ok();
    let m = fails("set_isolation I\n", "UPF0112");
    assert!(m.contains("`-domain`"), "{m}");
}

#[test]
fn no_isolation_and_unequal_lists_are_errors() {
    let m = fails(
        "set_isolation I -domain PD -no_isolation -location parent -isolation_supply SS\n",
        "UPF0111",
    );
    assert!(
        m.contains("-no_isolation") && m.contains("-location") && m.contains("-isolation_supply"),
        "{m}"
    );
    // An update that adds one of them later is the same error.
    fails(
        "set_isolation I -domain PD -no_isolation\nset_isolation I -domain PD -update -name_prefix x\n",
        "UPF0111",
    );
    let m = fails(
        "set_isolation I -domain PD -clamp_value {0 1} -isolation_signal {iso_en iso_b clk} -isolation_supply SS\n",
        "UPF0101",
    );
    assert!(
        m.contains("-clamp_value") && m.contains('2') && m.contains('3'),
        "{m}"
    );
    // A single value stands for a list of any length.
    one(
        "set_isolation I -domain PD -clamp_value 0 -isolation_signal {iso_en iso_b} -isolation_supply SS\n",
    );
    let m = fails("set_isolation I -domain PD -clamp_value any\n", "UPF0033");
    assert!(m.contains("`any`"), "{m}");
    let m = fails(
        "set_isolation I -domain PD -isolation_sense up\n",
        "UPF0033",
    );
    assert!(m.contains("`up`"), "{m}");
}

#[test]
fn an_isolation_sense_without_a_signal_is_an_error_when_the_files_end() {
    let m = fails(
        "set_isolation I -domain PD -isolation_sense low\n",
        "UPF0112",
    );
    assert!(m.contains("-isolation_sense") && m.contains("`/I`"), "{m}");
    // A later update can give the signal.
    one(
        "set_isolation I -domain PD -isolation_sense low\nset_isolation I -domain PD -update -isolation_signal iso_en\n",
    );
}

#[test]
fn use_equivalence_is_read_as_use_functional_equivalence() {
    let run = read(
        "set_isolation I -domain PD -use_equivalence FALSE\nset_repeater R -domain PD -use_equivalence\nset_level_shifter L -domain PD -use_equivalence 0\n",
    );
    let s = strategies(run.ok().0);
    assert_eq!(
        s.iter()
            .map(|s| s.use_functional_equivalence)
            .collect::<Vec<_>>(),
        [Some(false), Some(false), Some(true)]
    );
    let notes = &run.ok().1;
    assert_eq!(codes(notes), ["UPF0100", "UPF0100", "UPF0100"]);
    assert!(
        notes[0]
            .message
            .contains("`-use_equivalence` of `set_isolation`")
            && notes[0].message.contains("`-use_functional_equivalence`"),
        "{}",
        notes[0].message
    );
    let m = fails(
        "set_isolation I -domain PD -use_equivalence -use_functional_equivalence\n",
        "UPF0110",
    );
    assert!(m.contains("-use_equivalence"), "{m}");
}

#[test]
fn legacy_isolation_nets_are_read_as_an_isolation_supply() {
    let run =
        read("set_isolation I -domain PD -isolation_power_net vdd -isolation_ground_net vss\n");
    let s = strategies(run.ok().0);
    let sup = iso(&s[0]).isolation_supply.clone().unwrap();
    assert_eq!(sup.len(), 1);
    assert!(
        sup[0]
            .path
            .as_flat()
            .starts_with("legacy#PD#I#isolation_nets")
    );
    // The set the rewrite made is in the model, with the power and ground functions.
    let made = run.ok().0.commands.iter().any(|c| match &c.kind {
        CommandKind::CreateSupplySet(s) => s.name == sup[0] && s.functions.len() == 2,
        _ => false,
    });
    assert!(made);
    assert_eq!(codes(run.ok().1), ["UPF0100"]);
    assert!(
        run.ok().1[0].message.contains("-isolation_power_net")
            && run.ok().1[0].message.contains("-isolation_supply"),
        "{}",
        run.ok().1[0].message
    );
    // Each net may be given alone (6.45): the set has that function only.
    let run = read("set_isolation I -domain PD -isolation_power_net vdd\n");
    assert_eq!(codes(run.ok().1), ["UPF0100"]);
    // An update may repeat the nets; other nets conflict.
    read("set_isolation I -domain PD -isolation_power_net vdd\nset_isolation I -domain PD -update -isolation_power_net vdd\n").ok();
    fails(
        "set_isolation I -domain PD -isolation_power_net vdd\nset_isolation I -domain PD -update -isolation_power_net v2\n",
        "UPF0031",
    );
    fails(
        "set_isolation I -domain PD -isolation_power_net vdd -isolation_ground_net vss -isolation_supply SS\n",
        "UPF0110",
    );
}

#[test]
fn level_shifter_options_are_recorded() {
    let s = one(
        "set_level_shifter L -domain PD -elements {u1/d} -source SS -sink PD2 -applies_to inputs -rule low_to_high -threshold 0.02 -force_shift -location fanout -input_supply SS -output_supply SS2 -internal_supply SS2 -name_prefix a -name_suffix b -instance {{{} u1/d}}\n",
    );
    let Detail::LevelShifter(l) = &s.detail else {
        panic!()
    };
    assert_eq!(l.rule, Some(Rule::LowToHigh));
    assert_eq!(l.threshold, Some(Real::new(0.02).unwrap()));
    assert!(l.force_shift && !l.no_shift);
    assert!(l.input_supply.is_some() && l.output_supply.is_some() && l.internal_supply.is_some());
    assert_eq!(s.location(), Location::Fanout);
    assert_eq!(s.instances[0].instance, None);
    assert_eq!(s.sink, Some(Endpoint::Domain(p("PD2"))));
    let m = fails(
        "set_level_shifter L -domain PD -no_shift -input_supply SS\n",
        "UPF0111",
    );
    assert!(
        m.contains("-no_shift") && m.contains("-input_supply"),
        "{m}"
    );
    one("set_level_shifter L -domain PD -no_shift\n");
    let m = fails("set_level_shifter L -domain PD -threshold abc\n", "UPF0033");
    assert!(m.contains("`abc`"), "{m}");
    let m = fails("set_level_shifter L -domain PD -rule up\n", "UPF0033");
    assert!(m.contains("low_to_high"), "{m}");
}

#[test]
fn repeater_options_are_recorded() {
    let s = one(
        "set_repeater R -domain PD -elements {u1/q} -applies_to both -repeater_supply SS -name_prefix p\n",
    );
    let Detail::Repeater(r) = &s.detail else {
        panic!()
    };
    assert_eq!(r.repeater_supply.as_ref().unwrap().path, p("SS"));
    assert_eq!(s.applies_to, Some(AppliesTo::Both));
    let m = fails(
        "set_repeater R -domain PD -repeater_supply nothing\n",
        "UPF0109",
    );
    assert!(m.contains("nothing"), "{m}");
}

#[test]
fn retention_options_are_recorded() {
    let s = one(
        "set_retention T -domain PD -elements {u1 u1/state u1/p_state u1/state[0]} -retention_supply SS2 -save_signal {save posedge} -restore_signal {iso_en LOW} -save_condition {iso_b} -restore_condition {!iso_b} -retention_condition {save && iso_en} -use_retention_as_primary -parameters {NO_RET_SUP_COR SAV_RES_COR} -instance {{u1/ff1 u1/state} {{}}}\n",
    );
    let r = ret(&s);
    let classes: Vec<_> = s.candidates().iter().map(|c| c.class).collect();
    assert_eq!(
        classes,
        [
            Granularity::Instance,
            Granularity::Transitive,
            Granularity::Whole,
            Granularity::Process,
            Granularity::Part
        ]
    );
    assert_eq!(r.save_signal.as_ref().unwrap().1, Trigger::Posedge);
    assert_eq!(r.restore_signal.as_ref().unwrap().1, Trigger::Low);
    assert_eq!(r.save_condition.as_ref().unwrap(), &parsed("iso_b"));
    assert_eq!(r.restore_condition.as_ref().unwrap(), &parsed("!iso_b"));
    let rc = r.retention_condition.as_ref().unwrap();
    assert_eq!(rc, &parsed("save && iso_en"));
    assert!(r.use_retention_as_primary);
    assert_eq!(r.parameters.as_ref().unwrap().len(), 2);
    assert_eq!(s.instances.len(), 2);
    assert_eq!(s.instances[1].instance, None);
    assert_eq!(s.instances[1].target, None);
}

#[test]
fn a_retention_strategy_needs_signals_or_a_condition_when_the_files_end() {
    let m = fails("set_retention T -domain PD\n", "UPF0112");
    assert!(
        m.contains("-retention_condition") && m.contains("`/T`"),
        "{m}"
    );
    one("set_retention T -domain PD -no_retention\n");
    one(
        "set_retention T -domain PD\nset_retention T -domain PD -update -retention_condition {save}\n",
    );
    let m = fails(
        "set_retention T -domain PD -save_signal {save high}\n",
        "UPF0112",
    );
    assert!(m.contains("go together"), "{m}");
    let m = fails(
        "set_retention T -domain PD -retention_condition {save} -parameters {RET_SUP_COR NO_RET_SUP_COR}\n",
        "UPF0113",
    );
    assert!(m.contains("negation"), "{m}");
    let m = fails(
        "set_retention T -domain PD -retention_condition {save} -save_signal {save sideways} -restore_signal {save low}\n",
        "UPF0033",
    );
    assert!(m.contains("`sideways`"), "{m}");
    let m = fails(
        "set_retention T -domain PD -retention_condition {  }\n",
        "UPF0033",
    );
    assert!(m.contains("empty expression"), "{m}");
}

#[test]
fn legacy_retention_nets_are_read_as_a_retention_supply() {
    let run = read(
        "set_retention T -domain PD -retention_condition {save} -retention_power_net vdd -retention_ground_net vss\n",
    );
    let s = strategies(run.ok().0);
    let sup = ret(&s[0]).retention_supply.clone().unwrap();
    assert!(sup.path.as_flat().starts_with("legacy#PD#T#retention_nets"));
    assert_eq!(codes(run.ok().1), ["UPF0100"]);
    assert!(run.ok().1[0].message.contains("-retention_supply"));
    read("set_retention T -domain PD -retention_condition {save} -retention_ground_net vss\n").ok();
    fails(
        "set_retention T -domain PD -retention_condition {save} -retention_supply SS -retention_power_net vdd -retention_ground_net vss\n",
        "UPF0110",
    );
}

#[test]
fn retention_elements_lists_are_named_and_unique() {
    let run = read(
        "set_retention_elements L1 -elements {u1/state u1/p_state} -applies_to not_optional -exclude_elements {u1} -retention_purpose optional -transitive FALSE\nset_retention T -domain PD -retention_condition {save} -elements {L1 u1}\n",
    );
    let (m, _) = run.ok();
    let l = m
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::SetRetentionElements(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(l.name, p("L1"));
    assert_eq!(l.elements.len(), 2);
    assert_eq!(l.elements[1].class, Granularity::Process);
    assert_eq!(l.purpose, Some(sc_upf::model::Purpose::Optional));
    assert_eq!(l.transitive, Some(false));
    assert_eq!(
        l.applies_to,
        Some(sc_upf::model::RetentionFilter::NotOptional)
    );
    let s = strategies(m);
    let classes: Vec<_> = s[0].candidates().iter().map(|c| c.class).collect();
    assert_eq!(
        classes,
        [
            Granularity::List,
            Granularity::Instance,
            Granularity::Transitive
        ]
    );
    let msg = fails(
        "set_retention_elements L1 -elements {u1}\nset_retention_elements L1 -elements {u1}\n",
        "UPF0102",
    );
    assert!(msg.contains("`/L1`"), "{msg}");
    let msg = fails("set_retention_elements L1 -elements {nothing}\n", "UPF0108");
    assert!(msg.contains("`nothing`"), "{msg}");
    // An unknown name is no list either, and an isolation strategy takes no list.
    fails(
        "set_retention_elements L1 -elements {u1}\nset_isolation I -domain PD -elements {L1}\n",
        "UPF0044",
    );
    let msg = fails("set_retention_elements L1\n", "UPF0112");
    assert!(msg.contains("`-elements`"), "{msg}");
}

#[test]
fn partial_on_translation_is_one_value() {
    let run = read("set_partial_on_translation FULL_ON\nset_partial_on_translation FULL_ON\n");
    let n = run
        .ok()
        .0
        .commands
        .iter()
        .filter(|c| c.kind == CommandKind::SetPartialOnTranslation(PartialOn::FullOn))
        .count();
    assert_eq!(n, 2);
    let m = fails(
        "set_partial_on_translation FULL_ON\nset_partial_on_translation OFF\n",
        "UPF0103",
    );
    assert!(m.contains("`OFF` after `FULL_ON`"), "{m}");
    let m = fails("set_partial_on_translation MAYBE\n", "UPF0033");
    assert!(m.contains("OFF, FULL_ON"), "{m}");
    // It gives the setting.
    let run = read("set a [set_partial_on_translation OFF]\nif {$a ne \"OFF\"} { error bad }\n");
    run.ok();
}

#[test]
fn name_format_resets_and_refuses_a_second_affix() {
    let run = read(
        "name_format -isolation_prefix MY_ -isolation_suffix {}\nname_format -level_shift_suffix _ls\n",
    );
    let f = NameFormat::in_force(run.ok().0);
    assert_eq!(f.isolation_prefix.as_deref(), Some("MY_"));
    assert_eq!(f.isolation_suffix.as_deref(), Some(""));
    assert_eq!(f.level_shift_suffix.as_deref(), Some("_ls"));
    assert_eq!(f.level_shift_prefix, None);
    // No option resets, and then an affix can be given again.
    let run =
        read("name_format -isolation_prefix A\nname_format\nname_format -isolation_prefix B\n");
    assert_eq!(
        NameFormat::in_force(run.ok().0).isolation_prefix.as_deref(),
        Some("B")
    );
    let m = fails(
        "name_format -isolation_prefix A\nname_format -isolation_prefix B\n",
        "UPF0105",
    );
    assert!(m.contains("`-isolation_prefix`"), "{m}");
    fails(
        "name_format -isolation_prefix A -isolation_prefix B\n",
        "UPF0012",
    );
}

#[test]
fn map_repeater_cell_names_a_repeater_of_the_domain() {
    let run = read(
        "set_repeater R -domain PD -repeater_supply SS\nmap_repeater_cell R -domain PD -elements {u1/q} -exclude_elements {u1/d} -lib_cells {BUFX2 BUFX4}\n",
    );
    let m = run
        .ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::MapRepeaterCell(m) => Some(m.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(m.strategy, p("R"));
    assert_eq!(m.domain, p("PD"));
    assert_eq!(m.elements.as_ref().unwrap()[0].class, Granularity::Whole);
    assert_eq!(m.lib_cells.unwrap(), ["BUFX2", "BUFX4"]);
    let msg = fails("map_repeater_cell R -domain PD -lib_cells {A}\n", "UPF0107");
    assert!(msg.contains("`R`") && msg.contains("set_repeater"), "{msg}");
    // A strategy of another kind or another domain is not it.
    fails(
        "set_isolation R -domain PD -isolation_supply {}\nmap_repeater_cell R -domain PD\n",
        "UPF0107",
    );
    fails(
        "set_repeater R -domain PD\nmap_repeater_cell R -domain PD2\n",
        "UPF0107",
    );
    let msg = fails(
        "set_repeater R -domain PD\nmap_repeater_cell R -domain PD -elements {}\n",
        "UPF0033",
    );
    assert!(msg.contains("empty list"), "{msg}");
}

#[test]
fn map_retention_cell_needs_a_target_and_pairs_the_model_with_its_map() {
    let run = read(
        "set_retention T1 -domain PD -no_retention\nset_retention T2 -domain PD -no_retention\nmap_retention_cell {T1 T2} -domain PD -elements {u1} -lib_cells {RFF} -lib_cell_type FF_CKLO -lib_model_name RFFV -port_map {{CP UPF_GENERIC_CLOCK} {SAVE ~save_signal} {VDDC primary_supply.power}}\n",
    );
    let m = run
        .ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::MapRetentionCell(m) => Some(m.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(m.strategies, [p("T1"), p("T2")]);
    assert_eq!(m.lib_cell_type.as_deref(), Some("FF_CKLO"));
    assert_eq!(m.lib_model_name.as_deref(), Some("RFFV"));
    let pm = m.port_map.unwrap();
    assert_eq!(pm.len(), 3);
    assert_eq!(
        (pm[1].port.as_str(), pm[1].net_ref.as_str()),
        ("SAVE", "~save_signal")
    );
    let msg = fails(
        "set_retention T1 -domain PD -no_retention\nmap_retention_cell T1 -domain PD\n",
        "UPF0112",
    );
    assert!(msg.contains("-lib_cell_type"), "{msg}");
    let msg = fails(
        "set_retention T1 -domain PD -no_retention\nmap_retention_cell T1 -domain PD -lib_cells A -port_map {{a b}}\n",
        "UPF0112",
    );
    assert!(msg.contains("`-port_map` needs `-lib_model_name`"), "{msg}");
    fails(
        "set_retention T1 -domain PD -no_retention\nmap_retention_cell {T1 T9} -domain PD -lib_cells A\n",
        "UPF0107",
    );
    fails(
        "set_retention T1 -domain PD -no_retention\nmap_retention_cell {} -domain PD -lib_cells A\n",
        "UPF0033",
    );
}

#[test]
fn use_interface_cell_takes_one_isolation_and_one_level_shifter() {
    let run = read(
        "set_isolation I -domain PD -isolation_supply SS\nset_level_shifter L -domain PD\nuse_interface_cell X -strategy {I L} -domain PD -lib_cells {C1 C2} -port_map {{VDDI isolation_supply.power}} -elements {u1/q} -applies_to_clamp any -force_function -inverter_supply_set SS\n",
    );
    let u = run
        .ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::UseInterfaceCell(u) => Some(u.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(u.name, "X");
    assert_eq!(u.strategies, [p("I"), p("L")]);
    assert_eq!(u.lib_cells, ["C1", "C2"]);
    assert_eq!(u.applies_to_clamp, Some(Clamp::Any));
    assert!(u.force_function);
    assert_eq!(u.inverter_supply_set.unwrap().len(), 1);
    assert!(run.ok().1.is_empty(), "{:?}", run.ok().1);
    let msg = fails(
        "set_isolation I -domain PD\nset_isolation J -domain PD\nuse_interface_cell X -strategy {I J} -domain PD -lib_cells C\n",
        "UPF0033",
    );
    assert!(msg.contains("more than one isolation"), "{msg}");
    fails(
        "set_isolation I -domain PD\nuse_interface_cell X -strategy {I Q} -domain PD -lib_cells C\n",
        "UPF0107",
    );
    fails(
        "use_interface_cell X -strategy {} -domain PD -lib_cells C\n",
        "UPF0033",
    );
    let msg = fails("use_interface_cell X -domain PD -lib_cells C\n", "UPF0112");
    assert!(msg.contains("`-strategy`"), "{msg}");
}

#[test]
fn update_any_is_deprecated_and_kept_as_written() {
    let run = read(
        "set_isolation I -domain PD\nuse_interface_cell X -strategy I -domain PD -lib_cells C -update_any known\n",
    );
    let u = run
        .ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::UseInterfaceCell(u) => Some(u.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(u.update_any, Some(Clamp::Known));
    assert_eq!(codes(run.ok().1), ["UPF0104"]);
    assert!(run.ok().1[0].message.contains("no replacement"));
    // `known` is a value of `-update_any` only.
    fails(
        "set_isolation I -domain PD\nuse_interface_cell X -strategy I -domain PD -lib_cells C -applies_to_clamp known\n",
        "UPF0033",
    );
}

#[test]
fn a_caught_strategy_error_still_fails_the_read() {
    // The command fails on its last option and records nothing, so the next one may use the name.
    let run = read(
        "catch {set_isolation I -domain PD -clamp_value 0 -location sideways}\nset_isolation I -domain PD\n",
    );
    // The caught error still fails the read (UPF0004 follows it).
    let d = run.errs();
    assert_eq!(codes(d), ["UPF0033", "UPF0004"], "{d:#?}");
}

#[test]
fn a_mapping_finds_a_strategy_by_its_simple_name_from_another_scope() {
    read("set_scope u1\nset_repeater R -domain /PD\nset_scope /\nmap_repeater_cell R -domain PD -lib_cells A\n").ok();
}

#[test]
fn a_strategy_is_named_within_its_domain() {
    // Two domains each have a strategy of the same name (5.3.3.3).
    let run = read(
        "set_isolation I -domain PD -isolation_supply SS\nset_isolation I -domain PD2 -isolation_supply SS2\n",
    );
    let s = strategies(run.ok().0);
    assert_eq!(s.len(), 2, "{s:#?}");
    assert_eq!((s[0].name.clone(), s[0].domain.clone()), (p("I"), p("PD")));
    assert_eq!((s[1].name.clone(), s[1].domain.clone()), (p("I"), p("PD2")));
    // An update finds the strategy of its own domain, from any scope; the other is not touched.
    let run = read(
        "set_isolation I -domain PD -isolation_supply SS\nset_isolation I -domain PD2 -isolation_supply SS2\nset_scope u1\nset_isolation I -domain /PD -update -clamp_value 1\nset_scope /\n",
    );
    let s = strategies(run.ok().0);
    assert_eq!(s.len(), 2, "{s:#?}");
    assert_eq!(iso(&s[0]).clamp_value, Some(vec![Clamp::One]));
    assert_eq!(iso(&s[1]).clamp_value, None);
    // Without `-update` the name is taken already, in any scope.
    fails(
        "set_isolation I -domain PD -isolation_supply SS\nset_scope u1\nset_isolation I -domain /PD -isolation_supply /SS\n",
        "UPF0030",
    );
    // A mapping finds the strategy of its domain by its name, from any scope.
    let run = read(
        "set_repeater R -domain PD -repeater_supply SS\nset_scope u1\nmap_repeater_cell R -domain /PD -lib_cells {BUF}\n",
    );
    run.ok();
    let m = fails(
        "set_repeater R -domain PD -repeater_supply SS\nmap_repeater_cell R -domain PD2 -lib_cells {BUF}\n",
        "UPF0107",
    );
    assert!(m.contains("`R`") && m.contains("/PD2"), "{m}");
}

#[test]
fn a_supply_of_a_strategy_names_a_set_or_a_handle_that_exists() {
    let m = fails(
        "set_isolation I -domain PD -isolation_supply nothing\n",
        "UPF0109",
    );
    assert!(m.contains("nothing"), "{m}");
    // A supply net handle is no supply set.
    fails(
        "set_isolation I -domain PD -isolation_supply SS.power\n",
        "UPF0109",
    );
    // A net is no supply set.
    fails(
        "set_repeater R -domain PD -repeater_supply vdd\n",
        "UPF0109",
    );
    // The handles of a domain: `primary`, and a strategy of the domain with a name of its kind.
    let m = fails(
        "set_isolation I -domain PD -isolation_supply PD.nothing\n",
        "UPF0109",
    );
    assert!(m.contains("PD.nothing"), "{m}");
    one("set_isolation I -domain PD -isolation_supply PD.primary\n");
    let run = read(
        "set_isolation I -domain PD -isolation_supply SS\nset_level_shifter L -domain PD -input_supply PD.I.isolation_supply -output_supply PD.primary\n",
    );
    run.ok();
    // The name of a strategy of another kind is no handle of this one.
    fails(
        "set_isolation I -domain PD -isolation_supply SS\nset_repeater R -domain PD -repeater_supply PD.I.repeater_supply\n",
        "UPF0109",
    );
    // `-source` and `-sink` are domains or sets as well.
    fails("set_isolation I -domain PD -source nothing\n", "UPF0109");
    // A handle of a name that is no domain and no supply object follows the supply commands: it
    // is checked where it is defined.
    one("set_isolation I -domain PD -isolation_supply sw.switch_supply\n");
}

#[test]
fn a_retention_list_is_no_exclude_element() {
    let m = fails(
        "set_retention_elements L1 -elements {u1/state}\nset_retention T -domain PD -elements {u1} -exclude_elements {L1} -retention_condition {save}\n",
        "UPF0118",
    );
    assert!(
        m.contains("`/L1`") && m.contains("-exclude_elements"),
        "{m}"
    );
    // The same name is fine in `-elements` (6.50).
    read(
        "set_retention_elements L1 -elements {u1/state}\nset_retention T -domain PD -elements {L1} -retention_condition {save}\n",
    )
    .ok();
}

#[test]
fn a_malformed_condition_of_a_retention_strategy_is_refused() {
    for opt in [
        "-save_condition",
        "-restore_condition",
        "-retention_condition",
    ] {
        let m = fails(
            &format!("set_retention T -domain PD -elements {{u1}} {opt} {{save && }}\n"),
            "UPF0056",
        );
        assert!(m.contains(opt) && m.contains("column"), "{m}");
    }
}
