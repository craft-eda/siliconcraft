//! The low-power data of the compiled library on the kits (needs `SC_SKY130_HD` and
//! `SC_ASAP7`). The counts are those of the Liberty files (survey of the low-power constructs).
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::{Master, PgType, PinRole, SpecialRole};

use super::asap7::seq;
use super::sky130::built;

fn master<'a>(ms: &'a [Master], name: &str) -> &'a Master {
    ms.iter().find(|m| m.name == name).unwrap()
}

fn supply_count(ms: &[Master], t: PgType) -> usize {
    ms.iter()
        .flat_map(|m| &m.pins)
        .filter(|p| p.supply.as_ref().is_some_and(|s| s.pg_type == t))
        .count()
}

#[test]
fn every_sky130_cell_has_its_supply_pins() {
    let ms = &built().library.masters;
    for (t, n) in [
        (PgType::PrimaryPower, 435),
        (PgType::PrimaryGround, 428),
        (PgType::Nwell, 428),
        (PgType::Pwell, 422),
        (PgType::BackupPower, 16),
    ] {
        assert_eq!(supply_count(ms, t), n, "{t:?}");
    }
    for m in ms.iter().filter(|m| m.has_liberty) {
        for p in m.pins.iter().filter_map(|p| p.supply.as_ref()) {
            assert!(p.voltage_name.is_some(), "{}", m.name);
            assert!(p.volts.is_some(), "{}", m.name);
        }
    }
    let inv = master(ms, "sky130_fd_sc_hd__inv_1");
    let vpwr = inv.pins.iter().find(|p| p.name == "VPWR").unwrap();
    let s = vpwr.supply.as_ref().unwrap();
    assert_eq!(s.volts, Some(1.8));
    assert_eq!(s.voltage_name.as_deref(), Some("VPWR"));
}

#[test]
fn signal_pins_name_their_supplies() {
    let ms = &built().library.masters;
    let inv = master(ms, "sky130_fd_sc_hd__inv_1");
    let name = |i: Option<u16>| i.map(|i| inv.pins[usize::from(i)].name.as_str());
    for n in ["A", "Y"] {
        let p = inv.pins.iter().find(|p| p.name == n).unwrap();
        assert_eq!(name(p.related.power), Some("VPWR"), "{n}");
        assert_eq!(name(p.related.ground), Some("VGND"), "{n}");
    }
    // The bias pins are named by the supply pins.
    let bias = |n: &str| {
        let p = inv.pins.iter().find(|p| p.name == n).unwrap();
        name(p.supply.as_ref().unwrap().related_bias)
    };
    assert_eq!(bias("VPWR"), Some("VPB"));
    assert_eq!(bias("VGND"), Some("VNB"));
    // Every related pin of every cell is a pin of its master.
    for m in ms {
        for p in &m.pins {
            for i in [p.related.power, p.related.ground].into_iter().flatten() {
                assert!(m.pins[usize::from(i)].supply.is_some(), "{}", m.name);
            }
        }
    }
}

#[test]
fn isolation_cells_have_enable_and_data_pins() {
    let ms = &built().library.masters;
    let iso: Vec<&Master> = ms
        .iter()
        .filter(|m| m.special.contains(&SpecialRole::Isolation))
        .collect();
    assert_eq!(iso.len(), 11);
    for m in iso {
        let n = |r: PinRole| {
            m.pins
                .iter()
                .filter(|p| p.low_power.role.as_ref() == Some(&r))
                .count()
        };
        assert_eq!(n(PinRole::IsolationEnable), 1, "{}", m.name);
        assert_eq!(n(PinRole::IsolationData), 1, "{}", m.name);
    }
}

#[test]
fn sky130_level_shifters_have_ranges_and_data_pins() {
    let ms = &built().library.masters;
    let ls: Vec<&Master> = ms
        .iter()
        .filter(|m| {
            m.special
                .iter()
                .any(|s| matches!(s, SpecialRole::LevelShifter(_)))
        })
        .collect();
    assert_eq!(ls.len(), 7);
    for m in ls {
        let data = m
            .pins
            .iter()
            .filter(|p| p.low_power.role == Some(PinRole::LevelShifterData))
            .count();
        assert_eq!(data, 1, "{}", m.name);
        let r = m.low_power.input_range_v.expect(&m.name);
        assert!(r.0 < r.1, "{}", m.name);
        assert!(m.low_power.output_range_v.is_some(), "{}", m.name);
        assert_eq!(
            m.pins
                .iter()
                .filter(|p| p.low_power.input_signal_level.is_some())
                .count(),
            1,
            "{}",
            m.name
        );
    }
}

#[test]
fn sky130_power_down_functions_and_operating_conditions() {
    let lib = &built().library;
    let n = lib
        .masters
        .iter()
        .flat_map(|m| &m.pins)
        .filter(|p| p.power_down.is_some())
        .count();
    assert_eq!(n, 454);
    assert_eq!(lib.operating_conditions.len(), 1);
    assert_eq!(lib.operating_conditions[0].voltage_v, Some(1.8));
    assert!(lib.default_operating_conditions.is_some());
}

#[test]
fn asap7_supplies_levels_and_power_down() {
    let lib = &seq().library;
    let ms = &lib.masters;
    assert_eq!(
        supply_count(ms, PgType::PrimaryPower) + supply_count(ms, PgType::PrimaryGround),
        404
    );
    let levels = ms
        .iter()
        .flat_map(|m| &m.pins)
        .filter(|p| p.low_power.input_signal_level.is_some())
        .count();
    assert_eq!(levels, 113);
    let pd = ms
        .iter()
        .flat_map(|m| &m.pins)
        .filter(|p| p.power_down.is_some())
        .count();
    assert_eq!(pd, 202);
    assert_ne!(
        lib.operating_conditions,
        [] as [craft_db::library::OperatingCondition; 0]
    );
    assert!(
        lib.operating_conditions
            .iter()
            .all(|o| o.voltage_v.is_some())
    );
}
