#![allow(clippy::unwrap_used, reason = "test code")]

use super::*;
use crate::fixture::{err, ports, request};

fn built(text: &str) -> Result<Built, Diagnostic> {
    build(&parse(text, "r.toml")?, &ports(), 1000, Some(&request()))
}

fn rules(text: &str) -> PortRules {
    built(text).unwrap().rules
}

#[test]
fn every_rule_kind_is_read() {
    let r = rules(
        r#"
[[group]]
name = "data"
ports = ["d[*]"]
ordered = true

[[region]]
groups = ["data"]
edge = "left"
from_um = 0.01
to_um = 0.05

[[region]]
ports = ["p1", "p0"]
edge = "bottom"
from_um = 0.0
to_um = 0.1

[[mirror]]
ports = ["tx_p", "tx_n"]

[[exclude]]
edge = "top"
from_um = 0.0
to_um = 0.03

[[layer]]
ports = ["p0"]
layers = ["met3"]
"#,
    );
    assert_eq!(
        r.groups,
        [Group {
            name: "data".into(),
            ports: vec!["d[0]".into(), "d[1]".into(), "d[2]".into(), "d[3]".into()],
            ordered: true,
        }]
    );
    assert_eq!(r.regions[0].ports, r.groups[0].ports);
    assert_eq!(
        r.regions[0].interval,
        Interval {
            edge: Edge::Left,
            from: 10,
            to: 50
        }
    );
    // Names keep the order of the rule.
    assert_eq!(r.regions[1].ports, ["p1", "p0"]);
    assert_eq!(
        r.mirrors,
        [Mirror {
            a: "tx_p".into(),
            b: "tx_n".into()
        }]
    );
    assert_eq!(
        r.excluded,
        [Interval {
            edge: Edge::Top,
            from: 0,
            to: 30
        }]
    );
    assert_eq!(
        r.layers,
        [LayerRule {
            ports: vec!["p0".into()],
            layers: vec!["met3".into()]
        }]
    );
    assert!(r.has_port_rules());
    assert_eq!(r.validate(), Ok(()));
}

#[test]
fn an_empty_file_has_no_rule() {
    let b = built("").unwrap();
    assert_eq!(b.rules, PortRules::default());
    assert!(!b.rules.has_port_rules());
    assert_eq!(b.geometry, None);
}

#[test]
fn a_pattern_takes_its_matches_in_port_order() {
    let r = rules("[[group]]\nname = \"g\"\nports = [\"p?\"]\nordered = false\n");
    assert_eq!(r.groups[0].ports.len(), 10);
    assert_eq!(r.groups[0].ports[0], "p0");
    assert_eq!(r.groups[0].ports[9], "p9");
}

#[test]
fn an_unknown_key_a_missing_key_or_a_wrong_type_is_pin0008() {
    for (text, cause) in [
        (
            "[[group]]\nname = \"g\"\nports = [\"p0\"]\n",
            "missing field `ordered`",
        ),
        (
            "[[group]]\nname = \"g\"\nports = [\"p0\"]\nordered = true\nspan = 3\n",
            "unknown field `span`",
        ),
        (
            "[[region]]\nports = [\"p0\"]\nedge = \"middle\"\nfrom_um = 0.0\nto_um = 1.0\n",
            "unknown variant `middle`",
        ),
        ("[[pins]]\n", "unknown field `pins`"),
        ("[[mirror]]\nports = \"p0\"\n", "invalid type"),
    ] {
        let (code, msg) = err(built(text));
        assert_eq!(code, "PIN0008", "{text}");
        assert!(
            msg.starts_with("pin rule file r.toml does not parse: "),
            "{msg}"
        );
        assert!(msg.contains(cause), "{text}: {msg}");
    }
}

#[test]
fn a_name_without_a_port_is_pin0009() {
    for text in [
        "[[group]]\nname = \"g\"\nports = [\"q*\"]\nordered = false\n",
        "[[mirror]]\nports = [\"tx_p\", \"rx\"]\n",
        "[[layer]]\nports = [\"p0[1]\"]\nlayers = [\"met1\"]\n",
    ] {
        let (code, msg) = err(built(text));
        assert_eq!(code, "PIN0009", "{text}");
        assert!(
            msg.contains("which matches no port of the top module"),
            "{msg}"
        );
    }
}

#[test]
fn a_port_in_two_rules_of_one_kind_is_pin0010() {
    let (code, msg) = err(built(
        "[[group]]\nname = \"a\"\nports = [\"p0\", \"p1\"]\nordered = false\n[[group]]\nname = \"b\"\nports = [\"p1\"]\nordered = false\n",
    ));
    assert_eq!(code, "PIN0010");
    assert_eq!(
        msg,
        "port p1 is in group a and in group b; a port is in at most one group; merge the rules or drop the port from one"
    );
    for text in [
        "[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.0\nto_um = 0.05\n[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.05\nto_um = 0.09\n",
        "[[mirror]]\nports = [\"p0\", \"p1\"]\n[[mirror]]\nports = [\"p2\", \"p1\"]\n",
        "[[layer]]\nports = [\"p0\"]\nlayers = [\"met1\"]\n[[layer]]\nports = [\"p*\"]\nlayers = [\"met2\"]\n",
    ] {
        let (code, msg) = err(built(text));
        assert_eq!(code, "PIN0010", "{text}");
        assert!(msg.contains("a port is in at most one"), "{msg}");
    }
    // Once by name and once through a group, or twice by name, in one rule.
    let (code, msg) = err(built(
        "[[group]]\nname = \"g\"\nports = [\"p0\"]\nordered = false\n[[layer]]\ngroups = [\"g\"]\nports = [\"p0\"]\nlayers = [\"met1\"]\n",
    ));
    assert_eq!(code, "PIN0010");
    assert!(msg.starts_with("layer rule 1 names port p0 twice"), "{msg}");
    let (code, msg) = err(built(
        "[[group]]\nname = \"g\"\nports = [\"p0\", \"p*\"]\nordered = false\n",
    ));
    assert_eq!(
        (code.as_str(), msg.as_str()),
        (
            "PIN0010",
            "group g names port p0 twice; name each port once"
        )
    );
}

#[test]
fn a_value_out_of_range_is_pin0011() {
    for (text, part) in [
        (
            "[[exclude]]\nedge = \"top\"\nfrom_um = 0.05\nto_um = 0.05\n",
            "excluded interval 1 runs from 0.05 to 0.05 um",
        ),
        (
            "[[exclude]]\nedge = \"top\"\nfrom_um = -0.01\nto_um = 0.05\n",
            "runs from -0.01 to 0.05 um",
        ),
        (
            "[[exclude]]\nedge = \"top\"\nfrom_um = 0.0001\nto_um = 0.05\n",
            "whole numbers of DBU (1000 per micron)",
        ),
        (
            "[[exclude]]\nedge = \"top\"\nfrom_um = 0.0\nto_um = 1e9\n",
            "within the coordinate range",
        ),
        (
            "[[region]]\nports = [\"p0\"]\nedge = \"top\"\nfrom_um = 0.06\nto_um = 0.05\n",
            "edge interval rule 1 runs from 0.06 to 0.05 um",
        ),
        (
            "[[region]]\nedge = \"top\"\nfrom_um = 0.0\nto_um = 0.05\n",
            "edge interval rule 1 names no port and no group",
        ),
        (
            "[[group]]\nname = \"\"\nports = [\"p0\"]\nordered = true\n",
            "a group has an empty name",
        ),
        (
            "[[group]]\nname = \"g\"\nports = []\nordered = true\n",
            "group g names no port",
        ),
        (
            "[[group]]\nname = \"g\"\nports = [\"p0\"]\nordered = true\n[[group]]\nname = \"g\"\nports = [\"p1\"]\nordered = true\n",
            "two groups are named g",
        ),
        (
            "[[mirror]]\nports = [\"p0\"]\n",
            "mirrored pair 1 names 1 ports (p0); a mirrored pair names exactly two",
        ),
        ("[[mirror]]\nports = [\"d*\"]\n", "names 4 ports"),
        (
            "[[layer]]\nports = [\"p0\"]\nlayers = []\n",
            "layer rule 1 names no layer",
        ),
        (
            "[[layer]]\nports = [\"p0\"]\nlayers = [\"met1\", \"met1\"]\n",
            "layer rule 1 names layer met1 twice",
        ),
    ] {
        let (code, msg) = err(built(text));
        assert_eq!(code, "PIN0011", "{text}: {msg}");
        assert!(msg.contains(part), "{text}: {msg}");
    }
}

#[test]
fn an_undefined_group_is_pin0012() {
    let (code, msg) = err(built(
        "[[region]]\ngroups = [\"bus\"]\nedge = \"top\"\nfrom_um = 0.0\nto_um = 0.05\n",
    ));
    assert_eq!(
        (code.as_str(), msg.as_str()),
        (
            "PIN0012",
            "edge interval rule 1 names group bus, which the file does not define"
        )
    );
}

#[test]
fn a_layer_outside_the_lists_is_pin0013() {
    let (code, msg) = err(built("[[layer]]\nports = [\"p0\"]\nlayers = [\"met4\"]\n"));
    assert_eq!(code, "PIN0013");
    assert_eq!(
        msg,
        "layer rule 1 names met4, which is in neither pin layer list (io_layers_horizontal: met2; io_layers_vertical: met1, met3); add it to a list or drop it from the rule"
    );
}

#[test]
fn a_layer_rule_without_geometry_is_pin0015() {
    let text = "[[layer]]\nports = [\"p0\"]\nlayers = [\"met1\"]\n";
    let (code, msg) = err(build(&parse(text, "r.toml").unwrap(), &ports(), 1000, None));
    assert_eq!(code, "PIN0015");
    assert!(
        msg.contains("run floorplan.init first or give the geometry table"),
        "{msg}"
    );
    // The geometry table of the file serves.
    let with = format!(
        "[geometry]\nio_layers_horizontal = [\"met2\"]\nio_layers_vertical = [\"met1\"]\n{text}"
    );
    let b = build(&parse(&with, "r.toml").unwrap(), &ports(), 1000, None).unwrap();
    assert_eq!(b.rules.layers.len(), 1);
}

#[test]
fn the_geometry_table_settles_its_defaults_with_notes() {
    let b = built(
        "[geometry]\nio_layers_horizontal = [\"met2\"]\nio_layers_vertical = [\"met1\"]\nio_corner_keepout_um = -0.0\n",
    )
    .unwrap();
    let g = b.geometry.unwrap();
    assert_eq!(g.boundary, Some(PinBoundary::Die));
    assert_eq!(g.min_spacing_tracks, Some(2));
    assert!(g.corner_keepout_um.unwrap().is_sign_positive());
    let codes: Vec<&str> = b.notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["PIN0001", "PIN0001"]);
    // The rules of a table that names the layers of this file, not the stored ones.
    let b = built(
        "[geometry]\nio_layers_horizontal = [\"met4\"]\nio_layers_vertical = [\"met1\"]\nio_edge = \"core\"\nio_min_spacing_tracks = 3\n[[layer]]\nports = [\"p0\"]\nlayers = [\"met4\"]\n",
    )
    .unwrap();
    assert_eq!(b.notes, [] as [Diagnostic; 0]);
    assert_eq!(b.rules.layers[0].layers, ["met4"]);
    let (code, _) = err(built(
        "[geometry]\nio_layers_horizontal = []\nio_layers_vertical = [\"met1\"]\n",
    ));
    assert_eq!(code, "PIN0005");
}

#[test]
fn contradicting_rules_are_pin0014() {
    for (text, part) in [
        (
            "[[region]]\nports = [\"p0\"]\nedge = \"top\"\nfrom_um = 0.01\nto_um = 0.03\n[[exclude]]\nedge = \"top\"\nfrom_um = 0.0\nto_um = 0.02\n[[exclude]]\nedge = \"top\"\nfrom_um = 0.021\nto_um = 0.04\n",
            "edge interval rule 1 (top edge from 10 to 30 DBU) lies inside the excluded intervals of its edge",
        ),
        (
            "[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.01\nto_um = 0.03\n[[layer]]\nports = [\"p0\"]\nlayers = [\"met1\"]\n",
            "port p0 is in edge interval rule 1 on the left edge, whose layers are met2, and in layer rule 1, which allows met1 only",
        ),
        (
            "[[group]]\nname = \"g\"\nports = [\"p0\", \"p1\"]\nordered = false\n[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.01\nto_um = 0.03\n[[region]]\nports = [\"p1\"]\nedge = \"right\"\nfrom_um = 0.01\nto_um = 0.03\n",
            "group g is placed on one edge, and its ports are in edge intervals of different edges (p1 on the right edge, p0 on the left edge)",
        ),
        (
            "[[group]]\nname = \"g\"\nports = [\"tx_p\", \"tx_n\"]\nordered = false\n[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n",
            "mirrored pair 1 (tx_p, tx_n) needs opposite edges, and both ports are in group g",
        ),
        (
            "[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n[[region]]\nports = [\"tx_p\"]\nedge = \"left\"\nfrom_um = 0.01\nto_um = 0.03\n[[region]]\nports = [\"tx_n\"]\nedge = \"top\"\nfrom_um = 0.01\nto_um = 0.03\n",
            "mirrored pair 1 needs opposite edges, and tx_p is in an interval of the left edge, tx_n of the top edge",
        ),
    ] {
        let (code, msg) = err(built(text));
        assert_eq!(code, "PIN0014", "{text}: {msg}");
        assert!(msg.contains(part), "{msg}");
    }
}

#[test]
fn rules_that_fit_together_are_kept() {
    // Excluded intervals with a gap leave room; a group in one interval; a pair on opposite
    // edges; a layer of the interval's edge.
    let r = rules(
        "[[region]]\nports = [\"p0\"]\nedge = \"top\"\nfrom_um = 0.01\nto_um = 0.03\n[[exclude]]\nedge = \"top\"\nfrom_um = 0.0\nto_um = 0.02\n[[exclude]]\nedge = \"top\"\nfrom_um = 0.022\nto_um = 0.04\n[[layer]]\nports = [\"p0\"]\nlayers = [\"met2\", \"met3\"]\n[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n[[region]]\nports = [\"tx_p\"]\nedge = \"left\"\nfrom_um = 0.01\nto_um = 0.03\n[[region]]\nports = [\"tx_n\"]\nedge = \"right\"\nfrom_um = 0.01\nto_um = 0.03\n",
    );
    assert_eq!(r.regions.len(), 3);
}
