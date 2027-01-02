//! Why this file is Rust: the pass `insert_ties` on hand-built libraries and designs (tie cells
//! with several outputs, capacitance limits, flags and special classes) that an IR text cannot
//! write, with the checks of the epoch and of the events. They need no external library files.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::knob::{KnobValue, Knobs as _};
use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId, ModuleId, NetId};
use craft_db::library::{
    DelayKind, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection, PinUse,
    SeqKind, Sequential, Symmetry,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PortDir};
use craft_kernel::Ctx;
use craft_pass::run_pass;
use sc_synth::insert_ties::pick_from;
use sc_synth::{DontUse, InsertTies, NetlistRefinement, TieKnobs, with_subject};
use serde_json::json;

fn pin(name: &str, dir: PinDirection, function: Option<bool>, cap_ff: f64) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: function.map(|v| Function::TruthTable {
            vars: Vec::new(),
            bits: u64::from(v),
        }),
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

fn master(name: &str, area: f64, pins: Vec<MasterPin>) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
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
        &DontUse::none(),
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
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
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
    for d in sc_synth::dev_knob_defs()
        .into_iter()
        .chain(TieKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

/// A design with the library `masters` and the modules `top` (and `sub`, instantiated by
/// `top`).
struct Built {
    ctx: Ctx,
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
    t.add_inst(craft_db::ROOT_SCOPE, "u_sub", top, MasterRef::Module(sub))
        .unwrap();
    let _ = t.commit("built");
    let libs = ctx.db.snapshot().design.libs.clone().unwrap();
    Built {
        ctx,
        top,
        sub,
        libs,
    }
}

impl Built {
    /// Adds a `load` cell instance whose pin `A` is on the constant net of `module`.
    fn load(&mut self, module: ModuleId, name: &str, value: bool) {
        self.load_of("load", module, name, value);
    }

    /// Adds an instance of the cell `cell`, whose pin `A` is on the constant net of `module`.
    fn load_of(&mut self, cell: &str, module: ModuleId, name: &str, value: bool) {
        let cell = self.libs.cell(cell).unwrap();
        let mut t = self.ctx.db.begin();
        let net = t.add_const_net(module, value).unwrap();
        // A cell is made in the scope whose path its flat name starts with.
        let d = t.design().clone();
        let (scope, local) = craft_core::hier_name::scopes(name)
            .find_map(|(prefix, local)| {
                (0..d.scopes.len())
                    .map(|i| craft_core::id::ScopeId::new(i + 1))
                    .find(|&s| {
                        d.scopes.owner_of(s) == Some(module)
                            && d.scopes.path_of(s).is_some_and(|p| {
                                craft_core::names::NameLookup::name(&d, p) == prefix
                            })
                    })
                    .map(|s| (s, local))
            })
            .unwrap_or((craft_core::id::ScopeId::ROOT, name));
        let inst = t
            .add_inst(scope, local, module, MasterRef::LibCell(cell))
            .unwrap();
        let p = t.add_pin(inst, "A").unwrap();
        t.connect(p, Some(net)).unwrap();
        let _ = t.commit("load");
    }

    fn run(&mut self) -> Result<serde_json::Value, craft_api::diag::Diagnostic> {
        self.run_with(None)
    }

    fn run_with(
        &mut self,
        fault: Option<sc_synth::TieFault>,
    ) -> Result<serde_json::Value, craft_api::diag::Diagnostic> {
        let mut pass = InsertTies {
            fault,
            ..InsertTies::default()
        };
        let ctx = &mut self.ctx;
        with_subject(&mut ctx.db, |s| {
            run_pass(&mut ctx.env, &mut pass, s, &NetlistRefinement)
        })?;
        let r = &pass.report;
        Ok(json!({
            "ties_low": r.ties_low,
            "ties_high": r.ties_high,
            "ties_both": r.ties_both,
            "loads": r.loads,
            "ties_in_design": r.cells_in_design,
            "cell_low": r.cell_low,
            "cell_high": r.cell_high,
        }))
    }

    /// The net of the pin `A` of the instance `inst`.
    fn net_of(&self, inst: &str) -> NetId {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        let id = (0..d.insts.len())
            .find(|&i| d.inst_name(i) == inst)
            .unwrap();
        let pins = d.pins_of(craft_core::id::InstId::new(id));
        d.pins.net.get(pins[0].raw()).unwrap()
    }

    /// The names of the instances of `module` that start with `tie_`.
    fn ties(&self, module: ModuleId) -> Vec<String> {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == module)
            .map(|i| d.inst_name(i).into_owned())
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
    assert_eq!(b.ties(sub), ["tie_both_0"]);
    assert_eq!(out["ties_both"], 1);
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
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("l{i}"),
                top,
                MasterRef::LibCell(cell),
            )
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

/// A cell with a supply pin `VPWR` and no signal pin.
fn supply_cell(name: &str) -> Master {
    let mut vpwr = pin("VPWR", PinDirection::Inout, None, 0.0);
    vpwr.use_ = PinUse::Power;
    master(name, 1.0, vec![vpwr])
}

impl Built {
    /// Adds an instance of `supply` whose pin `VPWR` is on the constant net of `module`.
    fn supply(&mut self, module: ModuleId, name: &str, value: bool) -> craft_core::id::PinId {
        let cell = self.libs.cell("supply").unwrap();
        let mut t = self.ctx.db.begin();
        let net = t.add_const_net(module, value).unwrap();
        let inst = t
            .add_inst(
                craft_core::id::ScopeId::ROOT,
                name,
                module,
                MasterRef::LibCell(cell),
            )
            .unwrap();
        let p = t.add_pin(inst, "VPWR").unwrap();
        t.connect(p, Some(net)).unwrap();
        let _ = t.commit("supply");
        p
    }
}

/// A supply pin on a constant net is neither a driver nor a load: it gets no tie cell and stays
/// on the constant net, beside a signal load that does get one.
#[test]
fn a_supply_pin_on_a_constant_net_gets_no_tie_cell() {
    let mut b = built(vec![
        tie("tie1", 2.0),
        load_cell("load"),
        supply_cell("supply"),
    ]);
    let top = b.top;
    let vpwr = b.supply(top, "p0", true);
    // Only the supply pin is on the net: nothing to tie.
    let out = b.run().unwrap();
    assert_eq!(out["loads"], 0, "{out}");
    assert!(b.ties(top).is_empty(), "{:?}", b.ties(top));
    // With a signal load beside it, that load alone is tied.
    b.load(top, "l0", true);
    let out = b.run().unwrap();
    assert_eq!(out["loads"], 1, "{out}");
    assert_eq!(b.ties(top).len(), 1, "{:?}", b.ties(top));
    let snap = b.ctx.db.snapshot();
    let d = &snap.design;
    let net = (*d.pins.net.get(vpwr.raw())).unwrap();
    assert!(
        d.nets.constant_of(net).is_some(),
        "the supply pin stays on the constant net"
    );
    assert_ne!(net, b.net_of("l0"));
}

/// Only a supply pin of the master is left alone: a pin the master does not have is still a load
/// and gets its tie.
#[test]
fn a_pin_the_master_lacks_on_a_constant_net_is_still_tied() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    let cell = b.libs.cell("load").unwrap();
    let mut t = b.ctx.db.begin();
    let net = t.add_const_net(top, true).unwrap();
    let inst = t
        .add_inst(
            craft_core::id::ScopeId::ROOT,
            "odd",
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    let p = t.add_pin(inst, "NOPE").unwrap();
    t.connect(p, Some(net)).unwrap();
    let _ = t.commit("odd");
    let out = b.run().unwrap();
    assert_eq!(out["loads"], 1, "{out}");
    assert_eq!(b.ties(top).len(), 1, "{:?}", b.ties(top));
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

/// The names of the tie instances and their cells in `module`, as `(instance, cell)`.
fn tie_cells(b: &Built, module: ModuleId) -> Vec<(String, String)> {
    let snap = b.ctx.db.snapshot();
    let d = &snap.design;
    b.ties(module)
        .into_iter()
        .map(|n| {
            let i = (0..d.insts.len()).find(|&i| d.inst_name(i) == n).unwrap();
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                panic!("not a library cell");
            };
            (n, b.libs.master(c).name.clone())
        })
        .collect()
}

#[test]
fn one_two_output_cell_serves_both_values() {
    let mut b = built(vec![tie("conb", 2.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    b.load(top, "l2", true);
    let out = b.run().unwrap();
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["ties_high"], 1);
    assert_eq!(out["ties_both"], 1);
    assert_eq!(out["loads"], 3);
    assert_eq!(out["cell_low"], "conb");
    assert_eq!(out["cell_high"], "conb");
    assert_eq!(
        tie_cells(&b, top),
        [("tie_both_0".to_owned(), "conb".to_owned())]
    );
    assert_eq!(b.net_of("l0"), b.net_of("l2"));
    assert_ne!(b.net_of("l0"), b.net_of("l1"));
    // The outputs `Z1` and `Z0` of the one instance drive the two nets.
    let snap = b.ctx.db.snapshot();
    let d = &snap.design;
    let pins = d.net_pins();
    let drivers = |net: NetId| -> Vec<String> {
        pins.row(net.raw() as usize)
            .iter()
            .filter(|p| d.inst_name(d.pins.inst.get(p.raw()).raw()) == "tie_both_0")
            .map(|p| b.ctx.db.name(*d.pins.port.get(p.raw())).to_owned())
            .collect()
    };
    assert_eq!(drivers(b.net_of("l0")), ["Z1"]);
    assert_eq!(drivers(b.net_of("l1")), ["Z0"]);
    assert_eq!(d.net_name(b.net_of("l0").raw()), "tie_both_0_hi_net");
    assert_eq!(d.net_name(b.net_of("l1").raw()), "tie_both_0_lo_net");
}

/// A tie cell with the limit 3.0 fF on both outputs, and loads of 2.0 fF.
fn limited_masters() -> Vec<Master> {
    let mut limited = tie("conb", 2.0);
    for p in &mut limited.pins {
        p.max_cap_ff = Some(3.0);
    }
    vec![
        limited,
        master("big", 1.0, vec![pin("A", PinDirection::Input, None, 2.0)]),
        load_cell("load"),
    ]
}

#[test]
fn a_value_over_the_limit_splits_and_the_rest_shares() {
    let mut b = built(limited_masters());
    let top = b.top;
    // Two 2 fF loads of constant 1 do not fit one output; one load of constant 0 does.
    b.load_of("big", top, "h0", true);
    b.load_of("big", top, "h1", true);
    b.load_of("big", top, "z0", false);
    let out = b.run().unwrap();
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["ties_high"], 2);
    assert_eq!(out["ties_both"], 1);
    assert_eq!(out["loads"], 3);
    assert_eq!(
        tie_cells(&b, top),
        [
            ("tie_both_0".to_owned(), "conb".to_owned()),
            ("tie_hi_0".to_owned(), "conb".to_owned()),
        ]
    );
    assert_ne!(b.net_of("h0"), b.net_of("h1"));
    assert_ne!(b.net_of("h0"), b.net_of("z0"));
    assert_ne!(b.net_of("h1"), b.net_of("z0"));
}

#[test]
fn both_values_over_the_limit_make_two_shared_cells() {
    let mut b = built(limited_masters());
    let top = b.top;
    for (n, v) in [("h0", true), ("h1", true), ("z0", false), ("z1", false)] {
        b.load_of("big", top, n, v);
    }
    let out = b.run().unwrap();
    assert_eq!(out["ties_both"], 2);
    assert_eq!(out["ties_low"], 2);
    assert_eq!(out["ties_high"], 2);
    let names: Vec<String> = tie_cells(&b, top).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["tie_both_0", "tie_both_1"]);
}

#[test]
fn two_single_output_cells_chosen_by_tie_cell_do_not_merge() {
    let mut zero_only = tie("zero_only", 1.0);
    zero_only.pins.retain(|p| p.name == "Z0");
    let mut one_only = tie("one_only", 1.0);
    one_only.pins.retain(|p| p.name == "Z1");
    let mut b = built(vec![
        tie("conb", 5.0),
        zero_only,
        one_only,
        load_cell("load"),
    ]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    // By function the two small cells win, and they are two cells.
    let out = b.run().unwrap();
    assert_eq!(out["ties_both"], 0);
    assert_eq!(
        tie_cells(&b, top),
        [
            ("tie_lo_0".to_owned(), "zero_only".to_owned()),
            ("tie_hi_0".to_owned(), "one_only".to_owned()),
        ]
    );
    // Named by `tie.cell`, they stay two cells.
    let mut b = built(vec![
        tie("conb", 5.0),
        {
            let mut m = tie("zero_only", 9.0);
            m.pins.retain(|p| p.name == "Z0");
            m
        },
        {
            let mut m = tie("one_only", 9.0);
            m.pins.retain(|p| p.name == "Z1");
            m
        },
        load_cell("load"),
    ]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    set_cells(&mut b, &[("zero_only", "low"), ("one_only", "high")]);
    let out = b.run().unwrap();
    assert_eq!(out["ties_both"], 0);
    assert_eq!(out["ties_low"], 1);
    assert_eq!(out["ties_high"], 1);
    assert_eq!(
        tie_cells(&b, top),
        [
            ("tie_lo_0".to_owned(), "zero_only".to_owned()),
            ("tie_hi_0".to_owned(), "one_only".to_owned()),
        ]
    );
}

#[test]
fn tie_cell_both_merges_even_where_two_small_cells_exist() {
    let single = |name: &str, keep: &str| {
        let mut m = tie(name, 1.0);
        m.pins.retain(|p| p.name == keep);
        m
    };
    let mut b = built(vec![
        tie("conb", 5.0),
        single("zero_only", "Z0"),
        single("one_only", "Z1"),
        load_cell("load"),
    ]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    set_cells(&mut b, &[("conb", "both")]);
    let out = b.run().unwrap();
    assert_eq!(out["ties_both"], 1);
    assert_eq!(
        tie_cells(&b, top),
        [("tie_both_0".to_owned(), "conb".to_owned())]
    );
}

#[test]
fn shared_cells_are_deterministic_and_idempotent() {
    let make = || {
        let mut b = built(limited_masters());
        let (top, sub) = (b.top, b.sub);
        for (n, v) in [("h0", true), ("h1", true), ("z0", false)] {
            b.load_of("big", top, n, v);
        }
        b.load_of("big", sub, "m0", false);
        b.load_of("big", sub, "m1", true);
        b
    };
    let (mut a, mut c) = (make(), make());
    let first = a.run().unwrap();
    assert_eq!(first, c.run().unwrap());
    assert!(
        a.ctx
            .db
            .snapshot()
            .design
            .content_eq(&c.ctx.db.snapshot().design)
    );
    assert_eq!(a.ties(a.top), c.ties(c.top));
    assert_eq!(first["ties_both"], 2);
    // A second run does nothing and does not commit.
    let before = a.ctx.db.snapshot();
    let again = a.run().unwrap();
    assert_eq!(again["ties_low"], 0);
    assert_eq!(again["ties_high"], 0);
    assert_eq!(again["ties_both"], 0);
    assert_eq!(again["loads"], 0);
    let after = a.ctx.db.snapshot();
    assert_eq!(before.epoch, after.epoch);
    assert!(before.design.content_eq(&after.design));
}

#[test]
fn every_load_net_is_driven_by_the_pin_of_its_value() {
    // (high loads, low loads); each 2 fF load fills the 3 fF limit alone, so every load gets
    // its own group and the counts of the groups are the counts of the loads.
    for (hi, lo) in [(1, 3), (3, 1), (2, 2), (4, 1), (1, 4), (0, 3), (3, 0)] {
        let mut b = built(limited_masters());
        let top = b.top;
        let mut loads = Vec::new();
        for i in 0..hi {
            loads.push((format!("h{i}"), true));
        }
        for i in 0..lo {
            loads.push((format!("z{i}"), false));
        }
        for (n, v) in &loads {
            b.load_of("big", top, n, *v);
        }
        let out = b.run().unwrap();
        let case = format!("({hi}, {lo})");
        assert_eq!(out["ties_high"], hi, "{case}");
        assert_eq!(out["ties_low"], lo, "{case}");
        assert_eq!(out["ties_both"], hi.min(lo), "{case}");
        assert_eq!(out["loads"], hi + lo, "{case}");
        let snap = b.ctx.db.snapshot();
        let d = &snap.design;
        let pins = d.net_pins();
        let mut seen = std::collections::BTreeSet::new();
        for (n, v) in &loads {
            let net = b.net_of(n);
            assert!(seen.insert(net), "{case}: net of {n} is shared");
            let drivers: Vec<String> = pins
                .row(net.raw() as usize)
                .iter()
                .filter(|p| d.inst_name(*d.pins.inst.get(p.raw())).starts_with("tie_"))
                .map(|p| b.ctx.db.name(*d.pins.port.get(p.raw())).to_owned())
                .collect();
            assert_eq!(drivers, [if *v { "Z1" } else { "Z0" }], "{case}: {n}");
        }
    }
}

fn set_dont_use(b: &mut Built, patterns: &[&str]) {
    let list = patterns.iter().map(|p| (*p).to_owned()).collect();
    b.ctx
        .env
        .knobs
        .insert("synth.dont_use".into(), KnobValue::List(list));
}

#[test]
fn pick_from_skips_cells_the_knob_names() {
    let libs = libset(vec![tie("a_small", 1.0), tie("b_big", 2.0)]);
    let n = libs.cell_count();
    let all = || (0..n).map(|i| (LibCellId::new(i), libs.master(LibCellId::new(i))));
    let name = |d: &DontUse| pick_from(all(), true, d).map(|c| libs.master(c.cell).name.clone());
    assert_eq!(name(&DontUse::none()).as_deref(), Some("a_small"));
    let d = DontUse::new(&["a_*".to_owned()]).unwrap();
    assert_eq!(name(&d).as_deref(), Some("b_big"));
    let d = DontUse::new(&["?_*".to_owned()]).unwrap();
    assert_eq!(name(&d), None);
}

#[test]
fn tie_insert_honours_knob() {
    let mut b = built(vec![
        tie("tie_small", 1.0),
        tie("tie_big", 2.0),
        load_cell("load"),
    ]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    // Without the knob the smaller cell serves both constants.
    let out = b.run().unwrap();
    assert_eq!(out["cell_high"], "tie_small");
    assert_eq!(out["cell_low"], "tie_small");

    // With the knob the other cell does, and the design holds its instance.
    let mut b = built(vec![
        tie("tie_small", 1.0),
        tie("tie_big", 2.0),
        load_cell("load"),
    ]);
    let top = b.top;
    b.load(top, "l0", true);
    b.load(top, "l1", false);
    set_dont_use(&mut b, &["tie_s*"]);
    let out = b.run().unwrap();
    assert_eq!(out["cell_high"], "tie_big");
    assert_eq!(out["cell_low"], "tie_big");
    let snap = b.ctx.db.snapshot();
    let d = &snap.design;
    let used: Vec<String> = (0..d.insts.len())
        .filter(|&i| d.inst_name(i).starts_with("tie_"))
        .filter_map(|i| match *d.insts.master.get(i) {
            MasterRef::LibCell(c) => Some(b.libs.master(c).name.clone()),
            MasterRef::Module(_) => None,
        })
        .collect();
    assert_eq!(used, ["tie_big"]);
}

#[test]
fn knob_and_flag_together_leave_no_tie_cell() {
    let mut flagged = tie("tie_flag", 1.0);
    flagged.dont_use = true;
    let mut b = built(vec![flagged, tie("tie_knob", 2.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    // The flag alone leaves `tie_knob`.
    let out = b.run().unwrap();
    assert_eq!(out["cell_high"], "tie_knob");

    let mut flagged = tie("tie_flag", 1.0);
    flagged.dont_use = true;
    let mut b = built(vec![flagged, tie("tie_knob", 2.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    set_dont_use(&mut b, &["tie_knob"]);
    let before = b.ctx.db.snapshot().epoch;
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0901", "{e:?}");
    assert_eq!(b.ctx.db.snapshot().epoch, before);
}

#[test]
fn an_invalid_dont_use_pattern_is_syn0303_and_changes_nothing() {
    let mut b = built(vec![tie("tie1", 1.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    set_dont_use(&mut b, &["tie1", ""]);
    let before = b.ctx.db.snapshot().epoch;
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0303", "{e:?}");
    assert!(e.message.contains("entry 1"), "{}", e.message);
    assert_eq!(b.ctx.db.snapshot().epoch, before);
}

#[test]
fn a_named_tie_cell_wins_over_the_liberty_flag_but_not_over_the_knob() {
    // Excluded by a pattern of the knob and named: contradictory knobs.
    let mut b = built(vec![tie("tie1", 2.0), tie("tie2", 3.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    set_cells(&mut b, &[("tie2", "both")]);
    set_dont_use(&mut b, &["tie2"]);
    let before = b.ctx.db.snapshot().epoch;
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0906", "{e:?}");
    assert!(
        e.message.contains("tie2") && e.message.contains("synth.dont_use"),
        "{}",
        e.message
    );
    assert_eq!(b.ctx.db.snapshot().epoch, before);

    // Flagged in Liberty and named: used, with a note. The flag still keeps the cell out of
    // the choice by function.
    let mut flagged = tie("tie2", 3.0);
    flagged.dont_use = true;
    let mut b = built(vec![tie("tie1", 2.0), flagged, load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    let out = b.run().unwrap();
    assert_eq!(out["cell_high"], "tie1");
    assert_eq!(b.ctx.env.events.take_sorted().0.len(), 0);

    let mut flagged = tie("tie2", 3.0);
    flagged.dont_use = true;
    let mut b = built(vec![tie("tie1", 2.0), flagged, load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    set_cells(&mut b, &[("tie2", "both")]);
    let out = b.run().unwrap();
    assert_eq!(out["cell_high"], "tie2");
    let (events, _) = b.ctx.env.events.take_sorted();
    let notes: Vec<_> = events.into_iter().map(|(_, _, d)| d).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "APP0905");
    assert_eq!(notes[0].severity(), craft_api::diag::Severity::Note);
    assert!(
        notes[0].message.contains("tie2") && notes[0].message.contains("Liberty"),
        "{}",
        notes[0].message
    );

    // A usable named cell is taken even when a smaller one exists, with no note.
    let mut b = built(vec![tie("tie1", 2.0), tie("tie2", 3.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    set_cells(&mut b, &[("tie2", "both")]);
    assert_eq!(b.run().unwrap()["cell_high"], "tie2");
    assert_eq!(b.ctx.env.events.take_sorted().0.len(), 0);
}

// ---- the map knob `tie.cell` on the trimmed sky130 library of the IR-text cases ---------------

/// Runs the pass on a netlist text of the library `lib` (a file under `tests/libs`) with the
/// knobs `tie.cell` and `synth.dont_use`. The result and the codes of the events.
fn run_text(
    lib: &str,
    cells: &[(&str, &str)],
    dont_use: &[&str],
) -> (
    Result<serde_json::Value, craft_api::diag::Diagnostic>,
    Vec<String>,
) {
    let text = format!(
        "sc.netlist 1\nliberty libs/{lib}.lib\ntech_lef libs/ties.tlef\ncell_lef libs/buf_1.lef\n\
         cell_lef libs/conb_1.lef\ncell_lef libs/inv_1.lef\nmodule top (y);\n  output y;\n  \
         sky130_fd_sc_hd__buf_1 g0 (.A(1'b1), .X(y));\nendmodule\n"
    );
    let base = std::path::Path::new(crate::manifest_dir()).join("tests");
    let mut b = built(vec![load_cell("load")]);
    b.ctx.db = sc_libbuild::netlist_text::NetlistText::read(&text, "t", &base)
        .unwrap()
        .into_db();
    let map: BTreeMap<String, String> = cells
        .iter()
        .map(|(n, w)| ((*n).to_owned(), (*w).to_owned()))
        .collect();
    b.ctx
        .env
        .knobs
        .insert("tie.cell".into(), KnobValue::Map(map));
    b.ctx.env.knobs.insert(
        "synth.dont_use".into(),
        KnobValue::List(dont_use.iter().map(|d| (*d).to_owned()).collect()),
    );
    let out = b.run();
    let codes = b
        .ctx
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect();
    (out, codes)
}

#[test]
fn a_named_cell_that_is_no_tie_cell_is_app0902() {
    let (out, _) = run_text("ties", &[("sky130_fd_sc_hd__buf_1", "low")], &[]);
    assert_eq!(out.unwrap_err().code().as_str(), "APP0902");
}

#[test]
fn a_named_cell_wins_over_the_liberty_flag_of_the_text_library_with_the_note_app0905() {
    let (out, codes) = run_text("ties_flagged", &[("sky130_fd_sc_hd__conb_1", "both")], &[]);
    let out = out.unwrap();
    assert_eq!(out["cell_high"], "sky130_fd_sc_hd__conb_1");
    assert!(codes.contains(&"APP0905".to_owned()), "{codes:?}");
}

#[test]
fn a_named_cell_that_a_dont_use_pattern_excludes_is_app0906_on_the_text_library() {
    let (out, _) = run_text(
        "ties_flagged",
        &[("sky130_fd_sc_hd__conb_1", "both")],
        &["*conb*"],
    );
    assert_eq!(out.unwrap_err().code().as_str(), "APP0906");
}

/// Adds the scopes `paths` (parents first) to the top module, and a hierarchy record about them.
fn record_scopes(b: &mut Built, paths: &[&str]) {
    let mut t = b.ctx.db.begin();
    let mut ids: std::collections::HashMap<&str, craft_core::id::ScopeId> =
        std::collections::HashMap::new();
    for path in paths {
        let (up, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = ids
            .get(up)
            .copied()
            .unwrap_or(craft_core::id::ScopeId::ROOT);
        let id = t
            .add_scope(parent, b.top, name, &craft_db::ScopeInfo::default())
            .unwrap();
        ids.insert(path, id);
    }
    t.set_extension(Arc::new(craft_db::HierRecord::default().with_rooted(true)))
        .unwrap();
    let _ = t.commit("record");
}

/// The sorted names of the instances of `module` that have `tie_` in their local name.
fn tie_names(b: &Built, module: ModuleId) -> Vec<String> {
    let snap = b.ctx.db.snapshot();
    let d = &snap.design;
    let mut v: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == module)
        .map(|i| d.inst_name(i).into_owned())
        .filter(|n| n.rsplit('/').next().unwrap().starts_with("tie_"))
        .collect();
    v.sort();
    v
}

/// In a flat design with a record a tie cell is named in the common parent scope of its loads;
/// loads in two sibling scopes leave it at the top.
#[test]
fn a_tie_cell_is_named_in_the_common_scope_of_its_loads() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    record_scopes(&mut b, &["u_a", "u_a/x", "u_a/y", "u_b"]);
    b.load(top, "u_a/x/l0", true);
    b.load(top, "u_a/y/l1", true);
    b.run().unwrap();
    assert_eq!(tie_names(&b, top), ["u_a/tie_hi_0"]);
    // Loads in two sibling scopes of the top: the tie cell stays at the top.
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    record_scopes(&mut b, &["u_a", "u_a/x", "u_b"]);
    b.load(top, "u_a/x/l0", true);
    b.load(top, "u_b/l1", true);
    b.run().unwrap();
    assert_eq!(tie_names(&b, top), ["tie_hi_0"]);
}

/// An escaped scope name is one segment in a tie name.
#[test]
fn a_tie_cell_below_an_escaped_scope_keeps_it() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    record_scopes(&mut b, &[r"gen_sram\[0\]"]);
    b.load(top, r"gen_sram\[0\]/l0", true);
    b.run().unwrap();
    assert_eq!(tie_names(&b, top), [r"gen_sram\[0\]/tie_hi_0"]);
}

/// Block `inner` is used twice inside block `mid`, which is used twice in `top`: `inner` is four
/// occurrences, `mid` two. `inner` is tied first on a copy of its own (in the copy of `mid` it
/// has two occurrences, which the guard leaves no edit in, `DB0021`), each module gets its tie
/// once, and the cells in the design are weighted by occurrences: 4 + 2 + 1.
#[test]
fn nested_blocks_are_one_copy_and_the_cells_are_counted_by_occurrence() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    // The loads come first: a module that a block with several occurrences reaches takes no edit.
    let (mid, inner) = {
        let mut t = b.ctx.db.begin();
        let mid = t.add_module("mid");
        let inner = t.add_module("inner");
        let _ = t.commit("modules");
        (mid, inner)
    };
    for (m, n) in [(top, "t0"), (mid, "m0"), (inner, "i0")] {
        b.load(m, n, true);
    }
    {
        let mut t = b.ctx.db.begin();
        for k in 0..2 {
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u_mid{k}"),
                top,
                MasterRef::Module(mid),
            )
            .unwrap();
            t.add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u_in{k}"),
                mid,
                MasterRef::Module(inner),
            )
            .unwrap();
        }
        t.set_top(Some(top)).unwrap();
        craft_db::set_block(&mut t, "mid").unwrap();
        craft_db::set_block(&mut t, "inner").unwrap();
        let _ = t.commit("nest");
    }
    let out = b.run().unwrap();
    assert_eq!(out["ties_high"], 3, "{out}");
    assert_eq!(out["ties_in_design"], 7, "{out}");
    for m in [top, mid, inner] {
        assert_eq!(b.ties(m).len(), 1, "{:?}", b.ties(m));
    }
}

/// An instance of `cell` with its pin `pin` on the constant net of `module` (#2007).
fn on_constant_net(b: &mut Built, cell: &str, name: &str, pin: &str) {
    let cell = b.libs.cell(cell).unwrap();
    let top = b.top;
    let mut t = b.ctx.db.begin();
    let net = t.add_const_net(top, true).unwrap();
    let inst = t
        .add_inst(
            craft_core::id::ScopeId::ROOT,
            name,
            top,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    let p = t.add_pin(inst, pin).unwrap();
    t.connect(p, Some(net)).unwrap();
    let _ = t.commit("pin");
}

/// The constant is the driver of its net, so a bidirectional terminal alone on it is a load
/// that gets a tie, as before the shared pin role.
#[test]
fn a_bidirectional_pin_alone_on_a_constant_net_gets_a_tie() {
    let pad = master("pad", 1.0, vec![pin("IO", PinDirection::Inout, None, 1.0)]);
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load"), pad]);
    let top = b.top;
    b.load(top, "l0", true);
    on_constant_net(&mut b, "pad", "pad0", "IO");
    let out = b.run().unwrap();
    assert_eq!(out["loads"], 2, "{out}");
    assert_eq!(b.ties(top).len(), 1, "{:?}", b.ties(top));
}

#[test]
fn a_bidirectional_port_alone_on_a_constant_net_gets_a_tie() {
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load")]);
    let top = b.top;
    b.load(top, "l0", true);
    let mut t = b.ctx.db.begin();
    let net = t.add_const_net(top, true).unwrap();
    let port = t.add_port(top, "io", None, PortDir::Inout).unwrap();
    t.connect_port(port, Some(net)).unwrap();
    let _ = t.commit("port");
    let out = b.run().unwrap();
    assert_eq!(out["loads"], 2, "{out}");
    assert_eq!(b.ties(top).len(), 1, "{:?}", b.ties(top));
}

#[test]
fn a_bidirectional_pin_next_to_an_output_does_not_drive_the_constant_net() {
    let pad = master("pad", 1.0, vec![pin("IO", PinDirection::Inout, None, 1.0)]);
    let drv = master("drv", 1.0, vec![pin("Y", PinDirection::Output, None, 0.0)]);
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load"), pad, drv]);
    on_constant_net(&mut b, "pad", "pad0", "IO");
    on_constant_net(&mut b, "drv", "drv0", "Y");
    let e = b.run().unwrap_err();
    assert_eq!(e.code().as_str(), "APP0903", "{e:?}");
    assert!(
        e.message.contains("pin `Y` of instance `drv0` drives it"),
        "{}",
        e.message
    );
    assert!(!e.message.contains("pad0"), "{}", e.message);
}

/// The refinement compares the tie of a bidirectional pin alone on a constant net: the
/// constant is the driver there, so the pin is a reader (#2007). A wrong tie value is caught.
#[test]
fn a_wrong_tie_on_a_bidirectional_pin_alone_on_a_constant_net_is_caught() {
    let pad = master("pad", 1.0, vec![pin("IO", PinDirection::Inout, None, 1.0)]);
    let mut b = built(vec![tie("tie1", 2.0), load_cell("load"), pad]);
    let sub = b.sub;
    // A load on constant 0 (in another module, so the two tie cells are no pair of drivers of
    // one name) gives the pass a tie output for 0, which the fault takes for the 1 of the pad.
    b.load(sub, "l0", false);
    on_constant_net(&mut b, "pad", "pad0", "IO");
    let e = b
        .run_with(Some(sc_synth::TieFault::WrongValue))
        .unwrap_err();
    assert!(e.message.contains("pad0"), "{}", e.message);
}
