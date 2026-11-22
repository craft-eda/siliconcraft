#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeSet;

use sc_floorplan::codes;
use sc_floorplan::pdn::data::{PdnData, Supply, SupplyUse};
use sc_floorplan::supply_intent::{DomainSupplies, SupplyIntent, check_grid, check_pads};
use sc_pins::io::{IoCellNames, IoRules, RingNetRule};

fn supply(net: &str, use_: SupplyUse, pins: &[&str]) -> Supply {
    Supply {
        net: net.into(),
        use_,
        pins: pins.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn grid() -> PdnData {
    PdnData {
        supplies: vec![
            supply("VSS", SupplyUse::Ground, &["VSS"]),
            supply("VDD", SupplyUse::Power, &["VDD", "VPWR"]),
        ],
        ..PdnData::default()
    }
}

fn intent(nets: &[&str]) -> SupplyIntent {
    SupplyIntent {
        nets: nets
            .iter()
            .map(|s| (*s).to_string())
            .collect::<BTreeSet<_>>(),
        ports: Vec::new(),
        domains: Vec::new(),
    }
}

fn io(roles: [Option<&str>; 4], rails: &[(&str, &str)]) -> IoRules {
    IoRules {
        offset: 0,
        slot: None,
        cells: IoCellNames::default(),
        supply_nets: roles.map(|r| r.map(String::from)),
        groups: Vec::new(),
        pads: Vec::new(),
        supplies: Vec::new(),
        ring_nets: rails
            .iter()
            .map(|(p, n)| RingNetRule {
                pin: (*p).into(),
                net: (*n).into(),
            })
            .collect(),
        pad_cells: Vec::new(),
    }
}

#[test]
fn an_undeclared_grid_net_is_an_error() {
    let d = check_grid(&grid(), &intent(&["VSS"]));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &codes::SUPPLY_NET_UNDECLARED);
    assert_eq!(
        d[0].message,
        "supply net `VDD` of supply rule 2 (pins VDD, VPWR) is not declared by the power intent"
    );
}

#[test]
fn a_supply_port_without_a_net_is_an_error() {
    let mut i = intent(&["VSS", "VDD"]);
    i.ports = vec![
        ("vdd_a".into(), Some("VDD".into())),
        ("vdd_b".into(), Some("VDD_B".into())),
        ("vss_c".into(), None),
    ];
    let d = check_grid(&grid(), &i);
    assert_eq!(d.len(), 2);
    assert!(d.iter().all(|x| x.code() == codes::SUPPLY_PORT_NO_NET));
    assert_eq!(
        d[0].message,
        "supply port `vdd_b` connects to net `VDD_B`, which the power grid does not have"
    );
    assert_eq!(
        d[1].message,
        "supply port `vss_c` connects to no net, so the power grid has none for it"
    );
}

fn dom(name: &str, power: &str, ground: &str) -> DomainSupplies {
    DomainSupplies {
        name: name.into(),
        power: BTreeSet::from([power.to_string()]),
        ground: BTreeSet::from([ground.to_string()]),
    }
}

#[test]
fn one_rule_for_two_domains_is_an_error() {
    let mut i = intent(&["VSS", "VDD", "VDD_SW"]);
    i.domains = vec![dom("PD_SW", "VDD_SW", "VSS"), dom("PD_TOP", "VDD", "VSS")];
    // The power nets differ; the ground net VSS is shared and passes.
    let d = check_grid(&grid(), &i);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &codes::SUPPLY_RULE_ONE_FOR_ALL);
    assert_eq!(
        d[0].message,
        "supply rule 2 connects the pins VDD, VPWR to net `VDD` in every domain, but the domains of the power intent have different power nets (PD_SW: VDD_SW; PD_TOP: VDD); the grid has no per-domain rule"
    );
}

#[test]
fn one_rule_for_a_shared_net_passes() {
    let mut i = intent(&["VSS", "VDD"]);
    i.domains = vec![dom("A", "VDD", "VSS"), dom("B", "VDD", "VSS")];
    assert_eq!(check_grid(&grid(), &i), Vec::new());
    // A domain that gives no net for the use is not compared.
    i.domains.push(DomainSupplies {
        name: "C".into(),
        ..DomainSupplies::default()
    });
    assert_eq!(check_grid(&grid(), &i), Vec::new());
    // Two different ground nets are an error for the ground rule only.
    i.domains[1].ground = BTreeSet::from(["VSS2".to_string()]);
    let d = check_grid(&grid(), &i);
    assert_eq!(d.len(), 1);
    assert!(
        d[0].message
            .starts_with("supply rule 1 connects the pins VSS"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_matching_grid_passes() {
    let mut i = intent(&["VSS", "VDD", "VDD_EXTRA"]);
    i.ports = vec![
        ("vdd".into(), Some("VDD".into())),
        ("vss".into(), Some("VSS".into())),
    ];
    assert_eq!(check_grid(&grid(), &i), Vec::new());
}

#[test]
fn an_undeclared_pad_net_is_an_error() {
    let r = io(
        [Some("VDD"), Some("VSS"), None, Some("VSSIO")],
        &[("VDDIO", "VDDIO"), ("VSSIO", "VSSIO")],
    );
    let d = check_pads(&r, &intent(&["VDD", "VSS", "VSSIO"]));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &codes::SUPPLY_NET_UNDECLARED);
    assert_eq!(
        d[0].message,
        "supply net `VDDIO` of the ring rail pin `VDDIO` is not declared by the power intent"
    );
    let d = check_pads(&r, &intent(&["VDD", "VSSIO", "VDDIO"]));
    assert_eq!(d.len(), 1);
    assert_eq!(
        d[0].message,
        "supply net `VSS` of the supply role core_ground is not declared by the power intent"
    );
}

#[test]
fn a_matching_pad_ring_passes() {
    let r = io(
        [Some("VDD"), Some("VSS"), None, None],
        &[("VDDIO", "VDD"), ("VSSIO", "VSS")],
    );
    assert_eq!(check_pads(&r, &intent(&["VDD", "VSS"])), Vec::new());
}
