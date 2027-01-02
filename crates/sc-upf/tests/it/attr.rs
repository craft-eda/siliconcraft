//! `set_design_attributes` (6.41) and `set_port_attributes` (6.48) (Task 6b): the options that
//! are equivalent to an attribute, the rules of the clauses, and the immediate effect on the
//! leaf test of `find_objects` (8.3.2 a 2, 4).

use craft_api::diag::Severity;
use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::model::{DesignAttrs, Direction, PortAttrs, PortDir, PortName};

use crate::{View, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new("top", &[("u1", "mod_a"), ("u2", "mod_a")], &[("u1", "ff1")])
        .port("", "clk", Some(Direction::In))
        .port("u1", "d", Some(Direction::In))
        .port("u1", "q", Some(Direction::Out))
        .net("", "n1")
}

const PRE: &str = "create_supply_net vdd; create_supply_net vss; create_supply_set SS -function {power vdd} -function {ground vss};\ncreate_power_domain PD -elements {u2}\n";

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

fn design_attrs(run: &crate::Run) -> Vec<DesignAttrs> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::SetDesignAttributes(a) => Some(a.clone()),
            _ => None,
        })
        .collect()
}

fn port_attrs(run: &crate::Run) -> Vec<PortAttrs> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::SetPortAttributes(a) => Some(a.clone()),
            _ => None,
        })
        .collect()
}

fn kv(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

#[test]
fn design_options_are_kept_as_the_attribute_they_are_equivalent_to() {
    let run = read(
        "set_design_attributes -models {mod_a} -attribute {UPF_retention required} -attribute {my_attr 7} -is_hard_macro -is_soft_macro FALSE -is_power_aware_model TRUE -switch_cell_type fine_grain\n",
    );
    let a = &design_attrs(&run)[0];
    assert_eq!(a.models.as_deref(), Some(&["mod_a".to_owned()][..]));
    assert_eq!(a.elements, None);
    assert_eq!(
        a.attributes,
        kv(&[
            ("UPF_retention", "required"),
            ("my_attr", "7"),
            ("UPF_is_soft_macro", "FALSE"),
            ("UPF_is_hard_macro", "TRUE"),
            ("UPF_is_power_aware_model", "TRUE"),
            ("UPF_switch_cell_type", "fine_grain"),
        ])
    );
    // `.` is the model of the current scope (6.41).
    let run = read("set_scope u1; set_design_attributes -models . -attribute {x 1}\n");
    assert_eq!(design_attrs(&run)[0].models, Some(vec!["mod_a".to_owned()]));
    // Elements keep their class; `.` is the design top instance.
    let run = read(
        "set_design_attributes -elements {u1 u1/ff1 .} -exclude_elements {u2} -attribute {x 1}\n",
    );
    let a = &design_attrs(&run)[0];
    let paths: Vec<_> = a
        .elements
        .iter()
        .flatten()
        .map(|e| e.target.path.clone())
        .collect();
    assert_eq!(paths, [p("u1"), p("u1/ff1"), HierPath::root()]);
    assert_eq!(a.exclude.as_ref().unwrap()[0].target.path, p("u2"));
}

#[test]
fn the_rules_of_6_41_are_errors_with_their_clause() {
    let m = fails("set_design_attributes -attribute {x 1}\n", "UPF0119");
    assert!(
        m.contains("needs `-models` or `-elements`") && m.contains("6.41 a"),
        "{m}"
    );
    let m = fails(
        "set_design_attributes -models {mod_a} -elements {u1} -attribute {x 1}\n",
        "UPF0119",
    );
    assert!(
        m.contains("exclude each other") && m.contains("6.41 b"),
        "{m}"
    );
    let m = fails(
        "set_design_attributes -models {mod_a} -exclude_elements {u1} -attribute {x 1}\n",
        "UPF0119",
    );
    assert!(
        m.contains("`-exclude_elements` needs `-elements`") && m.contains("6.41 c"),
        "{m}"
    );
    let m = fails("set_design_attributes -models {mod_a}\n", "UPF0119");
    assert!(
        m.contains("gives no attribute") && m.contains("6.41 d"),
        "{m}"
    );
    let m = fails(
        "set_design_attributes -models {mod_a} -switch_cell_type both\n",
        "UPF0033",
    );
    assert!(
        m.contains("`both` is not a value of `-switch_cell_type`"),
        "{m}"
    );
    let m = fails(
        "set_design_attributes -elements {nosuch} -attribute {x 1}\n",
        "UPF0108",
    );
    assert!(m.contains("nosuch"), "{m}");
    let m = fails(
        "set_design_attributes -models {a} -attribute {x}\n",
        "UPF0033",
    );
    assert!(m.contains("not a name and a value"), "{m}");
}

/// Names the number of instances `find_objects` finds below the top by a logic net.
const COUNT: &str = "set r [find_objects . -pattern * -object_type inst -transitive TRUE]\ncreate_logic_net count_[llength $r]\n";

fn count(run: &crate::Run) -> String {
    run.ok()
        .0
        .commands
        .iter()
        .find_map(|c| match &c.kind {
            CommandKind::CreateLogicNet { name } if name.starts_with("count_") => {
                Some(name.clone())
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_macro_mark_changes_the_leaf_test_of_find_objects_at_once() {
    // Without a mark the search goes below u1 and finds its leaf cell: u1, u2, u1/ff1.
    assert_eq!(count(&read(COUNT)), "count_3");
    // A hard macro is a leaf (4.9.2.4.1): the search does not go below it.
    let run = read(&format!(
        "set_design_attributes -elements {{u1}} -is_hard_macro\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_2");
    // The attribute form is the same, a soft macro too.
    let run = read(&format!(
        "set_design_attributes -elements {{u1}} -attribute {{UPF_is_soft_macro TRUE}}\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_2");
    // FALSE takes the mark away again.
    let run = read(&format!(
        "set_design_attributes -elements {{u1}} -is_hard_macro\nset_design_attributes -elements {{u1}} -is_hard_macro FALSE\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_3");
    // A model: every instance of it is a macro; with both instances marked nothing is below.
    let run = read(&format!(
        "set_design_attributes -models {{mod_a}} -is_hard_macro\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_2");
    // The hard and the soft mark are apart: clearing one keeps the other.
    let run = read(&format!(
        "set_design_attributes -elements {{u1}} -is_hard_macro -is_soft_macro\nset_design_attributes -elements {{u1}} -is_soft_macro FALSE\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_2");
    // An excluded instance is not marked.
    let run = read(&format!(
        "set_design_attributes -elements {{u1 u2}} -exclude_elements {{u1}} -is_hard_macro\n{COUNT}"
    ));
    assert_eq!(count(&run), "count_3");
    // An attribute of the design counts as before.
    let marked = design().attr("", "u1", "UPF_is_hard_macro", "TRUE");
    let run = run_in(&format!("{PRE}{COUNT}"), &[], marked);
    assert_eq!(count(&run), "count_2");
}

#[test]
fn port_options_are_kept_as_the_attribute_they_are_equivalent_to() {
    // The options for instances (Table 5), and the options for a model.
    let run = read(
        "set_port_attributes -elements {u1} -exclude_elements {u2} -ports {u1/d} -exclude_ports {u1/q} -applies_to {inputs outputs} -attribute {a 1} -literal_supply SS\nset_port_attributes -elements {.} -driver_supply SS -receiver_supply PD.primary\nset_port_attributes -model mod_a -ports {d} -clamp_value 0 -sink_off_clamp any -source_off_clamp latch -pg_type primary_power -related_power_port vdd -related_ground_port vss -related_bias_ports {vdd vss} -feedthrough q -unconnected -is_analog -is_isolated\n",
    );
    let l = port_attrs(&run);
    let a = &l[0];
    assert_eq!(a.applies_to, Some(vec![PortDir::Inputs, PortDir::Outputs]));
    assert_eq!(
        a.ports,
        Some(vec![PortName {
            instance: Some(p("u1")),
            port: "d".to_owned(),
            part: None
        }])
    );
    assert_eq!(a.exclude_ports.as_ref().unwrap()[0].port, "q");
    assert_eq!(
        a.attributes,
        kv(&[("a", "1"), ("UPF_literal_supply", "/SS")])
    );
    assert_eq!(
        l[1].attributes,
        kv(&[
            ("UPF_driver_supply", "/SS"),
            ("UPF_receiver_supply", "/PD.primary"),
        ])
    );
    assert_eq!(
        l[2].attributes,
        kv(&[
            ("UPF_clamp_value", "0"),
            ("UPF_sink_off_clamp_value", "any"),
            ("UPF_source_off_clamp_value", "latch"),
            ("UPF_pg_type", "primary_power"),
            ("UPF_related_power_port", "vdd"),
            ("UPF_related_ground_port", "vss"),
            ("UPF_feedthrough", "q"),
            ("UPF_related_bias_ports", "vdd vss"),
            ("UPF_unconnected", "TRUE"),
            ("UPF_is_analog", "TRUE"),
            ("UPF_is_isolated", "TRUE"),
        ])
    );
    // With `-model` the names are simple, and `.` is the model of the scope.
    let run = read(
        "set_scope u1\nset_port_attributes -model . -ports {d q[3]} -clamp_value 1\nset_port_attributes -model other -applies_to inputs -pg_type x\n",
    );
    let l = port_attrs(&run);
    assert_eq!(l[0].model.as_deref(), Some("mod_a"));
    let names: Vec<_> = l[0]
        .ports
        .iter()
        .flatten()
        .map(|n| (n.port.clone(), n.part.clone()))
        .collect();
    assert_eq!(
        names,
        [
            ("d".to_owned(), None),
            ("q".to_owned(), Some("[3]".to_owned()))
        ]
    );
    assert!(l[0].ports.iter().flatten().all(|n| n.instance.is_none()));
    assert_eq!(l[1].model.as_deref(), Some("other"));
    assert_eq!(l[1].applies_to, Some(vec![PortDir::Inputs]));
    // A top port and a pin of a leaf cell are ports too.
    read("set_port_attributes -ports {clk u1/ff1/CK} -attribute {x 1}\n").ok();
}

#[test]
fn the_rules_of_6_48_are_errors_with_their_clause() {
    let m = fails("set_port_attributes -attribute {x 1}\n", "UPF0119");
    assert!(m.contains("needs `-model`, `-elements` or `-ports`"), "{m}");
    let m = fails(
        "set_port_attributes -model a -elements {u1} -attribute {x 1}\n",
        "UPF0119",
    );
    assert!(m.contains("`-model` excludes `-elements`"), "{m}");
    let m = fails(
        "set_port_attributes -ports {clk} -exclude_elements {u1} -attribute {x 1}\n",
        "UPF0119",
    );
    assert!(m.contains("`-exclude_elements` needs `-elements`"), "{m}");
    let m = fails("set_port_attributes -ports {clk}\n", "UPF0119");
    assert!(m.contains("gives no attribute"), "{m}");
    let m = fails(
        "set_port_attributes -ports {nosuch} -attribute {x 1}\n",
        "UPF0044",
    );
    assert!(m.contains("`nosuch`") && m.contains("-ports"), "{m}");
    let m = fails(
        "set_port_attributes -model a -ports {u1/d} -pg_type x\n",
        "UPF0033",
    );
    assert!(m.contains("simple name"), "{m}");
    let m = fails(
        "set_port_attributes -ports {clk} -driver_supply nosuch\n",
        "UPF0032",
    );
    assert!(m.contains("nosuch"), "{m}");
    let m = fails(
        "set_port_attributes -ports {clk} -applies_to sideways -attribute {x 1}\n",
        "UPF0033",
    );
    assert!(m.contains("sideways"), "{m}");
    let m = fails(
        "set_port_attributes -elements {clk} -attribute {x 1}\n",
        "UPF0044",
    );
    assert!(m.contains("no instance"), "{m}");
}

#[test]
fn table_5_model_only_attributes_are_not_given_for_instances() {
    for text in [
        "set_port_attributes -ports {u1/d} -pg_type primary_power\n",
        "set_port_attributes -elements {u1} -is_analog\n",
        "set_port_attributes -elements {u1} -attribute {UPF_related_power_port VDD}\n",
        "set_port_attributes -ports {u1/d} -clamp_value 1\n",
        "set_design_attributes -elements {u1} -switch_cell_type fine_grain\n",
    ] {
        let m = fails(text, "UPF0147");
        assert!(m.contains("only be specified for a model"), "{m}");
    }
    // For a model they are read.
    read(
        "set_port_attributes -model mod_a -ports {d} -pg_type primary_power -is_analog\nset_design_attributes -models {mod_a} -switch_cell_type fine_grain\n",
    );
}

#[test]
fn table_5_instance_only_attributes_are_not_given_for_a_model() {
    for text in [
        "set_port_attributes -model mod_a -ports {d} -literal_supply SS\n",
        "set_port_attributes -model mod_a -driver_supply SS\n",
        "set_port_attributes -model mod_a -attribute {UPF_receiver_supply SS}\n",
    ] {
        let m = fails(text, "UPF0148");
        assert!(m.contains("only be specified for instances"), "{m}");
    }
    read("set_port_attributes -ports {u1/d} -literal_supply SS\n");
}

#[test]
fn table_5_driver_and_receiver_supply_go_with_the_current_instance_or_simple_ports() {
    for text in [
        "set_port_attributes -elements {u1} -driver_supply SS\n",
        "set_port_attributes -ports {u1/d} -receiver_supply SS\n",
    ] {
        let m = fails(text, "UPF0149");
        assert!(m.contains("simple names"), "{m}");
    }
    read(
        "set_port_attributes -elements {.} -driver_supply SS\nset_port_attributes -ports {clk} -receiver_supply SS\n",
    );
}
