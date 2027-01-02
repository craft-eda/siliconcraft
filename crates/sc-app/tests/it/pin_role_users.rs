//! Every user of the pin role names the same driver on a net with a bidirectional pad pin
//! (#2007): the database rule `craft_db::PinRole`, the timer source, the synthesis refinement and the
//! hierarchy index of `sc-opt`. The checks of `sc-dft` (`tests/it/rules.rs`), `sc-synth` and `sc-power` have cases
//! of their own in their crates.
#![allow(clippy::unwrap_used, reason = "test helpers")]
#![allow(clippy::many_single_char_names, reason = "short names for pins")]

use std::sync::Arc;

use craft_core::id::{LibCellId, NetId, PinId};
use craft_db::library::{
    DelayKind, Footprint, Library, Master, MasterClass, MasterPin, PinDirection, PinUse, Symmetry,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PinRole, PortDir, ROOT_SCOPE, pin_role};
use craft_kernel::Env;
use craft_kernel::Job;
use craft_pass::Check;
use sc_netlist_logic::model::{Drv, Model};
use sc_opt::Hier;
use sc_synth::{NetlistRefinement, NetlistSubject};
use sc_timing::TimingSource;
use sc_timing::delay::PackedLib;
use sc_timing::source::netlist::NetlistSource;

pub(crate) fn pin(name: &str, dir: PinDirection) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: craft_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

pub(crate) fn master(name: &str, mut pins: Vec<MasterPin>) -> Master {
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    Master {
        name: name.into(),
        class: MasterClass::Core,
        size: craft_core::geom::Point { x: 1, y: 1 },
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
        footprint: craft_core::id::FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
        fixed_mask: false,
        mask_shift: Vec::new(),
    }
}

fn libs() -> LibSet {
    // `pad` has a bidirectional pin `IO`; `drv` an output `Y`; `snk` an input `A`.
    lib_set(vec![
        master("pad", vec![pin("IO", PinDirection::Inout)]),
        master("drv", vec![pin("Y", PinDirection::Output)]),
        master("snk", vec![pin("A", PinDirection::Input)]),
    ])
}

/// A library set of one library with the cells `masters`.
pub(crate) fn lib_set(mut masters: Vec<Master>) -> LibSet {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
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
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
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
    libs: LibSet,
    /// A net with a pad `IO` pin, a driver `Y` and a sink `A`.
    with_driver: NetId,
    /// A net with a pad `IO` pin and a sink `A`.
    alone: NetId,
    /// The pins by `(net, name)`.
    io: [PinId; 2],
    y: PinId,
}

fn build() -> Fx {
    build_named(["n0", "n1"])
}

fn build_named(net_names: [&str; 2]) -> Fx {
    let libs = libs();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    let mut nets = Vec::new();
    let mut io = Vec::new();
    let mut y = None;
    for (k, name) in net_names.into_iter().enumerate() {
        let n = t.add_net(ROOT_SCOPE, name, top).unwrap();
        let add = |t: &mut craft_db::Txn<'_>, inst: &str, cell: &str, p: &str| {
            let c = t.design().libs.as_deref().unwrap().cell(cell).unwrap();
            let u = t
                .add_inst(ROOT_SCOPE, inst, top, MasterRef::LibCell(c))
                .unwrap();
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
            pin
        };
        io.push(add(&mut t, &format!("pad{k}"), "pad", "IO"));
        add(&mut t, &format!("snk{k}"), "snk", "A");
        if k == 0 {
            y = Some(add(&mut t, "drv0", "drv", "Y"));
        }
        nets.push(n);
    }
    let _ = t.add_port(top, "unused", None, PortDir::Input).unwrap();
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("build");
    Fx {
        db,
        libs,
        with_driver: nets[0],
        alone: nets[1],
        io: io.try_into().unwrap(),
        y: y.unwrap(),
    }
}

/// The driver of the flat net named `net` as the timer source gives it.
fn timer_driver(db: &Db, libs: &LibSet, net: &str) -> Option<String> {
    let snap = db.snapshot();
    let src = NetlistSource::new(&snap).unwrap();
    let lib = PackedLib::build(libs).unwrap().0;
    let input = src.input(&lib, &Job::new(None)).unwrap();
    let names = src.names();
    input
        .nets
        .iter()
        .find(|n| names.net(n.name_id) == net)
        .unwrap()
        .driver
        .map(|p| names.pin(p))
}

#[test]
fn every_user_names_the_same_driver_on_a_net_with_a_pad_pin() {
    let fx = build();
    let snap = fx.db.snapshot();
    let d = &snap.design;
    let dirs = craft_db::port_dirs(d);
    let all = d.net_pins();
    for (net, name, want_pin, want_name) in [
        (fx.with_driver, "n0", fx.y, "drv0/Y"),
        (fx.alone, "n1", fx.io[1], "pad1/IO"),
    ] {
        // The database rule.
        let pins = all.row(net.index());
        let libs = Some(&fx.libs);
        let strong = craft_db::has_driver(d, libs, &dirs, pins, &[]);
        let got: Vec<PinId> = pins
            .iter()
            .copied()
            .filter(|&p| pin_role(d, libs, &dirs, p).drives(strong))
            .collect();
        assert_eq!(got, vec![want_pin], "craft-db on {name}");
        // The timer.
        assert_eq!(
            timer_driver(&fx.db, &fx.libs, name).as_deref(),
            Some(want_name),
            "sc-timing on {name}"
        );
    }
    // The hierarchy index of sc-opt: the pad pin is neither a driver nor a sink for it, so
    // both nets stay whole (the stated, conservative call-site rule), and the driver `Y` is one.
    let hier = Hier::new(d, &fx.libs).unwrap();
    assert_eq!(hier.pin_drives(d, fx.y), Some(true));
    for io in fx.io {
        assert_eq!(
            hier.pin_drives(d, io),
            None,
            "an inout is unknown for sc-opt"
        );
        assert_eq!(
            pin_role(d, Some(&fx.libs), &dirs, io),
            PinRole::DriverIfAlone
        );
    }
    assert!(hier.keeps_whole(fx.with_driver));
    assert!(hier.keeps_whole(fx.alone));
}

/// A lone pad pin drives its net, so renaming the net changes no load: the driver is the pad
/// pin, not the name of the net. With the pin as a reader the value of every sink follows the
/// net name and the check reports a difference.
#[test]
fn the_synthesis_refinement_keys_a_lone_pad_pin_as_the_driver() {
    let (a, b) = (build_named(["n0", "n1"]), build_named(["n0", "m1"]));
    let (a, b) = (NetlistSubject::new(a.db), NetlistSubject::new(b.db));
    let got = NetlistRefinement
        .check(&a, &b, &(), &Env::default(), 64)
        .unwrap();
    assert!(got.is_empty(), "{got:?}");
}

/// The load that is driven by a pad pin beside a real driver is keyed by the driver `Y`: the pad
/// is a reader there. A pad that becomes the driver of that net is a difference the check
/// describes by the pad pin.
#[test]
fn the_synthesis_refinement_names_the_driver_it_describes() {
    let a = build();
    let mut b = build();
    let y = b.y;
    let mut t = b.db.begin();
    t.connect(y, None).unwrap();
    let _ = t.commit("y off");
    let (a, b) = (NetlistSubject::new(a.db), NetlistSubject::new(b.db));
    let got = NetlistRefinement
        .check(&a, &b, &(), &Env::default(), 64)
        .unwrap();
    assert!(got.iter().any(|m| m.before.contains("drv0.Y")), "{got:?}");
    assert!(got.iter().any(|m| m.after.contains("pad0.IO")), "{got:?}");
}

/// A net `pads` with two pad pins, no driver and a sink. `swap` makes the instance of the
/// pad `y` come before the pad `x`, so the lowest pin ID is the other pad.
fn two_pads(swap: bool) -> (Db, LibSet) {
    let libs = libs();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    let n = t.add_net(ROOT_SCOPE, "pads", top).unwrap();
    let mut names = ["x", "y"];
    if swap {
        names.reverse();
    }
    for (inst, cell, p) in [
        (names[0], "pad", "IO"),
        (names[1], "pad", "IO"),
        ("snk", "snk", "A"),
    ] {
        let c = t.design().libs.as_deref().unwrap().cell(cell).unwrap();
        let u = t
            .add_inst(ROOT_SCOPE, inst, top, MasterRef::LibCell(c))
            .unwrap();
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("build");
    (db, libs)
}

/// Several pad pins and no driver: one of them drives, the one of the timer (the lowest pin
/// ID, a port first), for the database rule, the timer, the scan model and the refinement.
#[test]
fn every_user_names_the_same_single_driver_among_several_pad_pins() {
    let (db, libs) = two_pads(false);
    let snap = db.snapshot();
    let d = &snap.design;
    let net = NetId::new(0);
    let pins = d.net_pins().row(net.index()).to_vec();
    let (lowest, other) = (pins[0], pins[1]);
    assert!(lowest < other);
    // The timer.
    assert_eq!(
        timer_driver(&db, &libs, "pads").as_deref(),
        Some("x/IO"),
        "sc-timing"
    );
    // The scan model: one driver, not several.
    let top = d.top.unwrap();
    let model = Model::new(d, &libs, top).unwrap();
    let m = &model.mods[0];
    let ix = m.net_ix(net).unwrap();
    assert!(
        matches!(m.driver[ix], Drv::Cell { pin, .. } if pin == lowest),
        "sc-netlist-logic: {:?}",
        m.driver[ix]
    );
    // The refinement: of two designs that differ only in which pad has the lower ID, the
    // driver differs, and the check names both.
    let (db2, _) = two_pads(true);
    let got = NetlistRefinement
        .check(
            &NetlistSubject::new(db),
            &NetlistSubject::new(db2),
            &(),
            &Env::default(),
            64,
        )
        .unwrap();
    assert!(got.iter().any(|m| m.before.contains("x.IO")), "{got:?}");
    assert!(got.iter().any(|m| m.after.contains("y.IO")), "{got:?}");
}

/// The inout port of an inner module is the boundary to its parent, not a pad: the pad pin
/// inside drives the net, as it does in the flat view of the timer.
#[test]
fn a_port_of_an_inner_module_is_not_preferred_over_a_pad_pin() {
    let libs = libs();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    let sub = t.add_module("sub");
    t.add_inst(ROOT_SCOPE, "u_sub", top, MasterRef::Module(sub))
        .unwrap();
    let n = t.add_net(ROOT_SCOPE, "n", sub).unwrap();
    let c = t.design().libs.as_deref().unwrap().cell("pad").unwrap();
    let u = t
        .add_inst(ROOT_SCOPE, "pad", sub, MasterRef::LibCell(c))
        .unwrap();
    let pin = t.add_pin(u, "IO").unwrap();
    t.connect(pin, Some(n)).unwrap();
    let port = t.add_port(sub, "P", None, PortDir::Inout).unwrap();
    t.connect_port(port, Some(n)).unwrap();
    t.set_top(Some(top)).unwrap();
    let _ = t.commit("build");
    let snap = db.snapshot();
    let model = Model::new(&snap.design, &libs, top).unwrap();
    let m = &model.mods[model.row_of(sub).unwrap()];
    let got = m.driver[m.net_ix(n).unwrap()];
    assert!(
        matches!(got, Drv::Cell { pin: p, .. } if p == pin),
        "sc-netlist-logic: {got:?}"
    );
}
