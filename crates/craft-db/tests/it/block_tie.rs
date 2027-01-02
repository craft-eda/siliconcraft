//! `DB0229`: an output port on a constant net of a block may move to a net that a new tie drives.
#![allow(clippy::unwrap_used, reason = "test helpers outside test functions")]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId, ModuleId, NetId, PortId};
use craft_db::block::BlockCopy;
use craft_db::library::{
    DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection,
    PinUse, Symmetry,
};
use craft_db::{Db, DbError, LibSet, LoadedLib, MasterRef, PortDir, ROOT_SCOPE};

pub(crate) fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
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
        function,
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

pub(crate) fn master(name: &str, pins: Vec<MasterPin>) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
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
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

fn tie(name: &str, value: u64) -> Master {
    let f = Function::TruthTable {
        vars: Vec::new(),
        bits: value,
    };
    master(name, vec![pin("Y", PinDirection::Output, Some(f))])
}

/// `tie0`, `tie1` and a buffer `buf` (input `A`, output `Y`).
fn libs() -> LibSet {
    let f = Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b10,
    };
    let buf = master(
        "buf",
        vec![
            pin("A", PinDirection::Input, None),
            pin("Y", PinDirection::Output, Some(f)),
        ],
    );
    let mut masters = vec![tie("tie0", 0), tie("tie1", 1), buf];
    masters.sort_by(|a, b| a.name.cmp(&b.name));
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

struct Built {
    blk: ModuleId,
    /// The net of the output port `o`.
    out: NetId,
    /// The net of the input port `i`.
    ins: NetId,
    /// A net that a tie cell of the block drives (`oldtie`, constant 1).
    x: NetId,
    port_o: PortId,
    /// A second output port on the same net as `o`.
    port_o2: PortId,
    port_i: PortId,
    libs: LibSet,
}

/// A block `blk` with input `i` and output `o`; `o` has no driver and is the constant `value`.
/// It holds a tie `oldtie` of 1 on the net `x`. `top` has three instances of the block.
fn build(db: &mut Db, value: Option<bool>) -> Built {
    let libs = libs();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let blk = t.add_module("blk");
    let mut nets = Vec::new();
    let mut ports = Vec::new();
    for (p, dir) in [("i", PortDir::Input), ("o", PortDir::Output)] {
        let n = t.add_net(ROOT_SCOPE, p, blk).unwrap();
        let port = t.add_port(blk, p, None, dir).unwrap();
        t.connect_port(port, Some(n)).unwrap();
        nets.push(n);
        ports.push(port);
    }
    t.set_net_constant(nets[1], value).unwrap();
    let port_o2 = t.add_port(blk, "o2", None, PortDir::Output).unwrap();
    t.connect_port(port_o2, Some(nets[1])).unwrap();
    let x = t.add_net(ROOT_SCOPE, "x", blk).unwrap();
    let top = t.add_module("top");
    let ti = t.add_net(ROOT_SCOPE, "ti", top).unwrap();
    let to = t.add_net(ROOT_SCOPE, "to", top).unwrap();
    for k in 0..3 {
        let u = t
            .add_inst(ROOT_SCOPE, &format!("b{k}"), top, MasterRef::Module(blk))
            .unwrap();
        for (p, n) in [("i", ti), ("o", to)] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
    }
    let one = libs.cell("tie1").unwrap();
    let old = t
        .add_inst(ROOT_SCOPE, "oldtie", blk, MasterRef::LibCell(one))
        .unwrap();
    let pin = t.add_pin(old, "Y").unwrap();
    t.connect(pin, Some(x)).unwrap();
    t.set_top(Some(top)).unwrap();
    craft_db::set_block(&mut t, "blk").unwrap();
    let _ = t.commit("build");
    Built {
        blk,
        out: nets[1],
        ins: nets[0],
        x,
        port_o: ports[1],
        port_o2,
        port_i: ports[0],
        libs,
    }
}

fn add_cell(t: &mut craft_db::Txn, b: &Built, name: &str, cell: &str, pins: &[(&str, NetId)]) {
    let id = b.libs.cell(cell).unwrap();
    let u = t
        .add_inst(ROOT_SCOPE, name, b.blk, MasterRef::LibCell(id))
        .unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(u, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
}

/// The edit of a tie: a new net `tn`, the tie `cell` on it and the port `o` moved to it.
fn tie_edit(t: &mut craft_db::Txn, b: &Built, cell: &str) -> NetId {
    let tn = t.add_net(ROOT_SCOPE, "tn", b.blk).unwrap();
    add_cell(t, b, "tie", cell, &[("Y", tn)]);
    t.connect_port(b.port_o, Some(tn)).unwrap();
    tn
}

/// Edits a copy of the block with `edit` and writes it back: the refusal as (code, message), or
/// `None` when it is applied.
fn run(
    value: Option<bool>,
    edit: impl FnOnce(&mut craft_db::Txn, &Built),
) -> (Db, Built, Option<(String, String)>) {
    let mut db = Db::new();
    let b = build(&mut db, value);
    let mut copy = BlockCopy::new(&db, b.blk).unwrap();
    let mut t = copy.db_mut().begin();
    edit(&mut t, &b);
    let _ = t.commit("edit");
    let mut t = db.begin();
    let r = copy.write_back(&mut t);
    let out = match r {
        Ok(()) => {
            let _ = t.commit("write back");
            None
        }
        Err(e) => Some(refused(e)),
    };
    (db, b, out)
}

fn refused(e: DbError) -> (String, String) {
    let msg = e.to_string();
    (
        craft_api::diag::Diagnostic::from(e)
            .code()
            .as_str()
            .to_owned(),
        msg,
    )
}

fn insts_in(db: &Db, m: ModuleId) -> Vec<String> {
    let d = db.snapshot().design;
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m)
        .map(|i| d.inst_local(i).to_owned())
        .collect()
}

fn constant_of(db: &Db, n: NetId) -> Option<bool> {
    db.snapshot().design.nets.constant_of(n)
}

fn port_net_name(db: &Db, p: PortId) -> String {
    let d = db.snapshot().design;
    let n = d.ports.net_of(p).unwrap();
    d.net_local(n.raw()).to_owned()
}

/// The refusal of a tie edit: code `DB0229` and a message with `part`.
fn refuses(value: bool, edit: impl FnOnce(&mut craft_db::Txn, &Built), part: &str) {
    let (db, b, r) = run(Some(value), edit);
    let (code, msg) = r.unwrap();
    assert_eq!(code, "DB0229", "{msg}");
    assert!(msg.contains(part), "{msg}");
    // Nothing changed.
    assert_eq!(port_net_name(&db, b.port_o), "o");
    assert_eq!(insts_in(&db, b.blk), ["oldtie"]);
}

#[test]
fn a_port_on_a_constant_net_moves_to_the_net_of_a_new_tie() {
    let (db, b, r) = run(Some(true), |t, b| {
        tie_edit(t, b, "tie1");
    });
    assert_eq!(r, None);
    assert_eq!(insts_in(&db, b.blk), ["oldtie", "tie"]);
    assert_eq!(port_net_name(&db, b.port_o), "tn");
    // The old net stays constant.
    assert_eq!(constant_of(&db, b.out), Some(true));
}

#[test]
fn the_old_net_may_die() {
    let (db, b, r) = run(Some(false), |t, b| {
        let tn = tie_edit(t, b, "tie0");
        t.connect_port(b.port_o2, Some(tn)).unwrap();
        t.delete_nets(&[b.out]).unwrap();
    });
    assert_eq!(r, None);
    assert_eq!(port_net_name(&db, b.port_o), "tn");
    assert!(!*db.snapshot().design.nets.alive.get(b.out.raw()));
}

#[test]
fn the_old_net_may_lose_its_mark_when_nothing_is_left_on_it() {
    let (db, b, r) = run(Some(true), |t, b| {
        let tn = tie_edit(t, b, "tie1");
        t.connect_port(b.port_o2, Some(tn)).unwrap();
        t.set_net_constant(b.out, None).unwrap();
    });
    assert_eq!(r, None);
    assert_eq!(constant_of(&db, b.out), None);
}

#[test]
fn an_old_net_that_lost_its_mark_with_a_pin_on_it_is_refused() {
    refuses(
        true,
        |t, b| {
            tie_edit(t, b, "tie1");
            add_cell(t, b, "ld", "buf", &[("A", b.out)]);
            t.set_net_constant(b.out, None).unwrap();
        },
        "a pin is still on",
    );
}

#[test]
fn an_old_net_that_lost_its_mark_with_a_port_on_it_is_refused() {
    // The port `o2` stays on the old net.
    refuses(
        true,
        |t, b| {
            tie_edit(t, b, "tie1");
            t.set_net_constant(b.out, None).unwrap();
        },
        "a port is still on",
    );
}

#[test]
fn two_ports_may_move_to_the_net_of_one_tie() {
    let (db, b, r) = run(Some(true), |t, b| {
        let tn = tie_edit(t, b, "tie1");
        t.connect_port(b.port_o2, Some(tn)).unwrap();
        t.set_net_constant(b.out, None).unwrap();
    });
    assert_eq!(r, None);
    assert_eq!(port_net_name(&db, b.port_o2), "tn");
}

#[test]
fn a_tie_of_the_other_value_is_refused() {
    refuses(
        true,
        |t, b| {
            tie_edit(t, b, "tie0");
        },
        "is no tie of the constant 1",
    );
}

#[test]
fn two_drivers_on_the_new_net_are_refused() {
    refuses(
        true,
        |t, b| {
            let tn = tie_edit(t, b, "tie1");
            add_cell(t, b, "tie_b", "tie1", &[("Y", tn)]);
        },
        "has 2 drivers, not 1",
    );
}

#[test]
fn a_new_net_with_no_driver_is_refused() {
    refuses(
        true,
        |t, b| {
            let tn = t.add_net(ROOT_SCOPE, "tn", b.blk).unwrap();
            t.connect_port(b.port_o, Some(tn)).unwrap();
        },
        "has 0 drivers, not 1",
    );
}

#[test]
fn a_driver_with_a_signal_input_is_refused() {
    refuses(
        true,
        |t, b| {
            let tn = t.add_net(ROOT_SCOPE, "tn", b.blk).unwrap();
            add_cell(t, b, "buf", "buf", &[("A", b.ins), ("Y", tn)]);
            t.connect_port(b.port_o, Some(tn)).unwrap();
        },
        "is no tie of the constant 1",
    );
}

#[test]
fn an_old_instance_as_the_driver_is_refused() {
    refuses(
        true,
        |t, b| {
            let tn = t.add_net(ROOT_SCOPE, "tn", b.blk).unwrap();
            let d = t.design();
            let old = (0..d.insts.len())
                .find(|&i| d.inst_local(i) == "oldtie")
                .unwrap();
            let pin = d.pins_of(craft_core::id::InstId::new(old))[0];
            t.connect(pin, Some(tn)).unwrap();
            t.connect_port(b.port_o, Some(tn)).unwrap();
        },
        "not an instance the edit made",
    );
}

#[test]
fn a_new_net_marked_constant_is_refused() {
    refuses(
        true,
        |t, b| {
            let tn = tie_edit(t, b, "tie1");
            t.set_net_constant(tn, Some(true)).unwrap();
        },
        "is marked constant",
    );
}

#[test]
fn a_move_to_an_old_net_is_refused() {
    refuses(
        true,
        |t, b| {
            t.connect_port(b.port_o, Some(b.x)).unwrap();
        },
        "not a net the edit made",
    );
}

#[test]
fn a_port_that_was_not_on_a_constant_net_is_refused() {
    let mut db = Db::new();
    let b = build(&mut db, None);
    let mut copy = BlockCopy::new(&db, b.blk).unwrap();
    let mut t = copy.db_mut().begin();
    tie_edit(&mut t, &b, "tie1");
    let _ = t.commit("edit");
    let mut t = db.begin();
    let (code, msg) = refused(copy.write_back(&mut t).unwrap_err());
    assert_eq!(code, "DB0229");
    assert!(msg.contains("the old net was not constant"), "{msg}");
}

#[test]
fn an_old_net_that_changes_its_constant_is_refused() {
    refuses(
        true,
        |t, b| {
            tie_edit(t, b, "tie1");
            t.set_net_constant(b.out, Some(false)).unwrap();
        },
        "the old net changed its constant",
    );
}

#[test]
fn an_input_port_that_moves_is_refused() {
    refuses(
        true,
        |t, b| {
            let tn = t.add_net(ROOT_SCOPE, "tn", b.blk).unwrap();
            add_cell(t, b, "tie", "tie1", &[("Y", tn)]);
            t.connect_port(b.port_i, Some(tn)).unwrap();
        },
        "puts port `i` of module `blk` on another net",
    );
}

#[test]
fn a_driver_on_the_constant_port_net_itself_is_refused() {
    refuses(
        true,
        |t, b| {
            t.set_net_constant(b.out, None).unwrap();
            add_cell(t, b, "tie", "tie1", &[("Y", b.out)]);
        },
        "from 0 to 1",
    );
}
