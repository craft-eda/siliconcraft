//! A hand-built library and netlists made from it. No external files.
#![allow(dead_code)]

use std::sync::Arc;

use craft_core::geom::{Orient, Point};
use craft_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId};
use craft_db::library::{
    DelayKind, Footprint, Library, Master, MasterClass, MasterLowPower, MasterPin, PgType,
    PinAntenna, PinDirection, PinSupply, PinThresholds, PinUse, RelatedPins, Symmetry,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir, Txn};

fn pin(name: &str, dir: PinDirection, supply: Option<PgType>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: match supply {
            Some(t) if t.is_power() => PinUse::Power,
            Some(_) => PinUse::Ground,
            None => PinUse::Signal,
        },
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: PinAntenna::default(),
        internal: Vec::new(),
        pulse: craft_db::library::PinPulse::default(),
        supply: supply.map(|t| PinSupply {
            pg_type: t,
            voltage_name: None,
            volts: None,
            pg_function: None,
            switch_function: None,
            related_bias: None,
            std_cell_main_rail: false,
            direction: None,
            permit_power_down: None,
        }),
        related: RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
    }
}

fn master(name: &str, mut pins: Vec<MasterPin>) -> Master {
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 10, y: 10 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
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
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: MasterLowPower::default(),
    }
}

/// `nand2` (A, B, Y; supply pins VPWR and VGND; Y relates to both) and `macro1` (a macro
/// with the same pins).
fn cells() -> Vec<Master> {
    let mut v = Vec::new();
    for name in ["macro1", "nand2"] {
        let mut pins = vec![
            pin("A", PinDirection::Input, None),
            pin("B", PinDirection::Input, None),
            pin("Y", PinDirection::Output, None),
            pin("VPWR", PinDirection::Input, Some(PgType::PrimaryPower)),
            pin("VGND", PinDirection::Input, Some(PgType::PrimaryGround)),
        ];
        pins.sort_by(|a, b| a.name.cmp(&b.name));
        let at = |n: &str| u16::try_from(pins.iter().position(|p| p.name == n).unwrap()).unwrap();
        let (pwr, gnd) = (at("VPWR"), at("VGND"));
        let y = pins.iter_mut().find(|p| p.name == "Y").unwrap();
        y.related = RelatedPins {
            power: Some(pwr),
            ground: Some(gnd),
            bias: None,
        };
        let mut m = master(name, pins);
        if name == "macro1" {
            m.low_power.is_macro = Some(true);
        }
        v.push(m);
    }
    v
}

pub fn libset() -> LibSet {
    let masters = cells();
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "pi".into(),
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
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "pi.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A module with the ports `ports` (name, direction), each on a net of the same name.
pub fn module(t: &mut Txn<'_>, name: &str, ports: &[(&str, PortDir)]) -> ModuleId {
    let m = t.add_module(name);
    for (n, dir) in ports {
        let net = t.add_net(craft_db::ROOT_SCOPE, n, m).unwrap();
        let p = t.add_port(m, n, None, *dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    m
}

pub fn net(t: &mut Txn<'_>, m: ModuleId, name: &str) -> NetId {
    let d = t.design();
    (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == m && d.net_name(n) == name)
        .unwrap_or_else(|| t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap())
}

/// A library cell instance with pins `(pin, net name)` of module `m`.
pub fn cell(
    t: &mut Txn<'_>,
    m: ModuleId,
    name: &str,
    cellname: &str,
    pins: &[(&str, &str)],
) -> InstId {
    let c = t.design().libs.as_deref().unwrap().cell(cellname).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(c))
        .unwrap();
    for (p, n) in pins {
        let nid = net(t, m, n);
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(nid)).unwrap();
    }
    t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    i
}

/// A module instance with pins `(port, net name)`.
pub fn sub(
    t: &mut Txn<'_>,
    m: ModuleId,
    name: &str,
    of: ModuleId,
    pins: &[(&str, &str)],
) -> InstId {
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::Module(of))
        .unwrap();
    for (p, n) in pins {
        let nid = net(t, m, n);
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(nid)).unwrap();
    }
    i
}

/// The design of the tests.
///
/// ```text
/// top (clk, q)
///   m0 : mid (a, y)            nets a, y, w
///     l0 : leaf_m (i, o)       cells c0, c1 of nand2
///     l1 : leaf_m (i, o)
///   b0 : blk (p, r)            cell g of nand2
///   x  : nand2
///   mac: macro1
/// ```
/// `leaf_m` is used twice, so the `uniquify` stage of `synthesize` copies it.
pub fn world() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let leaf = module(
        &mut t,
        "leaf_m",
        &[("i", PortDir::Input), ("o", PortDir::Output)],
    );
    cell(
        &mut t,
        leaf,
        "c0",
        "nand2",
        &[("A", "i"), ("B", "i"), ("Y", "n")],
    );
    cell(
        &mut t,
        leaf,
        "c1",
        "nand2",
        &[("A", "n"), ("B", "n"), ("Y", "o")],
    );
    let mid = module(
        &mut t,
        "mid",
        &[("a", PortDir::Input), ("y", PortDir::Output)],
    );
    sub(&mut t, mid, "l0", leaf, &[("i", "a"), ("o", "w")]);
    sub(&mut t, mid, "l1", leaf, &[("i", "w"), ("o", "y")]);
    let blk = module(
        &mut t,
        "blk",
        &[("p", PortDir::Input), ("r", PortDir::Output)],
    );
    cell(
        &mut t,
        blk,
        "g",
        "nand2",
        &[("A", "p"), ("B", "p"), ("Y", "r")],
    );
    let top = module(
        &mut t,
        "top",
        &[("clk", PortDir::Input), ("q", PortDir::Output)],
    );
    sub(&mut t, top, "m0", mid, &[("a", "clk"), ("y", "t")]);
    sub(&mut t, top, "b0", blk, &[("p", "t"), ("r", "q")]);
    cell(
        &mut t,
        top,
        "x",
        "nand2",
        &[("A", "t"), ("B", "clk"), ("Y", "u")],
    );
    cell(
        &mut t,
        top,
        "mac",
        "macro1",
        &[("A", "u"), ("B", "u"), ("Y", "v")],
    );
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("world");
    db
}

/// A UPF file in a fresh folder.
pub fn upf(text: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("main.upf");
    std::fs::write(&p, text).unwrap();
    let name = p.display().to_string();
    (dir, name)
}
