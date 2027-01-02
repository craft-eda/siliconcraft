//! One rule for which terminal drives its net (`craft_db::pin_role`).
#![allow(clippy::unwrap_used, reason = "test helpers")]
#![allow(clippy::many_single_char_names, reason = "short names for pins")]

use std::sync::Arc;

use craft_core::id::{LibCellId, NetId, PinId, PortId};
use craft_db::library::{DelayKind, Footprint, Library, PinDirection, PinUse};
use craft_db::{
    Db, LibSet, LoadedLib, MasterRef, PinRole, PortDir, ROOT_SCOPE, has_driver, pin_role, port_dirs,
};

use super::block_tie::{master, pin};

fn libs() -> LibSet {
    let mut vdd = pin("VDD", PinDirection::Inout, None);
    vdd.use_ = PinUse::Power;
    let mut masters = vec![master(
        "cell",
        vec![
            pin("A", PinDirection::Input, None),
            pin("IO", PinDirection::Inout, None),
            pin("Y", PinDirection::Output, None),
            pin("T", PinDirection::Internal, None),
            vdd,
        ],
    )];
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    for m in &mut masters {
        m.pins.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        route: craft_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

struct Fx {
    db: Db,
    /// Pins of the leaf cell `u` (A, IO, Y, T, VDD) and of the instance `s` of the module `sub`
    /// (ports `si`, `so`, `sio`).
    cell: [PinId; 5],
    sub: [PinId; 3],
    libs: LibSet,
}

fn build() -> Fx {
    let libs = libs();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let sub = t.add_module("sub");
    for (n, d) in [
        ("si", PortDir::Input),
        ("so", PortDir::Output),
        ("sio", PortDir::Inout),
    ] {
        t.add_port(sub, n, None, d).unwrap();
    }
    let top = t.add_module("top");
    let net = t.add_net(ROOT_SCOPE, "n", top).unwrap();
    let c = libs.cell("cell").unwrap();
    let u = t
        .add_inst(ROOT_SCOPE, "u", top, MasterRef::LibCell(c))
        .unwrap();
    let mut cell = Vec::new();
    for p in ["A", "IO", "Y", "T", "VDD"] {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(net)).unwrap();
        cell.push(pin);
    }
    let s = t
        .add_inst(ROOT_SCOPE, "s", top, MasterRef::Module(sub))
        .unwrap();
    let mut subs = Vec::new();
    for p in ["si", "so", "sio"] {
        let pin = t.add_pin(s, p).unwrap();
        t.connect(pin, Some(net)).unwrap();
        subs.push(pin);
    }
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("build");
    Fx {
        db,
        cell: cell.try_into().unwrap(),
        sub: subs.try_into().unwrap(),
        libs,
    }
}

#[test]
fn roles_of_pins_and_ports() {
    let fx = build();
    let snap = fx.db.snapshot();
    let d = &snap.design;
    let dirs = port_dirs(d);
    let r = |p| pin_role(d, Some(&fx.libs), &dirs, p);
    let [a, io, y, t, vdd] = fx.cell;
    assert_eq!(r(a), PinRole::Sink);
    assert_eq!(r(io), PinRole::DriverIfAlone);
    assert_eq!(r(y), PinRole::Driver);
    assert_eq!(r(t), PinRole::Unknown, "internal pin");
    assert_eq!(r(vdd), PinRole::Unknown, "supply pin");
    let [si, so, sio] = fx.sub;
    assert_eq!(r(si), PinRole::Sink);
    assert_eq!(r(so), PinRole::Driver);
    assert_eq!(r(sio), PinRole::DriverIfAlone);
    assert_eq!(PinRole::of_top_port(PortDir::Input), PinRole::Driver);
    assert_eq!(PinRole::of_top_port(PortDir::Output), PinRole::Sink);
    assert_eq!(PinRole::of_top_port(PortDir::Inout), PinRole::DriverIfAlone);
}

#[test]
fn the_predicate_drives_an_inout_only_when_nothing_else_does() {
    for strong in [false, true] {
        assert!(PinRole::Driver.drives(strong));
        assert!(!PinRole::Sink.drives(strong));
        assert!(!PinRole::Unknown.drives(strong));
        assert_eq!(PinRole::DriverIfAlone.drives(strong), !strong);
    }
}

#[test]
fn a_net_has_a_driver_when_a_strong_terminal_is_on_it() {
    let fx = build();
    let snap = fx.db.snapshot();
    let d = &snap.design;
    let dirs = port_dirs(d);
    let libs = Some(&fx.libs);
    let [a, io, y, _, vdd] = fx.cell;
    let [_, so, sio] = fx.sub;
    assert!(
        !has_driver(d, libs, &dirs, &[a, io, vdd], &[]),
        "inout alone"
    );
    assert!(has_driver(d, libs, &dirs, &[a, io, y], &[]));
    assert!(has_driver(d, libs, &dirs, &[sio, so], &[]));
    assert!(!has_driver(d, libs, &dirs, &[io, sio], &[]));
}

#[test]
fn ports_take_part_in_the_rule() {
    let mut db = Db::new();
    let mut t = db.begin();
    let m = t.add_module("m");
    let n: NetId = t.add_net(ROOT_SCOPE, "n", m).unwrap();
    let mut ports: Vec<PortId> = Vec::new();
    for (name, dir) in [
        ("i", PortDir::Input),
        ("o", PortDir::Output),
        ("x", PortDir::Inout),
    ] {
        let p = t.add_port(m, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        ports.push(p);
    }
    let _ = t.commit("build");
    let snap = db.snapshot();
    let d = &snap.design;
    let dirs = port_dirs(d);
    let [i, o, x] = [ports[0], ports[1], ports[2]];
    assert!(!has_driver(d, None, &dirs, &[], &[x, o]));
    assert!(has_driver(d, None, &dirs, &[], &[x, i, o]));
    assert!(!has_driver(d, None, &dirs, &[], &[o]));
}
