//! The resolution of a model into the intent (Task 6b): domains by 5.7.2, attributes by 5.7.7,
//! the implicit supply ports of 8.3.1, strategies and connections as candidates, and an answer
//! that does not depend on the number of threads.

use std::fmt::Write as _;

use craft_api::diag::Severity;
use craft_core::hier_name::{Form, HierPath};
use sc_upf::intent::{AttrSource, AttrTarget, ConnClass, DesignAttr, Intent, PortAttr, PortSel};
use sc_upf::model::{CommandKind, Direction, Granularity, Model, PortDir, StrategyKind};
use sc_upf::{DesignView, resolve};

use crate::{View, codes, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u2", "mod_a")],
        &[("", "ff0"), ("u1", "ff1"), ("u1", "ff2"), ("u2", "buf1")],
    )
    .port("u1", "d", Some(Direction::In))
    .port("u1", "q", Some(Direction::Out))
    .net("", "n1")
    .attr("", "u1", "UPF_retention", "optional")
    .pins("DFF", &["VSS", "VDD"])
    .pins("BUF", &["VDD"])
    .pins("UNUSED", &["VDD"])
}

fn design_cells() -> View {
    View::new("top", &[("u1", "mod_a"), ("u2", "mod_a")], &[])
        .leaf("", "ff0", "DFF")
        .leaf("u1", "ff1", "DFF")
        .leaf("u2", "b1", "BUF")
        .leaf("u2", "i1", "PLAIN")
        .pins("DFF", &["VSS", "VDD"])
        .pins("BUF", &["VDD"])
        .pins("UNUSED", &["VDD"])
}

const PRE: &str = "create_supply_net vdd; create_supply_net vss; create_supply_set SS -function {power vdd} -function {ground vss};\ncreate_power_domain PD -elements {u1} -supply {ssh}\ncreate_power_domain PD2 -elements {u2}\n";

fn model(text: &str) -> Model {
    let run = run_in(&format!("{PRE}{text}"), &[], design());
    run.ok().0.clone()
}

fn intent(text: &str) -> Intent {
    let m = model(text);
    let (i, _) = resolve(&m, &design(), 1).unwrap();
    i
}

fn fails(text: &str, code: &str) -> String {
    let m = model(text);
    let d = resolve(&m, &design(), 1).unwrap_err();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

#[test]
fn the_intent_has_the_commands_in_order_with_their_places() {
    let i = intent(
        "create_supply_port VDD\ncreate_logic_port en\ncreate_power_switch sw -output_supply_port {o vdd} -input_supply_port {i vss}\ndefine_power_model pm {}\nname_format -isolation_prefix X_\nset_partial_on_translation FULL_ON\nupf_version 3.1\n",
    );
    assert_eq!(i.top_module, "top");
    assert_eq!(i.files, [std::path::PathBuf::from("/upf/main.upf")]);
    assert_eq!(i.supply_ports[0].item.name, "VDD");
    assert_eq!(i.supply_ports[0].at.line, 4);
    assert_eq!(i.supply_ports[0].scope, HierPath::root());
    assert_eq!(i.logic_ports[0].at.line, 5);
    assert_eq!(i.switches[0].item.name, p("sw"));
    assert_eq!(i.power_models[0].item.name, "pm");
    assert_eq!(i.name_format.isolation_prefix.as_deref(), Some("X_"));
    assert_eq!(i.partial_on, Some(sc_upf::model::PartialOn::FullOn));
    assert_eq!(i.versions[0].item, "3.1");
    // The domains in the order of their paths, with roots, handles and the sets of a handle.
    let names: Vec<_> = i.domains.iter().map(|d| d.domain.name.clone()).collect();
    assert_eq!(names, [p("PD"), p("PD2")]);
    assert_eq!(i.domains[0].roots, [(p("u1"), true)]);
    let handles: Vec<_> = i.domains[0]
        .handles
        .iter()
        .map(|h| h.handle.as_str())
        .collect();
    assert_eq!(handles, ["primary", "ssh"]);
    let i = intent(
        "associate_supply_set SS -handle PD.primary\ncreate_supply_set S3\nassociate_supply_set S3 -handle PD.ssh\n",
    );
    assert_eq!(i.domains[0].handles[0].sets[0].path, p("SS"));
    assert_eq!(i.domains[0].handles[1].sets[0].path, p("S3"));
    assert_eq!(i.domains[1].handles[0].sets, [] as [sc_upf::model::Ref; 0]);
}

#[test]
fn strategies_and_connections_stay_candidates_with_their_class() {
    let i = intent(
        "set_isolation I1 -domain PD -elements {u1/d u1/q[3] u1} -isolation_supply SS\nset_retention R -domain PD -elements {u1 u1/ff1} -retention_condition {n1}\nset_isolation I2 -domain PD2 -isolation_supply SS\nconnect_supply_net vdd -ports {u1/ff1/VDD}\nconnect_supply_net vss -ports {u1/ff1/VSS}\nconnect_supply_net vdd -pg_type primary_power -elements {u1}\nconnect_supply_net vdd -pg_type primary_power -cells {DFF} -domain PD\nconnect_supply_net vdd -pg_type primary_power -cells {DFF}\nconnect_supply_set SS -connect {power primary_power} -elements {u2}\nconnect_supply_set PD.primary -connect {power primary_power}\nconnect_supply_set SS -connect {ground primary_ground}\n",
    );
    // Strategies: by kind, name and domain; a candidate per element with its class.
    let iso: Vec<_> = i
        .strategies
        .iter()
        .filter(|s| s.strategy.kind == StrategyKind::Isolation)
        .collect();
    assert_eq!(iso.len(), 2);
    let c: Vec<_> = iso[0]
        .candidates
        .iter()
        .map(|c| (c.class, c.element))
        .collect();
    assert_eq!(
        c,
        [
            (Granularity::Whole, Some(0)),
            (Granularity::Part, Some(1)),
            (Granularity::Instance, Some(2)),
        ]
    );
    // No elements: the whole domain, one candidate without an element.
    assert_eq!(iso[1].candidates.len(), 1);
    assert_eq!(iso[1].candidates[0].class, Granularity::Domain);
    assert_eq!(iso[1].candidates[0].element, None);
    // A retention strategy also has the transitive class of the hierarchical instance; the
    // element index stays the index of the element.
    let r = &i
        .strategies
        .iter()
        .find(|s| s.strategy.kind == StrategyKind::Retention)
        .unwrap();
    let c: Vec<_> = r.candidates.iter().map(|c| (c.class, c.element)).collect();
    assert_eq!(
        c,
        [
            (Granularity::Instance, Some(0)),
            (Granularity::Transitive, Some(0)),
            (Granularity::Instance, Some(1)),
        ]
    );
    // The strategies of a domain are those with its name.
    assert_eq!(i.domains[0].strategies.len(), 2);
    assert_eq!(i.domains[1].strategies.len(), 1);
    let classes: Vec<_> = i.net_connections.iter().map(|c| c.item.class).collect();
    assert_eq!(
        classes,
        [
            ConnClass::Port,
            ConnClass::Port,
            ConnClass::Instance,
            ConnClass::Region,
            ConnClass::Any,
        ]
    );
    assert!(ConnClass::Part < ConnClass::Port && ConnClass::Region < ConnClass::Any);
    let classes: Vec<_> = i.set_connections.iter().map(|c| c.item.class).collect();
    assert_eq!(
        classes,
        [ConnClass::Instance, ConnClass::Region, ConnClass::Any]
    );
    // Nothing is resolved per port: the commands are as written.
    assert_eq!(
        i.net_connections[0].item.connection.ports,
        [p("u1/ff1/VDD")]
    );
}

#[test]
fn domain_precedence_without_a_unique_answer_is_an_error() {
    // A read already refuses two plain domains for one instance (UPF0046); a model that did not
    // come from a read gets the same answer from the resolution (5.7.2, 5.7.9).
    let mut m = model("");
    for rec in &mut m.commands {
        if let CommandKind::CreateDomain(c) = &mut rec.kind
            && c.name == p("PD2")
        {
            c.elements = Some(vec![p("u1")]);
        }
    }
    let d = resolve(&m, &design(), 1).unwrap_err();
    assert_eq!(codes(&d), ["UPF0046"]);
    assert!(
        d[0].message.contains("`/u1`")
            && d[0].message.contains("`/PD`")
            && d[0].message.contains("`/PD2`")
            && d[0].message.contains("5.7.2"),
        "{}",
        d[0].message
    );
    assert!(
        d[0].message.starts_with("line 3 of /upf/main.upf"),
        "{}",
        d[0].message
    );
    // An atomic domain takes precedence over a plain one for the same instance.
    let mut m = model("");
    for rec in &mut m.commands {
        if let CommandKind::CreateDomain(c) = &mut rec.kind {
            if c.name == p("PD2") {
                c.elements = Some(vec![p("u1")]);
            }
            if c.name == p("PD") {
                c.atomic = true;
            }
        }
    }
    assert!(resolve(&m, &design(), 1).is_ok());
}

fn port_attr<'a>(i: &'a Intent, target: &AttrTarget, name: &str) -> Vec<&'a PortAttr> {
    i.port_attrs
        .iter()
        .filter(|a| a.target == *target && a.name == name)
        .collect()
}

#[test]
fn attribute_precedence_follows_5_7_7() {
    let i = intent(
        "set_port_attributes -model mod_a -ports {d} -attribute {pg A}\nset_port_attributes -elements {u1} -attribute {pg B}\nset_port_attributes -ports {u1/d} -attribute {pg C}\nset_port_attributes -ports {u1/d[3]} -attribute {pg D}\nset_port_attributes -elements {u1} -applies_to inputs -attribute {clamp 1}\nset_port_attributes -elements {u1} -attribute {clamp 0}\nset_port_attributes -model mod_a -attribute {clamp 1}\nset_port_attributes -model mod_a -applies_to outputs -attribute {clamp 0}\n",
    );
    let u1 = AttrTarget::Instance(p("u1"));
    let m = AttrTarget::Model("mod_a".to_owned());
    // Ranks: a part of a named port 8, a named port 7, `-elements` with directions 6 and
    // without 5, a model's named port 3, directions 2, the whole model 1.
    let pg = port_attr(&i, &u1, "pg");
    let got: Vec<_> = pg
        .iter()
        .map(|a| (a.ports.clone(), a.rank, a.value.as_str(), a.except.clone()))
        .collect();
    assert_eq!(
        got,
        [
            (PortSel::All, 5, "B", vec!["d".to_owned()]),
            (
                PortSel::Named {
                    port: "d".to_owned(),
                    part: None
                },
                7,
                "C",
                vec![]
            ),
            (
                PortSel::Named {
                    port: "d".to_owned(),
                    part: Some("[3]".to_owned())
                },
                8,
                "D",
                vec![]
            ),
        ]
    );
    // The model-based entry is below every instance-based one: a consumer takes the highest.
    let pm = port_attr(&i, &m, "pg");
    assert_eq!((pm[0].rank, pm[0].value.as_str()), (3, "A"));
    assert!(pm[0].rank < pg.iter().map(|a| a.rank).min().unwrap());
    // `-applies_to inputs` (6) is above the same elements without it (5) for the inputs; the
    // entry without directions stays for the other directions.
    let cl = port_attr(&i, &u1, "clamp");
    let got: Vec<_> = cl
        .iter()
        .map(|a| (a.rank, a.value.as_str(), a.dirs.clone()))
        .collect();
    assert_eq!(
        got,
        [(6, "1", Some(vec![PortDir::Inputs])), (5, "0", None),]
    );
    let cl = port_attr(&i, &m, "clamp");
    let got: Vec<_> = cl.iter().map(|a| (a.rank, a.value.as_str())).collect();
    assert_eq!(got, [(2, "0"), (1, "1")]);
    assert!(cl.iter().all(|a| a.source == AttrSource::Upf));
    // A part of a port with a higher rank does not take the whole port out of `-elements`.
    let i = intent(
        "set_port_attributes -elements {u1} -attribute {an 1}\nset_port_attributes -ports {u1/d[0]} -attribute {an 1}\n",
    );
    let a = port_attr(&i, &u1, "an");
    assert_eq!(
        a.iter().find(|a| a.ports == PortSel::All).unwrap().except,
        [] as [std::string::String; 0]
    );
    // A repeat with the same value is one entry.
    let i = intent(
        "set_port_attributes -ports {u1/d} -attribute {pg C}\nset_port_attributes -ports {u1/d} -attribute {pg C}\n",
    );
    assert_eq!(i.port_attrs.len(), 1);
    // Two values at the highest precedence for one port are an error (5.7.7).
    let m = fails(
        "set_port_attributes -ports {u1/d} -attribute {pg C}\nset_port_attributes -ports {u1/d} -attribute {pg E}\n",
        "UPF0120",
    );
    assert!(
        m.contains("`pg`")
            && m.contains("`d`")
            && m.contains("`C`")
            && m.contains("`E`")
            && m.contains("rank 7")
            && m.starts_with("line 5 of /upf/main.upf"),
        "{m}"
    );
    // The same value for another rank is not a conflict; a part and the whole port differ.
    intent(
        "set_port_attributes -ports {u1/d} -attribute {pg C}\nset_port_attributes -ports {u1/d[0]} -attribute {pg E}\n",
    );
    // An excluded port is not covered, an excluded instance has no entry.
    let i = intent(
        "set_port_attributes -elements {u1 u2} -exclude_elements {u2} -exclude_ports {u1/q} -attribute {an 1}\n",
    );
    assert_eq!(i.port_attrs.len(), 1);
    assert_eq!(i.port_attrs[0].target, u1);
    assert_eq!(i.port_attrs[0].except, ["q"]);
}

fn design_attr<'a>(i: &'a Intent, target: &AttrTarget, name: &str) -> Vec<&'a DesignAttr> {
    i.design_attrs
        .iter()
        .filter(|a| a.target == *target && a.name == name)
        .collect()
}

#[test]
fn design_attributes_of_an_instance_are_above_those_of_a_model() {
    let i = intent(
        "set_design_attributes -models {mod_a} -attribute {UPF_retention not_required}\nset_design_attributes -elements {u1} -attribute {UPF_retention required}\n",
    );
    let u1 = AttrTarget::Instance(p("u1"));
    let a = design_attr(&i, &u1, "UPF_retention");
    // The attribute the design has is below an attribute of UPF for the instance (5.6, 5.7.7).
    let got: Vec<_> = a
        .iter()
        .map(|a| (a.rank, a.value.as_str(), a.source))
        .collect();
    assert_eq!(
        got,
        [
            (5, "required", AttrSource::Upf),
            // What the HDL gives counts as given for the model (5.6): rank 1.
            (1, "optional", AttrSource::Design)
        ]
    );
    assert_eq!(a[0].at.unwrap().line, 5);
    assert_eq!(a[1].at, None);
    let a = design_attr(&i, &AttrTarget::Model("mod_a".to_owned()), "UPF_retention");
    assert_eq!((a[0].rank, a[0].value.as_str()), (1, "not_required"));
    assert!(a[0].rank < design_attr(&i, &u1, "UPF_retention")[0].rank);
    // The same attribute set again at the same rank: the later value applies, with a note.
    let m = model(
        "set_design_attributes -elements {u2} -attribute {x 1}\nset_design_attributes -elements {u2} -attribute {x 2}\nset_design_attributes -elements {u2} -attribute {x 2}\n",
    );
    let (i, notes) = resolve(&m, &design(), 1).unwrap();
    let x = design_attr(&i, &AttrTarget::Instance(p("u2")), "x");
    assert_eq!(x.len(), 1);
    assert_eq!(x[0].value, "2");
    assert_eq!(codes(&notes), ["UPF0121"]);
    assert!(
        notes[0].message.contains("`x`")
            && notes[0].message.contains("`1`")
            && notes[0].message.contains("`2`")
            && notes[0].message.contains("since line 4"),
        "{}",
        notes[0].message
    );
    // A macro mark is an attribute like the others.
    let i = intent("set_design_attributes -models {mod_a} -is_hard_macro\n");
    let a = design_attr(
        &i,
        &AttrTarget::Model("mod_a".to_owned()),
        "UPF_is_hard_macro",
    );
    assert_eq!(a[0].value, "TRUE");
    // A model that no instance has is noted once, and kept.
    let m = model(
        "set_design_attributes -models {mod_zz} -attribute {a 1}\nset_port_attributes -model mod_zz -attribute {pg x}\nset_design_attributes -models {top} -attribute {a 1}\n",
    );
    let (i, notes) = resolve(&m, &design(), 1).unwrap();
    assert_eq!(codes(&notes), ["UPF0122"]);
    assert!(
        notes[0].message.contains("`mod_zz`") && notes[0].message.starts_with("line 4"),
        "{}",
        notes[0].message
    );
    assert_eq!(
        design_attr(&i, &AttrTarget::Model("mod_zz".to_owned()), "a").len(),
        1
    );
}

#[test]
fn liberty_supply_pins_are_implicit_supply_ports() {
    let run = run_in("", &[], design_cells());
    let m = run.ok().0.clone();
    let (i, notes) = resolve(&m, &design_cells(), 1).unwrap();
    assert_eq!(notes, [] as [craft_api::diag::Diagnostic; 0]);
    // Once per cell the design uses, sorted by cell, pins sorted by name; a cell without a
    // supply pin and a cell no instance has are not there (8.3.1).
    let got: Vec<_> = i
        .implicit_supply
        .iter()
        .map(|c| {
            (
                c.cell.to_string(),
                c.pins
                    .iter()
                    .map(|p| p.name.to_string())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("BUF".to_owned(), vec!["VDD".to_owned()]),
            ("DFF".to_owned(), vec!["VDD".to_owned(), "VSS".to_owned()]),
        ]
    );
    assert_eq!(
        i.implicit_supply[1].pins[0].pg_type.as_ref(),
        "primary_power"
    );
}

#[test]
fn resolve_is_identical_at_1_and_8_threads() {
    // A design of 40 scopes with leaf cells, several domains, strategies and attributes.
    let scopes: Vec<(String, String)> = (0..40)
        .map(|k| (format!("g{k:02}"), "mod_a".to_owned()))
        .collect();
    let build = || {
        let sc: Vec<(&str, &str)> = scopes
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let mut v = View::new("top", &sc, &[]);
        for (k, (s, _)) in scopes.iter().enumerate() {
            v = v
                .leaf(s, "ff", if k % 3 == 0 { "DFF" } else { "BUF" })
                .port(s, "d", Some(Direction::In));
        }
        v.pins("DFF", &["VDD", "VSS"]).pins("BUF", &["VDD"])
    };
    let mut text = String::from(
        "create_supply_net vdd; create_supply_net vss; create_supply_set SS -function {power vdd} -function {ground vss};\n",
    );
    for k in 0..40 {
        let _ = write!(
            text,
            "create_power_domain PD{k:02} -elements {{g{k:02}}} -supply {{h}}\nset_isolation I{k:02} -domain PD{k:02} -elements {{g{k:02}/d}} -isolation_supply SS\nset_port_attributes -ports {{g{k:02}/d}} -attribute {{pg p{k}}}\nset_design_attributes -elements {{g{k:02}}} -attribute {{a{k} {k}}}\nconnect_supply_net vdd -ports {{g{k:02}/ff/VDD}}\n"
        );
    }
    let run = run_in(&text, &[], build());
    let m = run.ok().0.clone();
    let base = resolve(&m, &build(), 1).unwrap();
    for threads in [2, 8, 0] {
        let again = resolve(&m, &build(), threads).unwrap();
        assert_eq!(base.0, again.0, "threads {threads}");
        assert_eq!(base.1.len(), again.1.len());
    }
    let (i, _) = &base;
    assert_eq!(i.domains.len(), 40);
    assert_eq!(i.strategies.len(), 40);
    assert_eq!(i.port_attrs.len(), 40);
    assert_eq!(i.design_attrs.len(), 40);
    assert_eq!(i.implicit_supply.len(), 2);
    // The lists are in a total order.
    let names: Vec<_> = i
        .domains
        .iter()
        .map(|d| d.domain.name.as_flat().to_owned())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
}

#[test]
fn a_scoped_load_is_kept_with_its_module() {
    let f = [("/upf/f.upf", "create_logic_net x\n")];
    let run = run_in("load_upf f.upf -scope {u1 u2}\n", &f, design());
    let m = run.ok().0.clone();
    let (i, _) = resolve(&m, &design(), 1).unwrap();
    let got: Vec<_> = i
        .loads
        .iter()
        .map(|l| (l.instance.clone(), l.module.as_str()))
        .collect();
    assert_eq!(got, [(p("u1"), "mod_a"), (p("u2"), "mod_a")]);
    assert_eq!(i.logic_nets[0].scope, p("u1"));
    assert_eq!(i.logic_nets[1].scope, p("u2"));
    let _ = design().top_module();
}

#[test]
fn the_attributes_of_the_library_come_before_the_file() {
    let v = design()
        .leaf("", "ffx", "DFF")
        .lib_attr("DFF", None, None, "UPF_is_hard_macro", "TRUE")
        .lib_attr("DFF", Some("D"), None, "UPF_related_power_port", "VDD")
        .lib_attr(
            "DFF",
            Some("Q"),
            Some("[1]"),
            "UPF_related_power_port",
            "VDD",
        )
        .lib_attr("DFF", Some("Q"), None, "UPF_related_ground_port", "VSS")
        .lib_attr("UNUSED", None, None, "UPF_is_hard_macro", "TRUE");
    let m = model("set_port_attributes -model DFF -ports {Q} -related_ground_port VSS2\n");
    let (i, _) = resolve(&m, &v, 1).unwrap();
    let dff = AttrTarget::Model("DFF".to_owned());
    // As `set_design_attributes -models` (8.3.1): rank 1, from the library, no command.
    let a = design_attr(&i, &dff, "UPF_is_hard_macro");
    assert_eq!(
        (a[0].rank, a[0].value.as_str(), a[0].source, a[0].at),
        (1, "TRUE", AttrSource::Design, None)
    );
    // A cell that no instance uses gives nothing.
    assert_eq!(
        design_attr(
            &i,
            &AttrTarget::Model("UNUSED".to_owned()),
            "UPF_is_hard_macro"
        ),
        [] as [&sc_upf::intent::DesignAttr; 0]
    );
    // As `set_port_attributes -model -ports`: rank 3 for a pin, 4 for a part of it.
    let a = port_attr(&i, &dff, "UPF_related_power_port");
    let got: Vec<_> = a
        .iter()
        .map(|a| (a.ports.clone(), a.rank, a.source, a.at))
        .collect();
    let named = |port: &str, part: Option<&str>| PortSel::Named {
        port: port.to_owned(),
        part: part.map(str::to_owned),
    };
    assert_eq!(
        got,
        [
            (named("D", None), 3, AttrSource::Design, None),
            (named("Q", Some("[1]")), 4, AttrSource::Design, None),
        ]
    );
    // UPF at the same rank wins over the library, with no conflict.
    let a = port_attr(&i, &dff, "UPF_related_ground_port");
    assert_eq!(a.len(), 1);
    assert_eq!(
        (a[0].value.as_str(), a[0].source),
        ("VSS2", AttrSource::Upf)
    );
}

#[test]
fn a_connection_with_ports_has_a_class_for_each_port() {
    let i = intent(
        "connect_supply_net vdd -ports {u1/ff1/VDD[0] u1/ff1/VSS u1/ff1/VDD[1] u1/ff2/VSS}\n",
    );
    let c: Vec<_> = i
        .net_connections
        .iter()
        .map(|c| {
            (
                c.item.class,
                c.item
                    .connection
                    .ports
                    .iter()
                    .map(|p| p.as_flat().to_owned())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        c,
        [
            (
                ConnClass::Part,
                vec!["u1/ff1/VDD[0]".to_owned(), "u1/ff1/VDD[1]".to_owned()]
            ),
            (
                ConnClass::Port,
                vec!["u1/ff1/VSS".to_owned(), "u1/ff2/VSS".to_owned()]
            ),
        ]
    );
}

#[test]
fn part_selects_that_share_a_bit_at_one_rank_with_two_values_are_a_conflict() {
    let m = fails(
        "set_port_attributes -ports {u1/d[3:0]} -attribute {k a}\nset_port_attributes -ports {u1/d[2]} -attribute {k b}\n",
        "UPF0152",
    );
    assert!(
        m.contains("`d[3:0]`")
            && m.contains("`d[2]`")
            && m.contains("`a`")
            && m.contains("`b`")
            && m.contains("rank 8"),
        "{m}"
    );
    assert!(m.starts_with("line 5 of "), "{m}");
    // A bit in the middle of a range that has another bit between: found through the reach.
    fails(
        "set_port_attributes -ports {u1/d[0:9]} -attribute {k a}\nset_port_attributes -ports {u1/d[1:20]} -attribute {k a}\nset_port_attributes -ports {u1/d[15]} -attribute {k b}\n",
        "UPF0152",
    );
    // No shared bit, the same value, or directions with nothing in common: not a conflict.
    intent(
        "set_port_attributes -ports {u1/d[3:2]} -attribute {k a}\nset_port_attributes -ports {u1/d[1]} -attribute {k b}\n",
    );
    intent(
        "set_port_attributes -ports {u1/d[3:0]} -attribute {k a}\nset_port_attributes -ports {u1/d[2]} -attribute {k a}\n",
    );
    intent(
        "set_port_attributes -ports {u1/d[3:0]} -applies_to inputs -attribute {k a}\nset_port_attributes -ports {u1/d[2]} -applies_to outputs -attribute {k b}\n",
    );
}

#[test]
fn the_intent_round_trips_through_postcard_and_is_the_same_at_any_thread_count() {
    let m = model(
        "set_isolation I1 -domain PD -elements {u1/d u1} -isolation_supply SS\nset_retention R -domain PD -elements {u1 u1/ff1} -retention_condition {n1}\nconnect_supply_net vdd -ports {u1/ff1/VDD}\nconnect_supply_set SS -connect {power primary_power} -elements {u2}\nset_port_attributes -ports {u1/d} -attribute {k a}\nset_design_attributes -elements {u1} -attribute {x 1}\ncreate_power_switch sw -output_supply_port {o vdd} -input_supply_port {i vss} -control_port {c n1} -on_state {on i {c}} -off_state {off {!c}}\ndefine_power_model pm {}\n",
    );
    let v = design().leaf("", "ffx", "DFF").lib_attr(
        "DFF",
        Some("D"),
        None,
        "UPF_related_power_port",
        "VDD",
    );
    let (one, _) = resolve(&m, &v, 1).unwrap();
    let (eight, _) = resolve(&m, &v, 8).unwrap();
    let a = postcard::to_stdvec(&one).unwrap();
    let b = postcard::to_stdvec(&eight).unwrap();
    assert_eq!(a, b);
    let back: Intent = postcard::from_bytes(&a).unwrap();
    assert_eq!(back, one);
    assert!(!one.switches.is_empty() && !one.strategies.is_empty() && !one.port_attrs.is_empty());
    // Another encoding of the same intent is the same bytes.
    assert_eq!(postcard::to_stdvec(&back).unwrap(), a);
}

#[test]
fn a_stored_expression_nests_to_the_limit_and_a_stored_number_is_finite() {
    use sc_upf::expr::{Expr, MAX_NEST};
    use sc_upf::model::Real;
    let deep = |n: usize| {
        let mut e = Expr::Literal(sc_upf::expr::Literal::Number(Real::new(1.0).unwrap()));
        for _ in 0..n {
            e = Expr::Not(Box::new(e));
        }
        postcard::to_stdvec(&e).unwrap()
    };
    for n in [0, 1, 2, MAX_NEST] {
        assert!(postcard::from_bytes::<Expr>(&deep(n)).is_ok(), "depth {n}");
    }
    assert!(postcard::from_bytes::<Expr>(&deep(MAX_NEST + 1)).is_err());
    // Far past the limit: an error, not a stack overflow (variant 0 is `Not`).
    assert!(postcard::from_bytes::<Expr>(&vec![0u8; 2_000_000]).is_err());
    for bits in [f64::NAN, f64::INFINITY, -0.0] {
        let b = postcard::to_stdvec(&bits).unwrap();
        assert!(postcard::from_bytes::<Real>(&b).is_err(), "{bits}");
    }
    let b = postcard::to_stdvec(&1.5f64).unwrap();
    assert_eq!(postcard::from_bytes::<Real>(&b).unwrap().get(), 1.5);
}
