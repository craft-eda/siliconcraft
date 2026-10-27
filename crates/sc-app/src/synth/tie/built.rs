//! Tests on hand-built libraries and designs. They need no external library files.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::knob::{KnobValue, Knobs};
use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId, ModuleId, NetId};
use sc_db::library::{
    DelayKind, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection, PinUse,
    SeqKind, Sequential, Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PortDir};
use sc_kernel::Ctx;
use serde_json::json;

use super::{TieKnobs, pick_from};
use crate::{BuildId, Registry};

fn pin(name: &str, dir: PinDirection, function: Option<bool>, cap_ff: f64) -> MasterPin {
    MasterPin {
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: function.map(|v| Function::TruthTable {
            vars: Vec::new(),
            bits: u64::from(v),
        }),
        three_state: None,
        shapes: Vec::new(),
    }
}

fn master(name: &str, area: f64, pins: Vec<MasterPin>) -> Master {
    Master {
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
        dont_use: false,
        has_liberty: true,
        liberty_footprint: None,
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
    }
}

/// A tie cell with a constant 0 output `Z0` and a constant 1 output `Z1`.
fn tie(name: &str, area: f64) -> Master {
    master(
        name,
        area,
        vec![
            pin("Z0", PinDirection::Output, Some(false), 0.0),
            pin("Z1", PinDirection::Output, Some(true), 0.0),
        ],
    )
}

fn load_cell(name: &str) -> Master {
    master(name, 1.0, vec![pin("A", PinDirection::Input, None, 1.0)])
}

fn library(mut masters: Vec<Master>) -> Library {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    Library {
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    }
}

fn libset(masters: Vec<Master>) -> LibSet {
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library(masters)),
        }],
    )
    .unwrap()
}

fn pick_name(masters: Vec<Master>, value: bool) -> Option<String> {
    let libs = libset(masters);
    let n = libs.cell_count();
    pick_from(
        (0..n).map(|i| (LibCellId::new(i), libs.master(LibCellId::new(i)))),
        value,
    )
    .map(|c| libs.master(c.cell).name.clone())
}

#[test]
fn smaller_area_wins() {
    for value in [false, true] {
        let got = pick_name(vec![tie("a_big", 3.0), tie("b_small", 2.0)], value);
        assert_eq!(got.as_deref(), Some("b_small"));
    }
}

#[test]
fn equal_area_takes_the_lower_id() {
    let got = pick_name(vec![tie("b_tie", 2.0), tie("a_tie", 2.0)], true);
    assert_eq!(got.as_deref(), Some("a_tie"));
}

#[test]
fn unusable_cells_are_not_picked() {
    let mut with_input = tie("c_input", 0.1);
    with_input
        .pins
        .push(pin("A", PinDirection::Input, None, 1.0));
    with_input.pins.sort_by(|a, b| a.name.cmp(&b.name));
    let mut sequential = tie("c_seq", 0.1);
    sequential.seq = Some(Sequential {
        kind: SeqKind::Latch,
        clocked_on: Some(Function::TruthTable {
            vars: Vec::new(),
            bits: 1,
        }),
        next_state: Some(Function::TruthTable {
            vars: Vec::new(),
            bits: 1,
        }),
        clear: None,
        preset: None,
        clock_gate: None,
    });
    let mut three_state = tie("c_tri", 0.1);
    for p in &mut three_state.pins {
        p.three_state = Some(Function::TruthTable {
            vars: Vec::new(),
            bits: 1,
        });
    }
    let mut unused = tie("c_unused", 0.1);
    unused.dont_use = true;
    let mut block = tie("c_block", 0.1);
    block.class = MasterClass::Block;
    // A cell with a LEF class and no Liberty function.
    let mut no_function = tie("c_nofn", 0.1);
    no_function.class = MasterClass::CoreTieHigh;
    for p in &mut no_function.pins {
        p.function = None;
    }
    for bad in [
        with_input,
        sequential,
        three_state,
        unused,
        block,
        no_function,
    ] {
        let name = bad.name.clone();
        for value in [false, true] {
            assert_eq!(pick_name(vec![bad.clone()], value), None, "{name}");
            // The good cell is larger, and still wins.
            let got = pick_name(vec![bad.clone(), tie("z_good", 9.0)], value);
            assert_eq!(got.as_deref(), Some("z_good"), "{name}");
        }
    }
}

fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in TieKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

/// A design with the library `masters` and the modules `top` (and `sub`, instantiated by
/// `top`).
struct Built {
    ctx: Ctx,
    reg: Registry,
    top: ModuleId,
    sub: ModuleId,
    libs: Arc<LibSet>,
}

fn built(masters: Vec<Master>) -> Built {
    let mut ctx = new_ctx();
    let mut t = ctx.db.begin();
    t.set_libs(libset(masters)).unwrap();
    let top = t.add_module("top");
    let sub = t.add_module("sub");
    t.add_inst("u_sub", top, MasterRef::Module(sub)).unwrap();
    let _ = t.commit("built");
    let libs = ctx.db.snapshot().design.libs.clone().unwrap();
    Built {
        ctx,
        reg: standard(),
        top,
        sub,
        libs,
    }
}

impl Built {
    /// Adds a `load` cell instance whose pin `A` is on the constant net of `module`.
    fn load(&mut self, module: ModuleId, name: &str, value: bool) {
        let cell = self.libs.cell("load").unwrap();
        let mut t = self.ctx.db.begin();
        let net = t.add_const_net(module, value).unwrap();
        let inst = t.add_inst(name, module, MasterRef::LibCell(cell)).unwrap();
        let p = t.add_pin(inst, "A").unwrap();
        t.connect(p, Some(net)).unwrap();
        let _ = t.commit("load");
    }

    fn run(&mut self) -> Result<serde_json::Value, sc_api::diag::Diagnostic> {
        self.reg
            .command("synth.insert_ties")
            .unwrap()
            .run_json(&mut self.ctx, json!({}))
    }

    /// The net of the pin `A` of the instance `inst`.
    fn net_of(&self, inst: &str) -> NetId {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        let id = (0..d.insts.len())
            .find(|&i| self.ctx.db.name(*d.insts.name.get(i)) == inst)
            .unwrap();
        let pins = d.pins_of(sc_core::id::InstId::new(id));
        d.pins.net.get(pins[0].raw()).unwrap()
    }

    /// The names of the instances of `module` that start with `tie_`.
    fn ties(&self, module: ModuleId) -> Vec<String> {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == module)
            .map(|i| self.ctx.db.name(*d.insts.name.get(i)).to_owned())
            .filter(|n| n.starts_with("tie_"))
            .collect()
    }
}

#[test]
fn modules_are_named_and_tied_separately() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let (top, sub) = (b.top, b.sub);
    b.load(top, "l0", true);
    b.load(top, "l1", true);
    b.load(sub, "m0", true);
    b.load(sub, "m1", false);
    let out = b.run().unwrap();
    assert_eq!(out["ties_high"], 2);
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["loads"], 4);
    assert_eq!(b.ties(top), ["tie_hi_0"]);
    assert_eq!(b.ties(sub), ["tie_lo_0", "tie_hi_0"]);
    // Loads of one module and value share a net, others do not.
    assert_eq!(b.net_of("l0"), b.net_of("l1"));
    assert_ne!(b.net_of("l0"), b.net_of("m0"));
    assert_ne!(b.net_of("m0"), b.net_of("m1"));
}

#[test]
fn the_tie_output_capacitance_limit_splits_the_loads() {
    // Input capacitances of the loads, in order. With the limit 3.0 the first two fill it
    // exactly, the next two do too, and the last is over the limit alone.
    let caps = [2.0, 1.0, 1.5, 1.5, 3.5];
    let mut limited = tie("tie1", 2.0);
    for p in &mut limited.pins {
        p.max_cap_ff = Some(3.0);
    }
    let mut masters = vec![limited];
    for (i, c) in caps.iter().enumerate() {
        masters.push(master(
            &format!("load{i}"),
            1.0,
            vec![pin("A", PinDirection::Input, None, *c)],
        ));
    }
    masters.push(load_cell("load"));
    let mut b = built(masters);
    let top = b.top;
    for i in 0..caps.len() {
        let cell = b.libs.cell(&format!("load{i}")).unwrap();
        let mut t = b.ctx.db.begin();
        let net = t.add_const_net(top, true).unwrap();
        let inst = t
            .add_inst(&format!("l{i}"), top, MasterRef::LibCell(cell))
            .unwrap();
        let p = t.add_pin(inst, "A").unwrap();
        t.connect(p, Some(net)).unwrap();
        let _ = t.commit("load");
    }
    let out = b.run().unwrap();
    assert_eq!(out["ties_high"], 3);
    assert_eq!(out["loads"], 5);
    assert_eq!(b.net_of("l0"), b.net_of("l1"));
    assert_eq!(b.net_of("l2"), b.net_of("l3"));
    assert_ne!(b.net_of("l1"), b.net_of("l2"));
    // A load that is over the limit alone still gets a tie.
    assert_ne!(b.net_of("l3"), b.net_of("l4"));
    assert_ne!(b.net_of("l1"), b.net_of("l4"));
}

#[test]
fn a_cell_with_one_value_under_tie_cell_is_app0902() {
    let mut zero_only = tie("zero_only", 1.0);
    zero_only.pins.retain(|p| p.name == "Z0");
    let mut b = built(vec![tie("tie1", 2.0), zero_only, load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    let map: BTreeMap<String, String> = [("zero_only".to_owned(), "both".to_owned())].into();
    b.ctx
        .env
        .knobs
        .insert("tie.cell".into(), KnobValue::Map(map));
    let before = b.ctx.db.snapshot().epoch;
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0902", "{e:?}");
    assert!(
        e.message.contains("zero_only") && e.message.contains("constant 1"),
        "{}",
        e.message
    );
    assert_eq!(b.ctx.db.snapshot().epoch, before);
}

#[test]
fn an_input_port_on_a_constant_net_is_app0903() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    let mut t = b.ctx.db.begin();
    let net = t.add_const_net(top, true).unwrap();
    let port = t.add_port(top, "p", None, PortDir::Input).unwrap();
    t.connect_port(port, Some(net)).unwrap();
    let _ = t.commit("port");
    let before = b.ctx.db.snapshot().epoch;
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0903", "{e:?}");
    assert!(
        e.message.contains("input port `p`") && e.message.contains("`<const1>`"),
        "{}",
        e.message
    );
    assert_eq!(b.ctx.db.snapshot().epoch, before);
}

#[test]
fn a_cell_with_a_lef_class_and_no_function_gives_the_hint() {
    let mut lef_only = tie("lef_only", 1.0);
    lef_only.class = MasterClass::CoreTieHigh;
    for p in &mut lef_only.pins {
        p.function = None;
    }
    let mut b = built(vec![lef_only, load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    assert!(
        e.message.contains("Liberty output function"),
        "{}",
        e.message
    );
}

fn set_cells(b: &mut Built, cells: &[(&str, &str)]) {
    let map: BTreeMap<String, String> = cells
        .iter()
        .map(|(n, w)| ((*n).to_owned(), (*w).to_owned()))
        .collect();
    b.ctx
        .env
        .knobs
        .insert("tie.cell".into(), KnobValue::Map(map));
}

#[test]
fn every_tie_cell_entry_is_checked_also_when_unused() {
    let mut zero_only = tie("zero_only", 1.0);
    zero_only.pins.retain(|p| p.name == "Z0");
    let mut b = built(vec![
        tie("tie1", 2.0),
        tie("tie2", 3.0),
        zero_only,
        load_cell("load"),
    ]);
    // The design has no constant net.
    let before = b.ctx.db.snapshot().epoch;
    for (cells, needle) in [
        (vec![("no_such_cell", "low")], "`no_such_cell`"),
        (vec![("zero_only", "high")], "constant 1"),
        (vec![("zero_only", "both")], "constant 1"),
        (vec![("load", "low")], "`load`"),
        (
            vec![("tie1", "high"), ("tie2", "both")],
            "constant 1 to more than one cell: tie1, tie2",
        ),
    ] {
        set_cells(&mut b, &cells);
        let e = b.run().unwrap_err();
        assert_eq!(e.code().as_str(), "APP0902", "{e:?}");
        assert!(e.message.contains(needle), "{}", e.message);
        let _ = b.ctx.env.events.take_sorted();
    }
    assert_eq!(b.ctx.db.snapshot().epoch, before);
    // Valid entries pass, used or not.
    set_cells(&mut b, &[("zero_only", "low"), ("tie2", "high")]);
    let out = b.run().unwrap();
    assert_eq!(out["ties_low"], 0);
}
