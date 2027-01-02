#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::Point;
use craft_core::id::{FootprintId, SiteId};
use craft_db::library::io::{ClassSub, MasterIo, PinPad};
use craft_db::library::{
    DelayKind, DesignRules, Master, MasterClass, MasterPin, PinDirection, PinThresholds, PinUse,
    RouteRules, Site, SiteClass, Symmetry, Thresholds, WireLoads,
};

use super::*;
use crate::file::parse;
use crate::fixture::ports;

fn pin(name: &str, use_: PinUse, pad: Option<PinPad>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.to_owned(),
        direction: PinDirection::Inout,
        use_,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: None,
        three_state: None,
        shapes: Vec::new(),
        thresholds: PinThresholds::default(),
        max_fanout: None,
        fanout_load: None,
        pad,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

/// A `pg_pin` marked as the pad, on a supply named `volt` of `volts` volts.
fn rail_pin(name: &str, use_: PinUse, volt: &str, volts: f64) -> MasterPin {
    let mut p = pin(
        name,
        use_,
        Some(PinPad {
            is_pad: true,
            ..PinPad::default()
        }),
    );
    p.supply = Some(craft_db::library::PinSupply {
        pg_type: if use_ == PinUse::Power {
            craft_db::library::PgType::PrimaryPower
        } else {
            craft_db::library::PgType::PrimaryGround
        },
        voltage_name: Some(volt.to_owned()),
        volts: Some(volts),
        pg_function: None,
        switch_function: None,
        related_bias: None,
        std_cell_main_rail: false,
        direction: None,
        permit_power_down: None,
    });
    p
}

fn master(
    name: &str,
    class: MasterClass,
    sub: Option<ClassSub>,
    width: i32,
    site: Option<u32>,
    pins: Vec<MasterPin>,
) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.to_owned(),
        class,
        size: Point { x: width, y: 2000 },
        site: site.map(SiteId::new),
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: sub.map(|s| MasterIo {
            sub: Some(s),
            ..MasterIo::default()
        }),
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// What the test library holds besides the cells.
#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per feature of the test library"
)]
struct Kit {
    /// The pads name a site of this width.
    site: Option<i32>,
    /// A second pad names a site of another width.
    second_site: bool,
    /// The ground pads exist.
    grounds: bool,
    /// The spacers exist.
    spacers: bool,
    /// The supply pads have no Liberty supplies: only their LEF pins.
    lef_only: bool,
}

const KIT: Kit = Kit {
    site: Some(1000),
    second_site: false,
    grounds: true,
    spacers: true,
    lef_only: false,
};

/// A library: a signal pad powered from `VDDIO`, supply pads for core power (`vdd_pad`), I/O power
/// (`vddio_pad`, which the signal pad is powered from, so its domain is decided), core ground
/// and I/O ground, a corner, two spacers (candidates corner, filler, break), a bond pad and a
/// core cell.
#[allow(clippy::too_many_lines, reason = "one list of cells")]
fn library(k: Kit) -> Library {
    let rail = |n: &str, u: PinUse, v: f64| {
        if k.lef_only {
            pin(n, u, None)
        } else {
            rail_pin(n, u, n, v)
        }
    };
    let site = k.site.map(|_| 0);
    let sig = master(
        "sig",
        MasterClass::Pad,
        Some(ClassSub::PadInout),
        20_000,
        site,
        vec![
            {
                let mut p = pin(
                    "PAD",
                    PinUse::Signal,
                    Some(PinPad {
                        is_pad: true,
                        ..PinPad::default()
                    }),
                );
                p.related.power = Some(1);
                p.related.ground = Some(2);
                p
            },
            rail("VDDIO", PinUse::Power, 3.3),
            rail("VSSIO", PinUse::Ground, 0.0),
        ],
    );
    let mut ms = vec![
        sig,
        master(
            "vdd_pad",
            MasterClass::Pad,
            Some(ClassSub::PadPower),
            20_000,
            site,
            vec![rail("VDD", PinUse::Power, 1.8)],
        ),
        master(
            "vddio_pad",
            MasterClass::Pad,
            Some(ClassSub::PadPower),
            20_000,
            if k.second_site { Some(1) } else { site },
            vec![rail("VDDIO", PinUse::Power, 3.3)],
        ),
        master(
            "corner",
            MasterClass::Endcap,
            Some(ClassSub::EndcapTopLeft),
            50_000,
            None,
            vec![],
        ),
        master("cover", MasterClass::Cover, None, 70_000, None, vec![]),
        master("inv", MasterClass::Core, None, 1000, None, vec![]),
        master("slice", MasterClass::Block, None, 1000, None, vec![]),
    ];
    if k.grounds {
        ms.push(master(
            "vss_pad",
            MasterClass::Pad,
            Some(ClassSub::PadPower),
            20_000,
            site,
            vec![rail("VSS", PinUse::Ground, 0.0)],
        ));
        ms.push(master(
            "vssio_pad",
            MasterClass::Pad,
            Some(ClassSub::PadPower),
            20_000,
            site,
            vec![rail("VSSIO", PinUse::Ground, 0.0)],
        ));
    }
    if k.spacers {
        for (n, w) in [("fill20", 20_000), ("fill5", 5000), ("fill1", 1000)] {
            ms.push(master(
                n,
                MasterClass::Pad,
                Some(ClassSub::PadSpacer),
                w,
                None,
                vec![],
            ));
        }
    }
    ms.sort_by(|a, b| a.name.cmp(&b.name));
    let sites = match k.site {
        Some(w) => {
            let site = |name: &str, w: i32| Site {
                name: name.to_owned(),
                class: SiteClass::Pad,
                size: Point { x: w, y: 2000 },
                symmetry: Symmetry::default(),
            };
            let mut v = vec![site("iosite", w)];
            if k.second_site {
                v.push(site("iosite2", w * 2));
            }
            v
        }
        None => Vec::new(),
    };
    Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        name: "t".to_owned(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Liberty,
        ref_slew: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites,
        masters: ms,
        families: Vec::new(),
        footprints: Vec::new(),
        thresholds: Thresholds::default(),
        source_units: None,
        route: RouteRules::default(),
        design_rules: DesignRules::default(),
        wire_loads: WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
    }
}

fn run_with(text: &str, lib: &Library, existing: &[&str]) -> Result<IoBuilt, Diagnostic> {
    let file = parse(text, "r.toml").unwrap();
    let existing: BTreeSet<String> = existing.iter().map(|s| (*s).to_owned()).collect();
    build(
        &file,
        &ports(),
        1000,
        &PortRules::default(),
        &[lib],
        &existing,
    )
}

fn run(text: &str) -> Result<IoBuilt, Diagnostic> {
    run_with(text, &library(KIT), &[])
}

fn fail(text: &str) -> (String, String) {
    let e = run(text).unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

const FULL: &str = r#"
[io]
offset_um = 2.0

[io_cells]
corner = "fill20"
fillers = ["fill20", "fill5", "fill1"]
bond_pad = "cover"
core_power = "vdd_pad"
core_ground = "vss_pad"
io_power = "vddio_pad"
io_ground = "vssio_pad"

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"
io_power = "VDDIO"
io_ground = "VSS"

[io_ring_nets]
VDD = "VDD"
VSS = "VSS"
VDDIO = "VDDIO"
VSSIO = "VSS"

[[io_group]]
name = "bus"
guide = "left"
ports = ["d[*]"]
ordered = true
spacing = "pitch"
pitch_um = 30.0
from_um = 5.0
to_um = 400.0

[[io_group]]
name = "ctl"
guide = "top"
ports = ["p0", "p1"]
ordered = true
spacing = "even"

[[io_pad]]
port = "p9"
guide = "bottom"
at_um = 100.0

[[io_supply]]
name = "vdd0"
role = "core_power"
guide = "left"
after = "d[3]"

[[io_supply]]
name = "vss0"
role = "core_ground"
guide = "left"
after = "vdd0"

[[io_supply]]
name = "vddio0"
role = "io_power"
guide = "bottom"
at_um = 200.0
"#;

fn notes(b: &IoBuilt) -> Vec<(String, String)> {
    b.notes
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

#[test]
fn every_io_table_is_read() {
    let b = run(FULL).unwrap();
    let io = b.rules.clone().unwrap();
    assert_eq!(io.offset, 2000);
    assert_eq!(io.slot, None);
    assert_eq!(io.cells.corner.as_deref(), Some("fill20"));
    assert_eq!(io.cells.fillers, ["fill20", "fill5", "fill1"]);
    assert_eq!(io.cells.bond_pad.as_deref(), Some("cover"));
    assert_eq!(io.supply_cell(SupplyRole::IoGround), Some("vssio_pad"));
    assert_eq!(io.net(SupplyRole::CoreGround), Some("VSS"));
    assert_eq!(io.net(SupplyRole::IoGround), Some("VSS"));
    assert_eq!(io.net(SupplyRole::IoPower), Some("VDDIO"));
    assert_eq!(io.groups.len(), 2);
    let bus = &io.groups[0];
    assert_eq!(bus.ports, ["d[0]", "d[1]", "d[2]", "d[3]"]);
    assert_eq!(bus.guide, "left");
    assert_eq!(bus.spacing, Spacing::Pitch(30_000));
    assert_eq!((bus.from, bus.to), (Some(5000), Some(400_000)));
    assert!(bus.ordered);
    assert_eq!(io.groups[1].spacing, Spacing::Even);
    assert_eq!(
        io.pads,
        [IoPad {
            port: "p9".into(),
            guide: "bottom".into(),
            at: 100_000
        }]
    );
    assert_eq!(io.supplies.len(), 3);
    assert_eq!(io.supplies[0].place, SupplyPlace::After("d[3]".into()));
    assert_eq!(io.supplies[2].place, SupplyPlace::At(200_000));
    // The pads name a site of 1000 DBU: no note.
    assert_eq!(notes(&b), []);
}

#[test]
fn a_file_without_io_tables_has_no_io_rules() {
    let b = run("").unwrap();
    assert_eq!(b.rules, None);
    assert_eq!(notes(&b), []);
}

#[test]
fn io_tables_without_the_io_table_are_refused() {
    let (code, msg) = fail("[io_supply_nets]\ncore_power = \"VDD\"\n");
    assert_eq!(code, "PIN0044");
    assert!(
        msg.contains("no io table") && msg.contains("offset_um"),
        "{msg}"
    );
}

#[test]
fn an_unknown_guide_lists_the_guides() {
    let (code, msg) = fail(
        "[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"p0\"\nguide = \"diagonal\"\nat_um = 1.0\n",
    );
    assert_eq!(code, "PIN0045");
    assert!(
        msg.contains("io_pad 1")
            && msg.contains("diagonal")
            && msg.contains("bottom, right, top, left"),
        "{msg}"
    );
}

#[test]
fn bad_values_name_the_table_and_the_key() {
    let group = |extra: &str| {
        format!(
            "[io]\noffset_um = 0.0\n[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\"]\nordered = true\n{extra}"
        )
    };
    let cases: Vec<(String, &str)> = vec![
        ("[io]\noffset_um = -1.0\n".into(), "offset_um"),
        ("[io]\noffset_um = 0.0004\n".into(), "whole number of DBU"),
        ("[io]\noffset_um = 0.0\nslot_um = 0.0\n".into(), "slot_um"),
        (group("spacing = \"pitch\"\n"), "no pitch_um"),
        (group("spacing = \"even\"\npitch_um = 3.0\n"), "only spacing = \"pitch\""),
        (
            group("spacing = \"pitch\"\npitch_um = 0.0\n"),
            "pitch_um = 0",
        ),
        (
            group("spacing = \"even\"\nfrom_um = 9.0\nto_um = 3.0\n"),
            "runs from 9 to 3 um",
        ),
        (
            group("spacing = \"even\"\n[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p1\"]\nordered = true\nspacing = \"even\"\n"),
            "two io_group tables are named g",
        ),
        (
            "[io]\noffset_um = 0.0\n[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = []\nordered = true\nspacing = \"even\"\n".into(),
            "io_group g names no port",
        ),
        (
            "[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"d[*]\"\nguide = \"top\"\nat_um = 0.0\n".into(),
            "an io_pad names exactly one",
        ),
        (
            "[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = -2.0\n".into(),
            "at_um = -2",
        ),
        (
            "[io]\noffset_um = 0.0\n[io_cells]\nfillers = []\n".into(),
            "fillers is empty",
        ),
        (
            "[io]\noffset_um = 0.0\n[io_cells]\nfillers = [\"fill1\", \"fill1\"]\n".into(),
            "fillers names fill1 twice",
        ),
        (
            "[io]\noffset_um = 0.0\n[io_supply_nets]\nio_power = \"\"\n".into(),
            "io_power is an empty name",
        ),
    ];
    for (text, want) in cases {
        let (code, msg) = fail(&text);
        assert_eq!(code, "PIN0046", "{want}: {msg}");
        assert!(msg.contains(want), "want {want}: {msg}");
    }
}

fn supply(name: &str, guide: &str, place: &str) -> String {
    format!(
        "[[io_supply]]\nname = \"{name}\"\nrole = \"core_power\"\nguide = \"{guide}\"\n{place}\n"
    )
}

fn with_supplies(groups: &str, supplies: &[String]) -> String {
    format!(
        "[io]\noffset_um = 0.0\n[io_supply_nets]\ncore_power = \"VDD\"\n[io_ring_nets]\nVDD = \"VDD\"\nVDDIO = \"VDD\"\n{groups}{}",
        supplies.concat()
    )
}

const ORDERED: &str = "[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\", \"p1\"]\nordered = true\nspacing = \"even\"\n";
const LOOSE: &str = "[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\", \"p1\"]\nordered = false\nspacing = \"even\"\n";

#[test]
fn a_supply_has_exactly_one_place() {
    for place in ["", "after = \"p0\"\nat_um = 3.0"] {
        let (code, msg) = fail(&with_supplies(ORDERED, &[supply("s", "top", place)]));
        assert_eq!(code, "PIN0046", "{msg}");
        assert!(
            msg.contains("io_supply s needs exactly one of after and at_um"),
            "{msg}"
        );
    }
}

#[test]
fn a_bad_after_names_the_supply_and_the_cause() {
    let cases: Vec<(String, &str)> = vec![
        (
            with_supplies(ORDERED, &[supply("s", "top", "after = \"s\"")]),
            "io_supply s is after itself",
        ),
        (
            with_supplies(ORDERED, &[supply("s", "top", "after = \"nowhere\"")]),
            "after nowhere, which is neither a pad port",
        ),
        (
            with_supplies(ORDERED, &[supply("s", "left", "after = \"p0\"")]),
            "on the left guide and after p0, which is on the top guide",
        ),
        (
            with_supplies(LOOSE, &[supply("s", "top", "after = \"p0\"")]),
            "p0, which is in an io_group that is not ordered",
        ),
        (
            with_supplies(
                ORDERED,
                &[
                    supply("s", "top", "after = \"p0\""),
                    supply("t", "top", "after = \"p0\""),
                ],
            ),
            "io_supply s and io_supply t are both directly after p0",
        ),
        (
            with_supplies(
                ORDERED,
                &[
                    supply("s", "top", "after = \"t\""),
                    supply("t", "top", "after = \"s\""),
                ],
            ),
            "leads back to it",
        ),
    ];
    for (text, want) in cases {
        let (code, msg) = fail(&text);
        assert_eq!(code, "PIN0047", "{want}: {msg}");
        assert!(msg.contains(want), "want {want}: {msg}");
    }
}

#[test]
fn a_supply_chain_ending_at_a_position_is_fine() {
    let text = with_supplies(
        ORDERED,
        &[
            supply("s", "top", "after = \"t\""),
            supply("t", "top", "at_um = 7.0"),
        ],
    );
    run(&text).unwrap();
}

#[test]
fn a_pad_port_has_one_pad() {
    let two_groups = format!(
        "[io]\noffset_um = 0.0\n{ORDERED}[[io_group]]\nname = \"h\"\nguide = \"left\"\nports = [\"p1\"]\nordered = true\nspacing = \"even\"\n"
    );
    let (code, msg) = fail(&two_groups);
    assert_eq!(code, "PIN0048");
    assert!(
        msg.contains("pad port p1 is in io_group g and in io_group h"),
        "{msg}"
    );
    let pad_too = format!(
        "[io]\noffset_um = 0.0\n{ORDERED}[[io_pad]]\nport = \"p0\"\nguide = \"left\"\nat_um = 0.0\n"
    );
    let (code, msg) = fail(&pad_too);
    assert_eq!(code, "PIN0048");
    assert!(msg.contains("p0 is in io_group g and in io_pad 1"), "{msg}");
}

#[test]
fn a_pad_port_in_a_pin_rule_is_refused() {
    let file = parse(&format!("[io]\noffset_um = 0.0\n{ORDERED}"), "r.toml").unwrap();
    let rules = PortRules {
        groups: vec![crate::ports::Group {
            name: "data".into(),
            ports: vec!["p1".into(), "p2".into()],
            ordered: false,
        }],
        ..PortRules::default()
    };
    let e = build(
        &file,
        &ports(),
        1000,
        &rules,
        &[&library(KIT)],
        &BTreeSet::new(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0049");
    assert!(
        e.message
            .contains("pad port p1 (io_group g) is also in group data"),
        "{}",
        e.message
    );
}

#[test]
fn an_unknown_pad_port_is_pin0009() {
    let (code, msg) =
        fail("[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"nope\"\nguide = \"top\"\nat_um = 0.0\n");
    assert_eq!(code, "PIN0009");
    assert!(msg.contains("io_pad 1 names nope"), "{msg}");
}

#[test]
fn a_supply_pad_name_that_an_instance_has_is_refused() {
    let text = with_supplies(ORDERED, &[supply("u_core", "top", "at_um = 5.0")]);
    let e = run_with(&text, &library(KIT), &["u_core"]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0050");
    assert!(e.message.contains("instance named u_core"), "{}", e.message);
}

#[test]
fn a_supply_pad_with_the_name_of_a_pad_port_is_refused() {
    let text = with_supplies(ORDERED, &[supply("p0", "top", "at_um = 5.0")]);
    let (code, msg) = fail(&text);
    assert_eq!(code, "PIN0061");
    assert!(
        msg.contains("io_supply p0 has the name of the pad port p0 (io_group g)"),
        "{msg}"
    );
}

fn cells(body: &str) -> String {
    format!("[io]\noffset_um = 0.0\n[io_cells]\n{body}")
}

#[test]
fn a_cell_that_is_no_io_cell_is_refused() {
    for (key, body, want) in [
        (
            "corner",
            "corner = \"nowhere\"",
            "which no library of the design has",
        ),
        (
            "core_power",
            "core_power = \"inv\"",
            "which is a cell of the core rows (LEF class CORE)",
        ),
    ] {
        let (code, msg) = fail(&cells(body));
        assert_eq!(code, "PIN0051", "{msg}");
        assert!(
            msg.contains(&format!("io_cells {key}")) && msg.contains(want),
            "{msg}"
        );
    }
    // A cell of the core rows is never a corner, filler or bond pad.
    for (key, body) in [
        ("corner", "corner = \"inv\""),
        ("fillers", "fillers = [\"inv\"]"),
        ("bond_pad", "bond_pad = \"inv\""),
    ] {
        let (code, msg) = fail(&cells(body));
        assert_eq!(code, "PIN0051", "{msg}");
        assert!(
            msg.contains(&format!("io_cells {key} names inv"))
                && msg.contains("cell of the core rows (LEF class CORE)"),
            "{msg}"
        );
    }
    // A cell with no I/O marker at all may be named for the corner, the fillers or the bond
    // pad: the file decides its role (a filler slice drawn as a block has no marker).
    for body in [
        "corner = \"slice\"",
        "fillers = [\"slice\"]",
        "bond_pad = \"slice\"",
    ] {
        run(&cells(body)).unwrap();
    }
}

#[test]
fn a_role_outside_the_candidates_gives_both() {
    // Decided: a signal pad is no corner.
    let (code, msg) = fail(&cells("corner = \"sig\""));
    assert_eq!(code, "PIN0052");
    assert!(
        msg.contains("io_cells corner names sig")
            && msg.contains("signal pad (decided by a library marker)")
            && msg.contains("needs a corner"),
        "{msg}"
    );
    // Candidates: a spacer is corner, filler or break, not a bond pad.
    let (code, msg) = fail(&cells("bond_pad = \"fill1\""));
    assert_eq!(code, "PIN0052");
    assert!(
        msg.contains("one of corner, filler, break (no marker decides)")
            && msg.contains("needs a bond pad"),
        "{msg}"
    );
    // A supply role needs a pin of its polarity.
    let (code, msg) = fail(&cells("io_ground = \"vddio_pad\""));
    assert_eq!(code, "PIN0052");
    assert!(msg.contains("has no ground pin"), "{msg}");
    let (code, msg) = fail(&cells("fillers = [\"fill1\", \"corner\"]"));
    assert_eq!(code, "PIN0052");
    assert!(msg.contains("io_cells fillers names corner"), "{msg}");
    // A name inside the candidates is accepted.
    run(&cells(
        "corner = \"fill20\"\nfillers = [\"fill1\"]\nbond_pad = \"cover\"",
    ))
    .unwrap();
}

#[test]
fn a_decided_hint_that_the_file_overrides_is_a_warning() {
    // `vddio_pad` powers the signal pad, so the library puts it in the I/O ring.
    let b = run(&cells("core_power = \"vddio_pad\"")).unwrap();
    let n = notes(&b);
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(n[0].0, "PIN0053");
    assert!(
        n[0].1.contains("io_cells core_power names vddio_pad")
            && n[0].1.contains("puts its power supply in the I/O ring")
            && n[0].1.contains("rule file decides"),
        "{}",
        n[0].1
    );
    // The record keeps the file's choice.
    assert_eq!(
        b.rules.unwrap().supply_cell(SupplyRole::CorePower),
        Some("vddio_pad")
    );
    // No disagreement for the I/O role, nor for a pad the library does not decide.
    assert_eq!(notes(&run(&cells("io_power = \"vddio_pad\"")).unwrap()), []);
    assert_eq!(notes(&run(&cells("core_power = \"vdd_pad\"")).unwrap()), []);
    assert_eq!(notes(&run(&cells("io_power = \"vdd_pad\"")).unwrap()), []);
}

#[test]
fn a_supply_role_without_a_cell_is_refused() {
    let lib = library(Kit {
        grounds: false,
        ..KIT
    });
    let text = "[io]\noffset_um = 0.0\n[io_supply_nets]\nio_ground = \"VSS\"\n[[io_supply]]\nname = \"g0\"\nrole = \"io_ground\"\nguide = \"top\"\nat_um = 0.0\n";
    let e = run_with(text, &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0054");
    assert!(
        e.message.contains("io_supply g0 has the role io_ground")
            && e.message.contains("no supply pad with a ground pin"),
        "{}",
        e.message
    );
}

#[test]
fn the_core_role_leaves_out_the_pads_of_the_io_ring() {
    // Only `vddio_pad` has an I/O ring supply with a power pin besides `vdd_pad`; remove `vdd_pad`
    // by using a library whose only power pad is in the ring: a core role has no cell.
    let mut lib = library(KIT);
    lib.masters.retain(|m| m.name != "vdd_pad");
    let text = with_supplies("", &[supply("s", "top", "at_um = 0.0")]);
    let e = run_with(&text, &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0054");
    // The same role as an I/O role finds `vddio_pad`.
    let text = text.replace("core_power", "io_power");
    run_with(&text, &lib, &[]).unwrap();
}

#[test]
fn a_role_with_a_pad_needs_its_net() {
    let text = "[io]\noffset_um = 0.0\n[io_supply_nets]\ncore_power = \"VDD\"\n[[io_supply]]\nname = \"g0\"\nrole = \"io_ground\"\nguide = \"top\"\nat_um = 0.0\n";
    let (code, msg) = fail(text);
    assert_eq!(code, "PIN0055");
    assert!(
        msg.contains("io_supply g0 has the role io_ground") && msg.contains("gives no net"),
        "{msg}"
    );
}

#[test]
fn supply_nets_may_join_grounds_but_not_power_and_ground() {
    let nets = |body: &str| format!("[io]\noffset_um = 0.0\n[io_supply_nets]\n{body}");
    let b = run(&nets("core_ground = \"VSS\"\nio_ground = \"VSS\"")).unwrap();
    let io = b.rules.clone().unwrap();
    assert_eq!(io.net(SupplyRole::CoreGround), io.net(SupplyRole::IoGround));
    run(&nets("core_ground = \"VSS\"\nio_ground = \"VSSIO\"")).unwrap();
    let (code, msg) = fail(&nets("core_power = \"X\"\nio_ground = \"X\""));
    assert_eq!(code, "PIN0056");
    assert!(
        msg.contains("net X to core_power and to io_ground") && msg.contains("share a net"),
        "{msg}"
    );
    let (code, msg) = fail(&format!(
        "{}{}",
        nets("core_power = \"p0\"\n"),
        "[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = 0.0\n"
    ));
    assert_eq!(code, "PIN0056");
    assert!(
        msg.contains("io_supply_nets core_power is the net p0"),
        "{msg}"
    );
}

fn one_pad(slot: &str) -> String {
    format!(
        "[io]\noffset_um = 0.0\n{slot}[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = 4.0\n"
    )
}

#[test]
fn the_grid_is_the_width_of_the_site_the_pads_name() {
    let io = run(&one_pad("")).unwrap().rules.unwrap();
    let (grid, note) = position_grid(&io, &[&library(KIT)], 1000).unwrap();
    assert_eq!((grid, note), (1000, None));
}

#[test]
fn without_a_site_the_grid_is_the_narrowest_filler_with_a_note() {
    let lib = library(Kit { site: None, ..KIT });
    let text = format!(
        "{}[io_cells]\nfillers = [\"fill20\", \"fill5\", \"fill1\"]\n",
        one_pad("")
    );
    let b = run_with(&text, &lib, &[]).unwrap();
    let n = notes(&b);
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(n[0].0, "PIN0058");
    assert!(
        n[0].1.contains("grid is 1000 DBU (1 um)") && n[0].1.contains("narrowest filler fill1"),
        "{}",
        n[0].1
    );
}

#[test]
fn without_a_site_or_a_filler_the_grid_needs_slot_um() {
    let lib = library(Kit { site: None, ..KIT });
    let e = run_with(&one_pad(""), &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0057");
    assert!(e.message.contains("give slot_um"), "{}", e.message);
    // With slot_um the grid is that value and there is no note.
    let b = run_with(&one_pad("slot_um = 2.0\n"), &lib, &[]).unwrap();
    assert_eq!(notes(&b), []);
    assert_eq!(b.rules.as_ref().unwrap().slot, Some(2000));
}

#[test]
fn pads_on_sites_of_different_widths_need_slot_um() {
    let lib = library(Kit {
        second_site: true,
        ..KIT
    });
    let e = run_with(&one_pad(""), &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0057");
    assert!(
        e.message.contains("iosite (1000 DBU)") && e.message.contains("iosite2 (2000 DBU)"),
        "{}",
        e.message
    );
}

#[test]
fn slot_um_must_be_a_multiple_of_the_derived_grid() {
    let (code, msg) = fail(&one_pad("slot_um = 1.5\n"));
    assert_eq!(code, "PIN0059");
    assert!(
        msg.contains("slot_um is 1500 DBU") && msg.contains("position grid of 1000 DBU"),
        "{msg}"
    );
    let io = run(&one_pad("slot_um = 2.0\n")).unwrap().rules.unwrap();
    assert_eq!(io.slot, Some(2000));
    // The same check holds with no pad placed.
    let (code, _) = fail("[io]\noffset_um = 0.0\nslot_um = 1.5\n");
    assert_eq!(code, "PIN0059");
}

#[test]
fn positions_are_on_the_grid() {
    let cases = [
        (
            "[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = 4.5\n",
            "io_pad 1 has at_um = 4.5 um",
        ),
        (
            "[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\"]\nordered = true\nspacing = \"pitch\"\npitch_um = 2.5\n",
            "io_group g has pitch_um = 2.5 um",
        ),
        (
            "[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\"]\nordered = true\nspacing = \"packed\"\nfrom_um = 0.5\n",
            "io_group g has from_um = 0.5 um",
        ),
        (
            "[io_supply_nets]\ncore_power = \"V\"\n[io_ring_nets]\nVDD = \"V\"\n[[io_supply]]\nname = \"s\"\nrole = \"core_power\"\nguide = \"top\"\nat_um = 0.25\n",
            "io_supply s has at_um = 0.25 um",
        ),
    ];
    for (body, want) in cases {
        let (code, msg) = fail(&format!("[io]\noffset_um = 0.0\n{body}"));
        assert_eq!(code, "PIN0060", "{msg}");
        assert!(msg.contains(want) && msg.contains("grid of 1 um"), "{msg}");
    }
}

#[test]
fn the_result_is_the_same_each_time() {
    assert_eq!(run(FULL).unwrap(), run(FULL).unwrap());
}

#[test]
fn pads_on_sites_of_different_widths_take_a_slot_that_fits_every_site() {
    let lib = library(Kit {
        second_site: true,
        ..KIT
    });
    // 2 um is a multiple of both sites (1 and 2 um).
    let b = run_with(&one_pad("slot_um = 2.0\n"), &lib, &[]).unwrap();
    assert_eq!(b.rules.as_ref().unwrap().slot, Some(2000));
    assert_eq!(notes(&b), []);
    // 3 um is a multiple of the first only.
    let e = run_with(&one_pad("slot_um = 3.0\n"), &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0059");
    assert!(
        e.message.contains("slot_um is 3000 DBU")
            && e.message.contains("iosite (1000 DBU)")
            && e.message.contains("iosite2 (2000 DBU)"),
        "{}",
        e.message
    );
}

#[test]
fn several_cells_for_a_role_need_a_name() {
    // Both power pads fit io_power: Liberty marks them both.
    let text =
        with_supplies("", &[supply("s", "top", "at_um = 0.0")]).replace("core_power", "io_power");
    let e = run_with(&text, &library(KIT), &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0063");
    assert!(
        e.message.contains("io_supply s has the role io_power")
            && e.message.contains("several fit: vdd_pad, vddio_pad")
            && e.message.contains("name one in io_cells io_power"),
        "{}",
        e.message
    );
    // Naming one is enough.
    let named = format!("{text}[io_cells]\nio_power = \"vddio_pad\"\n");
    run_with(&named, &library(KIT), &[]).unwrap();
}

#[test]
fn a_lef_pin_alone_does_not_decide_a_role() {
    let lib = library(Kit {
        lef_only: true,
        ..KIT
    });
    // One power pad with a LEF power pin is still only a candidate.
    let mut one = lib.clone();
    one.masters.retain(|m| m.name != "vddio_pad");
    let text = with_supplies("", &[supply("s", "top", "at_um = 0.0")]);
    for l in [&lib, &one] {
        let e = run_with(&text, l, &[]).unwrap_err();
        assert_eq!(e.code().as_str(), "PIN0063");
        assert!(
            e.message
                .contains("no library marker says which of them it is")
                && e.message.contains("vdd_pad"),
            "{}",
            e.message
        );
    }
    let named = format!("{text}[io_cells]\ncore_power = \"vdd_pad\"\n");
    run_with(&named, &lib, &[]).unwrap();
}

#[test]
fn a_named_cell_must_be_a_multiple_of_the_grid_wide() {
    // The grid is 2 um and the filler 1 um wide.
    let text = format!(
        "{}[io_cells]\nfillers = [\"fill1\"]\n",
        one_pad("slot_um = 2.0\n")
    );
    let lib = library(Kit { site: None, ..KIT });
    let e = run_with(&text, &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0064", "{}", e.message);
    assert!(
        e.message.contains("io_cells fillers names fill1")
            && e.message.contains("1000 DBU (1 um) wide")
            && e.message.contains("position grid of 2000 DBU (2 um)"),
        "{}",
        e.message
    );
    // A wide corner on a 1 um grid is fine.
    run(&format!("{}[io_cells]\ncorner = \"fill20\"\n", one_pad(""))).unwrap();
}

#[test]
fn the_end_of_an_interval_is_on_the_grid() {
    let (code, msg) = fail(
        "[io]\noffset_um = 0.0\n[[io_group]]\nname = \"g\"\nguide = \"top\"\nports = [\"p0\"]\nordered = true\nspacing = \"even\"\nto_um = 9.5\n",
    );
    assert_eq!(code, "PIN0060");
    assert!(msg.contains("io_group g has to_um = 9.5 um"), "{msg}");
}

#[test]
fn the_filler_note_uses_the_database_unit_of_the_design() {
    let lib = library(Kit { site: None, ..KIT });
    let io = run_with(
        "[io]\noffset_um = 0.0\n[io_cells]\nfillers = [\"fill1\"]\n",
        &lib,
        &[],
    )
    .unwrap()
    .rules
    .unwrap();
    let (grid, note) = position_grid(&io, &[&lib], 500).unwrap();
    assert_eq!(grid, 1000);
    assert!(note.unwrap().message.contains("(2 um)"));
}

#[test]
fn a_bad_database_unit_is_a_library_fault() {
    let file = parse("[io]\noffset_um = 0.0\n", "r.toml").unwrap();
    let e = build(
        &file,
        &ports(),
        0,
        &PortRules::default(),
        &[&library(KIT)],
        &BTreeSet::new(),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0062");
    assert!(e.message.contains("0 DBU per micron"), "{}", e.message);
}

#[test]
fn one_decided_pad_and_lef_only_candidates_need_a_name() {
    // `vddio_pad` loses its Liberty pad data: only its LEF power pin is left.
    let mut lib = library(KIT);
    for m in &mut lib.masters {
        if m.name == "vddio_pad" {
            for p in &mut m.pins {
                p.pad = None;
            }
        }
    }
    let text = with_supplies("", &[supply("s", "top", "at_um = 0.0")]);
    let e = run_with(&text, &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0063");
    assert!(
        e.message.contains("io_supply s has the role core_power")
            && e.message.contains(
                "one is decided by its Liberty supplies and the others have only LEF pins"
            )
            && e.message.contains("vdd_pad, vddio_pad"),
        "{}",
        e.message
    );
    // Named, it is accepted.
    let named = format!("{text}[io_cells]\ncore_power = \"vdd_pad\"\n");
    run_with(&named, &lib, &[]).unwrap();
}

#[test]
fn the_pad_taken_without_a_name_is_checked_against_the_grid() {
    let mut lib = library(KIT);
    for m in &mut lib.masters {
        if m.name == "vdd_pad" {
            m.size.x = 20_500;
        }
    }
    let text = with_supplies("", &[supply("s", "top", "at_um = 0.0")]);
    let e = run_with(&text, &lib, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0064");
    assert!(
        e.message
            .contains("the only supply pad the library offers for core_power is vdd_pad")
            && e.message.contains("20500 DBU")
            && e.message.contains("position grid of 1000 DBU"),
        "{}",
        e.message
    );
}

#[test]
fn a_long_chain_and_many_fillers_are_checked_without_a_square_cost() {
    // 20000 supply pads in one chain, each after the next, the last at a position.
    let n = 20_000;
    let supplies: Vec<IoSupply> = (0..n)
        .map(|i| IoSupply {
            name: format!("s{i}"),
            role: SupplyRole::CorePower,
            guide: "top".into(),
            place: if i + 1 == n {
                SupplyPlace::At(0)
            } else {
                SupplyPlace::After(format!("s{}", i + 1))
            },
        })
        .collect();
    check_after(&[], &[], &supplies).unwrap();
    // The same chain closed into a ring is refused.
    let mut ring = supplies;
    ring[n - 1].place = SupplyPlace::After("s0".into());
    let e = check_after(&[], &[], &ring).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0047");
    assert!(e.message.contains("leads back to it"), "{}", e.message);
    let fillers: Vec<String> = (0..n).map(|i| format!("f{i}")).collect();
    check_fillers(&fillers).unwrap();
}

#[test]
fn the_bond_side_of_the_drawn_cells_is_one_of_four_sides() {
    let built = run(&cells("bond_side = \"east\"")).unwrap();
    assert_eq!(
        built.rules.unwrap().cells.bond_side.as_deref(),
        Some("east")
    );
    let (code, msg) = fail(&cells("bond_side = \"up\""));
    assert_eq!(code, "PIN0046", "{msg}");
    assert!(
        msg.contains("io_cells bond_side is up; it is one of north, south, east, west"),
        "{msg}"
    );
}

/// A file with one core power supply pad and the given `io_ring_nets` body.
fn ring(body: &str) -> String {
    format!(
        "[io]\noffset_um = 0.0\n[io_supply_nets]\ncore_power = \"VDD\"\n[io_ring_nets]\n{body}\n[[io_supply]]\nname = \"s\"\nrole = \"core_power\"\nguide = \"top\"\nat_um = 0.0\n"
    )
}

#[test]
fn ring_nets_are_matched_by_name_then_by_pattern() {
    let io = run(&ring("VDD = \"VDD\"\n\"V*\" = \"OTHER\""))
        .unwrap()
        .rules
        .unwrap();
    assert_eq!(io.ring_net("VDD"), Some("VDD"), "the exact name wins");
    assert_eq!(io.ring_net("VSS"), Some("OTHER"), "a pattern matches");
    assert_eq!(io.ring_net("X"), None);
    let pins: Vec<&str> = io.ring_nets.iter().map(|r| r.pin.as_str()).collect();
    assert_eq!(pins, ["V*", "VDD"], "sorted by pin");
}

#[test]
fn bad_ring_nets_are_refused() {
    for (body, code, want) in [
        (
            "VDD = \"\"",
            "PIN0046",
            "io_ring_nets VDD is an empty net name",
        ),
        ("\"a/b\" = \"X\"", "PIN0046", "has the pin name \"a/b\""),
        ("\"\" = \"X\"", "PIN0046", "has the pin name \"\""),
    ] {
        let (c, msg) = fail(&ring(body));
        assert_eq!((c.as_str(), msg.contains(want)), (code, true), "{msg}");
    }
    let text = format!(
        "{}[[io_pad]]\nport = \"p0\"\nguide = \"bottom\"\nat_um = 100.0\n",
        ring("VDD = \"p0\"")
    );
    let (c, msg) = fail(&text);
    assert_eq!(c, "PIN0056", "{msg}");
    assert!(msg.contains("io_ring_nets VDD is the net p0"), "{msg}");
}

#[test]
fn a_role_net_that_no_ring_pin_reaches_is_pin0066() {
    // `VSS` is a ground pin of another pad: the cell of core_power has VDD only.
    let (code, msg) = fail(&ring("VSS = \"VDD\""));
    assert_eq!(code, "PIN0066");
    assert!(
        msg.contains("io_supply s has the role core_power on the net VDD")
            && msg.contains("the power pins of the cell are VDD")
            && msg.contains("add the pin that carries the supply to io_ring_nets"),
        "{msg}"
    );
    // No io_ring_nets table at all is the same.
    let text = "[io]\noffset_um = 0.0\n[io_supply_nets]\ncore_power = \"VDD\"\n[[io_supply]]\nname = \"s\"\nrole = \"core_power\"\nguide = \"top\"\nat_um = 0.0\n";
    assert_eq!(fail(text).0, "PIN0066");
    // The pin of the right polarity on the right net is reached.
    run(&ring("VDD = \"VDD\"")).unwrap();
}

#[test]
fn snap_nearest_takes_the_nearest_step_and_ties_go_to_the_higher_coordinate() {
    // A grid of 1 um, no corner: the guides start at 0. On the bottom guide the higher position
    // is the higher coordinate, on the top guide the lower position (positions run
    // counter-clockwise).
    let text = "[io]\noffset_um = 0.0\nsnap = \"nearest\"\n[[io_pad]]\nport = \"p0\"\nguide = \"bottom\"\nat_um = 4.5\n[[io_pad]]\nport = \"p1\"\nguide = \"top\"\nat_um = 4.5\n[[io_pad]]\nport = \"p2\"\nguide = \"top\"\nat_um = 8.4\n[[io_pad]]\nport = \"p3\"\nguide = \"top\"\nat_um = 20.0\n";
    let b = run(text).unwrap();
    let io = b.rules.clone().unwrap();
    let at: Vec<i64> = io.pads.iter().map(|p| p.at).collect();
    assert_eq!(at, [5000, 4000, 8000, 20_000]);
    let n = notes(&b);
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(n[0].0, "PIN0065");
    assert!(
        n[0].1.contains("3 absolute positions")
            && n[0].1.contains("the first io_pad 1 from 4.5 to 5 um"),
        "{}",
        n[0].1
    );
    // Without snap the same file is PIN0060.
    let (code, _) = fail(&text.replace("snap = \"nearest\"\n", ""));
    assert_eq!(code, "PIN0060");
}

#[test]
fn the_grid_anchor_is_a_decided_corner_where_two_guides_with_rules_meet() {
    let text = "[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = 50.0\n[[io_pad]]\nport = \"p1\"\nguide = \"right\"\nat_um = 0.0\n";
    // One corner cell in the library: the ends are its size along each guide.
    let lib = library(KIT);
    let io = run_with(text, &lib, &[]).unwrap().rules.unwrap();
    // `top` has `right` before it (the order is bottom, right, top, left): the start corner.
    assert_eq!(guide_ends(&io, &[&lib], "top").unwrap(), (50_000, 0));
    assert_eq!(guide_ends(&io, &[&lib], "right").unwrap(), (0, 2000));
    assert_eq!(guide_ends(&io, &[&lib], "bottom").unwrap(), (0, 0));
    assert_eq!(guide_ends(&io, &[&lib], "left").unwrap(), (0, 0));
    // No corner cell: the note `PIN0067` and no corner extent, the default of the format.
    let mut none = library(KIT);
    none.masters.retain(|m| m.name != "corner");
    let b = run_with(text, &none, &[]).unwrap();
    let n = notes(&b);
    assert_eq!(n.len(), 1, "{n:?}");
    assert_eq!(n[0].0, "PIN0067");
    assert!(
        n[0].1
            .contains("no corner cell is named in io_cells corner or decided by the library")
            && n[0].1.contains("with no corner extent"),
        "{}",
        n[0].1
    );
    let io0 = b.rules.unwrap();
    assert_eq!(guide_ends(&io0, &[&none], "top").unwrap(), (0, 0));
    // Guides with no neighbour that has rules need no corner.
    let lone = "[io]\noffset_um = 0.0\n[[io_pad]]\nport = \"p0\"\nguide = \"top\"\nat_um = 50.0\n";
    let io = run_with(lone, &none, &[]).unwrap().rules.unwrap();
    assert_eq!(guide_ends(&io, &[&none], "top").unwrap(), (0, 0));
    // Several decided corners.
    let mut two = library(KIT);
    let mut c = two
        .masters
        .iter()
        .find(|m| m.name == "corner")
        .unwrap()
        .clone();
    c.name = "corner2".to_owned();
    two.masters.push(c);
    two.masters.sort_by(|a, b| a.name.cmp(&b.name));
    let e = run_with(text, &two, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0068");
    assert!(
        e.message
            .contains("decides several corner cells (corner, corner2)"),
        "{}",
        e.message
    );
    assert_eq!(
        guide_ends(&io0, &[&two], "top")
            .unwrap_err()
            .code()
            .as_str(),
        "PIN0068"
    );
}

/// The test library and a LEF-only analog pad `ana`: class `PAD`, no I/O marker, no Liberty data,
/// and every pin a signal pin, as the pinned `sky130_ef_io__analog_pad` is.
fn library_with_analog() -> Library {
    let mut lib = library(KIT);
    lib.masters.push(master(
        "ana",
        MasterClass::Pad,
        None,
        20_000,
        None,
        vec![
            pin("P_PAD", PinUse::Signal, None),
            pin("P_CORE", PinUse::Signal, None),
            pin("VDDA", PinUse::Signal, None),
            pin("VSSA", PinUse::Signal, None),
        ],
    ));
    lib.masters.sort_by(|a, b| a.name.cmp(&b.name));
    lib
}

const ANALOG: &str = r#"
[io]
offset_um = 2.0

[[io_pad_cell]]
cell = "ana"
pad_pin = "P_PAD"
power_pins = ["VDDA"]
ground_pins = ["VSSA"]
"#;

fn analog_error(text: &str) -> (String, String) {
    let e = run_with(text, &library_with_analog(), &[]).unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn an_io_pad_cell_makes_a_lef_only_pad_a_signal_pad_with_its_pins() {
    let b = run_with(ANALOG, &library_with_analog(), &[]).unwrap();
    let io = b.rules.unwrap();
    assert_eq!(
        io.pad_cells,
        vec![IoPadCell {
            cell: "ana".into(),
            pad_pin: "P_PAD".into(),
            power_pins: vec!["VDDA".into()],
            ground_pins: vec!["VSSA".into()],
        }]
    );
    assert_eq!(io.pad_cell("ana").unwrap().pad_pin, "P_PAD");
    assert!(io.pad_cell("sig").is_none());
    io.validate().unwrap();
    // A decided signal pad may be named too, for its outer pin.
    let sig = "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"sig\"\npad_pin = \"PAD\"\n";
    let io = run_with(sig, &library_with_analog(), &[])
        .unwrap()
        .rules
        .unwrap();
    assert_eq!(io.pad_cells[0].cell, "sig");
    // The entries are sorted by cell.
    let two = format!("{ANALOG}\n[[io_pad_cell]]\ncell = \"sig\"\npad_pin = \"PAD\"\n");
    let io = run_with(&two, &library_with_analog(), &[])
        .unwrap()
        .rules
        .unwrap();
    let cells: Vec<&str> = io.pad_cells.iter().map(|p| p.cell.as_str()).collect();
    assert_eq!(cells, ["ana", "sig"]);
}

#[test]
fn an_io_pad_cell_needs_a_cell_that_can_be_a_signal_pad_pin0069() {
    for (cell, why) in [
        (
            "nocell",
            "no library of the design has this cell as an I/O cell",
        ),
        (
            "inv",
            "no library of the design has this cell as an I/O cell",
        ),
        (
            "vdd_pad",
            "the library gives the cell the role supply pad (decided by a library marker), which is not a signal pad",
        ),
    ] {
        let text = format!(
            "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"{cell}\"\npad_pin = \"P_PAD\"\n"
        );
        let (code, msg) = analog_error(&text);
        assert_eq!(code, "PIN0069", "{msg}");
        assert!(msg.contains(&format!("io_pad_cell {cell}: ")), "{msg}");
        assert!(msg.contains(why), "{msg}");
    }
}

#[test]
fn the_pins_of_an_io_pad_cell_are_pins_of_the_cell_pin0070() {
    let with = |pad: &str, power: &str, ground: &str| {
        format!(
            "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"ana\"\npad_pin = \"{pad}\"\npower_pins = [{power}]\nground_pins = [{ground}]\n"
        )
    };
    for (text, why) in [
        (
            with("NOPE", "", ""),
            "pad_pin NOPE is not a pin of the cell",
        ),
        (
            with("P_PAD", "\"NOPE\"", ""),
            "power_pins names NOPE, which is not a pin of the cell",
        ),
        (
            with("P_PAD", "", "\"NOPE\""),
            "ground_pins names NOPE, which is not a pin of the cell",
        ),
        (
            with("P_PAD", "\"P_PAD\"", ""),
            "power_pins names P_PAD, which is the pad pin",
        ),
        (
            with("P_PAD", "\"VDDA\"", "\"VDDA\""),
            "the pin VDDA is in power_pins and in ground_pins",
        ),
        (
            with("P_PAD", "\"VDDA\", \"VDDA\"", ""),
            "the pin VDDA is named twice in one list",
        ),
    ] {
        let (code, msg) = analog_error(&text);
        assert_eq!(code, "PIN0070", "{msg}");
        assert!(msg.starts_with("io_pad_cell ana: "), "{msg}");
        assert!(msg.contains(why), "{msg}");
    }
}

#[test]
fn a_cell_in_two_io_pad_cell_entries_is_pin0071() {
    let text = format!("{ANALOG}\n[[io_pad_cell]]\ncell = \"ana\"\npad_pin = \"P_CORE\"\n");
    let (code, msg) = analog_error(&text);
    assert_eq!(code, "PIN0071", "{msg}");
    assert!(
        msg.contains("io_pad_cell names the cell ana twice"),
        "{msg}"
    );
}

#[test]
fn a_stored_io_pad_cell_that_breaks_its_rules_is_refused() {
    let mut io = run_with(ANALOG, &library_with_analog(), &[])
        .unwrap()
        .rules
        .unwrap();
    io.pad_cells[0].ground_pins = vec!["VDDA".into()];
    assert!(io.validate().unwrap_err().contains("io_pad_cell"));
    let mut io = run_with(ANALOG, &library_with_analog(), &[])
        .unwrap()
        .rules
        .unwrap();
    io.pad_cells[0].power_pins = vec!["P_PAD".into()];
    assert!(io.validate().unwrap_err().contains("io_pad_cell"));
}

#[test]
fn an_io_pad_cell_cannot_override_what_the_library_decides_pin0072_and_pin0073() {
    // Liberty marks PAD of `sig` as the pad pin: another pin is refused, PAD itself is fine.
    let other = "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"sig\"\npad_pin = \"VDDIO\"\n";
    let (code, msg) = analog_error(other);
    assert_eq!(code, "PIN0072", "{msg}");
    assert!(
        msg.contains("io_pad_cell sig: pad_pin is VDDIO, and Liberty marks PAD as the pad pin"),
        "{msg}"
    );
    // The LEF says VSSIO of `sig` is ground: it cannot be a power pin of the entry, and the
    // power pin VDDIO cannot be a ground pin.
    for (key, pin, use_) in [
        ("power_pins", "VSSIO", "ground"),
        ("ground_pins", "VDDIO", "power"),
    ] {
        let text = format!(
            "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"sig\"\npad_pin = \"PAD\"\n{key} = [\"{pin}\"]\n"
        );
        let (code, msg) = analog_error(&text);
        assert_eq!(code, "PIN0073", "{msg}");
        assert!(
            msg.contains(&format!(
                "io_pad_cell sig: {key} names {pin}, whose LEF use is {use_}"
            )),
            "{msg}"
        );
    }
    // The same use as the LEF gives is no conflict.
    let same = "[io]\noffset_um = 2.0\n[[io_pad_cell]]\ncell = \"sig\"\npad_pin = \"PAD\"\npower_pins = [\"VDDIO\"]\nground_pins = [\"VSSIO\"]\n";
    run_with(same, &library_with_analog(), &[]).unwrap();
}
