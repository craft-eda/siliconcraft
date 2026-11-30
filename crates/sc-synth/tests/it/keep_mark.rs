//! The keep mark: `(* keep *)` on a register keeps it and its cone through the removal of unread
//! state of the Bit IR, the map and `netlist_dce`; an unread register that is not kept goes; the
//! don't-touch mark of the constraints keeps an instance in `netlist_dce` too. Why Rust: the
//! netlists are built by hand on a small library, and the map runs on a library set.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; a, y and t are the net, the port and the transaction"
)]

use std::sync::Arc;

use sc_api::knob::KnobValue;
use sc_core::geom::Point;
use sc_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId};
use sc_db::dont_touch::DontTouch;
use sc_db::library::{
    DelayKind, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection, PinUse,
    Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_kernel::Ctx;
use sc_pass::run_pass;
use sc_synth::host::{BitText, run_techmap};
use sc_synth::{NetlistDce, NetlistDceFault, NetlistDceRefinement, with_subject};

// ---- the map -------------------------------------------------------------------------------

const BIT: &str = "sc.bit 1\nmodule \"top\" {\n  %1 = input \"a\" 0\n  %2 = input \"b\" 0\n  \
    %3 = input \"clk\" 0\n  %4 = and %1, %2\n  %5 = dff \"kept\" clk %3 d %4 keep\n  \
    %6 = dff \"dead\" clk %3 d %4\n  %7 = dff \"live\" clk %3 d %1\n  output \"y\" 0 %7\n}\n";

/// The marks that the command gives the pass when the constraints hold no `set_dont_touch`: the
/// instances with the keep flag (`sc_timing::ctx::dont_touch_marks`, which sc-synth cannot call).
fn keep_marks(db: &Db) -> DontTouch {
    let snap = db.snapshot();
    let d = &snap.design;
    let mut marks = DontTouch::none();
    for i in (0..d.insts.len()).map(InstId::new) {
        if d.insts.is_alive(i) && d.insts.keep_of(i) {
            marks.set_inst(i, true);
        }
    }
    marks
}

/// The names of the live instances of the netlist in `db`, with their keep flag.
fn instances(db: &Db) -> Vec<(String, bool)> {
    let snap = db.snapshot();
    let d = &snap.design;
    let mut v: Vec<(String, bool)> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| {
            (
                db.name(*d.insts.name.get(i)).to_owned(),
                d.insts.keep_of(InstId::new(i)),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn the_map_writes_the_keep_flag_onto_the_instance_of_a_kept_flop_only() {
    let libs = Arc::new(crate::map::libs().clone());
    let b = BitText::read(BIT, "b").unwrap();
    let made = run_techmap(&b, "bit(techmap)", &libs).unwrap();
    let got = instances(&made.db);
    let flops: Vec<&(String, bool)> = got.iter().filter(|(n, _)| n.ends_with("_reg")).collect();
    assert_eq!(
        flops,
        [
            &("dead_reg".to_owned(), false),
            &("kept_reg".to_owned(), true),
            &("live_reg".to_owned(), false)
        ],
        "{got:?}"
    );
}

/// The map, then `netlist_dce`: the flop that nothing reads goes, the kept flop stays with the
/// gate it reads, and the flop behind the output stays.
#[test]
fn a_kept_flop_and_its_cone_stay_through_the_map_and_the_netlist_pass() {
    let libs = Arc::new(crate::map::libs().clone());
    let b = BitText::read(BIT, "b").unwrap();
    let mut made = run_techmap(&b, "bit(techmap)", &libs).unwrap();
    let mut ctx = new_ctx();
    ctx.db = std::mem::take(&mut made.db);
    let marks = keep_marks(&ctx.db);
    let mut pass = NetlistDce::new(marks.clone());
    with_subject(&mut ctx.db, |s| {
        run_pass(
            &mut ctx.env,
            &mut pass,
            s,
            &NetlistDceRefinement::new(marks),
        )
    })
    .unwrap();
    let names: Vec<String> = instances(&ctx.db).into_iter().map(|x| x.0).collect();
    assert!(!names.contains(&"dead_reg".to_owned()), "{names:?}");
    assert!(names.contains(&"kept_reg".to_owned()), "{names:?}");
    assert!(names.contains(&"live_reg".to_owned()), "{names:?}");
    // The gate that the kept flop reads stays: it is the only instance that is not a flop, and
    // nothing but the kept flop reads it (the live flop reads the input `a`).
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let gates: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter(|&i| match *d.insts.master.get(i) {
            MasterRef::LibCell(m) => libs.master(m).seq.is_none(),
            MasterRef::Module(_) => false,
        })
        .map(|i| ctx.db.name(*d.insts.name.get(i)).to_owned())
        .collect();
    assert_eq!(gates.len(), 1, "the AND gate of the kept flop: {gates:?}");
    assert_eq!(pass.report.instances(), 1);
}

// ---- netlist_dce ---------------------------------------------------------------------------

fn pin(name: &str, dir: PinDirection) -> MasterPin {
    MasterPin {
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: if dir == PinDirection::Input { 1.0 } else { 0.0 },
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: (dir == PinDirection::Output).then(|| Function::TruthTable {
            vars: Vec::new(),
            bits: 0,
        }),
        three_state: None,
        thresholds: sc_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: sc_db::library::RelatedPins::default(),
        power_down: None,
        low_power: sc_db::library::PinLowPower::default(),
        pulse: sc_db::library::PinPulse::default(),
    }
}

fn master(name: &str, class: MasterClass) -> Master {
    Master {
        name: name.into(),
        class,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins: vec![
            pin("A", PinDirection::Input),
            pin("X", PinDirection::Output),
        ],
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
    }
}

fn libset() -> LibSet {
    let mut masters = vec![
        master("buf", MasterClass::Core),
        master("macro", MasterClass::Block),
    ];
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        route: sc_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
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

/// A module `top` with the input `a` and the output `y`, and chains of `buf` cells:
/// `live` (a to y), `dead` (two cells, nothing reads the end), `kept` (two cells, the second
/// has the keep flag), `marked` (one cell, the constraints mark it), `macro` (a block cell that
/// nothing reads).
struct Netlist {
    ctx: Ctx,
    top: ModuleId,
}

fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in sc_synth::dev_knob_defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    ctx
}

fn netlist() -> Netlist {
    let mut ctx = new_ctx();
    let mut t = ctx.db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    let libs = t.design().libs.clone().unwrap();
    let buf = MasterRef::LibCell(libs.cell("buf").unwrap());
    let block = MasterRef::LibCell(libs.cell("macro").unwrap());
    let a = t.add_net("a", top).unwrap();
    let y = t.add_net("y", top).unwrap();
    let pa = t.add_port(top, "a", None, PortDir::Input).unwrap();
    t.connect_port(pa, Some(a)).unwrap();
    let py = t.add_port(top, "y", None, PortDir::Output).unwrap();
    t.connect_port(py, Some(y)).unwrap();
    let cell = |t: &mut sc_db::Txn<'_>, m: MasterRef, name: &str, i: NetId, o: NetId| {
        let inst = t.add_inst(name, top, m).unwrap();
        let p = t.add_pin(inst, "A").unwrap();
        t.connect(p, Some(i)).unwrap();
        let q = t.add_pin(inst, "X").unwrap();
        t.connect(q, Some(o)).unwrap();
        inst
    };
    cell(&mut t, buf, "live", a, y);
    for (chain, keep_last) in [("dead", false), ("kept", true)] {
        let n1 = t.add_net(&format!("{chain}_n1"), top).unwrap();
        let n2 = t.add_net(&format!("{chain}_n2"), top).unwrap();
        cell(&mut t, buf, &format!("{chain}_1"), a, n1);
        let last = cell(&mut t, buf, &format!("{chain}_2"), n1, n2);
        if keep_last {
            t.set_inst_keep(last, true).unwrap();
        }
    }
    let m1 = t.add_net("marked_n1", top).unwrap();
    cell(&mut t, buf, "marked", a, m1);
    let b1 = t.add_net("block_n1", top).unwrap();
    cell(&mut t, block, "block", a, b1);
    let _ = t.commit("built");
    Netlist { ctx, top }
}

impl Netlist {
    fn inst(&self, name: &str) -> InstId {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        InstId::new(
            (0..d.insts.len())
                .find(|&i| *d.insts.alive.get(i) && self.ctx.db.name(*d.insts.name.get(i)) == name)
                .unwrap(),
        )
    }

    fn names(&self) -> Vec<String> {
        instances(&self.ctx.db).into_iter().map(|x| x.0).collect()
    }

    fn nets(&self) -> usize {
        let snap = self.ctx.db.snapshot();
        let d = &snap.design;
        (0..d.nets.len())
            .filter(|&i| *d.nets.alive.get(i) && *d.nets.parent.get(i) == self.top)
            .count()
    }

    /// The marks of the keep flags, as the command gives them without `set_dont_touch`.
    fn marks(&self) -> DontTouch {
        keep_marks(&self.ctx.db)
    }

    fn run(
        &mut self,
        marks: DontTouch,
        fault: Option<NetlistDceFault>,
    ) -> Result<NetlistDce, sc_api::diag::Diagnostic> {
        let mut pass = NetlistDce::new(marks.clone());
        pass.fault = fault;
        let check = NetlistDceRefinement::new(marks);
        let ctx = &mut self.ctx;
        with_subject(&mut ctx.db, |s| {
            run_pass(&mut ctx.env, &mut pass, s, &check)
        })?;
        Ok(pass)
    }
}

#[test]
fn unread_instances_go_and_the_kept_the_marked_and_the_block_stay() {
    let mut n = netlist();
    let mut marks = n.marks();
    marks.set_inst(n.inst("marked"), true);
    let pass = n.run(marks, None).unwrap();
    assert_eq!(
        n.names(),
        ["block", "kept_1", "kept_2", "live", "marked"],
        "{:?}",
        pass.report
    );
    assert_eq!(pass.report.instances(), 2);
    assert_eq!(pass.report.nets, 2);
    let notes = pass.report.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "SYN1608");
    assert!(notes[0].message.contains("dead_1"), "{}", notes[0].message);
    // a, y, kept_n1, kept_n2, marked_n1, block_n1.
    assert_eq!(n.nets(), 6);
}

#[test]
fn a_constraints_dont_touch_instance_that_nothing_reads_is_kept_and_unmarked_it_goes() {
    let mut n = netlist();
    let mut marks = n.marks();
    marks.set_inst(n.inst("marked"), true);
    n.run(marks, None).unwrap();
    assert!(n.names().contains(&"marked".to_owned()));
    let mut n = netlist();
    n.run(n.marks(), None).unwrap();
    assert!(!n.names().contains(&"marked".to_owned()));
}

#[test]
fn a_second_run_removes_nothing() {
    let mut n = netlist();
    n.run(n.marks(), None).unwrap();
    let before = n.names();
    let pass = n.run(n.marks(), None).unwrap();
    assert_eq!(pass.report.instances(), 0);
    assert_eq!(n.names(), before);
}

#[test]
fn a_pass_that_ignores_the_marks_is_found_by_its_check() {
    let mut n = netlist();
    let e = n
        .run(n.marks(), Some(NetlistDceFault::IgnoreMarks))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "SYN1603", "{e:?}");
    assert!(e.message.contains("kept_2"), "{}", e.message);
}

#[test]
fn a_pass_that_removes_what_is_read_is_found_by_its_check() {
    let mut n = netlist();
    let e = n
        .run(n.marks(), Some(NetlistDceFault::RemoveRead))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "SYN1603", "{e:?}");
}

/// The marks are one set: a kept instance that a later `set_dont_touch ... false` unmarks (the
/// resolution of `sc_timing::ctx::dont_touch_marks`) is removed, with the cone that only it read.
#[test]
fn a_later_unmark_of_a_kept_instance_lets_it_go() {
    let mut n = netlist();
    let mut marks = n.marks();
    assert!(marks.inst(n.inst("kept_2")));
    marks.set_inst(n.inst("kept_2"), false);
    let pass = n.run(marks, None).unwrap();
    assert!(
        !n.names().iter().any(|x| x.starts_with("kept")),
        "{:?}",
        n.names()
    );
    assert_eq!(pass.report.instances(), 5);
}

/// A fixed instance is a root: it stays, and so does what it reads.
#[test]
fn a_fixed_instance_that_nothing_reads_stays() {
    let mut n = netlist();
    let fixed = n.inst("dead_2");
    let mut t = n.ctx.db.begin();
    t.place(
        fixed,
        Point { x: 0, y: 0 },
        sc_core::geom::Orient::N,
        PlaceStatus::Fixed,
    )
    .unwrap();
    let _ = t.commit("fix");
    let pass = n.run(n.marks(), None).unwrap();
    let names = n.names();
    assert!(names.contains(&"dead_2".to_owned()), "{names:?}");
    assert!(
        names.contains(&"dead_1".to_owned()),
        "dead_2 reads it: {names:?}"
    );
    assert_eq!(pass.report.instances(), 1, "{:?}", pass.report);
}

/// The boundary net of an arithmetic region is read whatever reads it: its driver stays with
/// what it reads, the net stays and the region is not dissolved (the arithmetic mark is never
/// destroyed silently).
#[test]
fn the_boundary_net_of_a_live_region_keeps_its_driver_and_the_region() {
    let mut n = netlist();
    let net = {
        let snap = n.ctx.db.snapshot();
        let d = &snap.design;
        NetId::new(
            (0..d.nets.len())
                .find(|&i| *d.nets.alive.get(i) && n.ctx.db.name(*d.nets.name.get(i)) == "dead_n2")
                .unwrap(),
        )
    };
    let mut t = n.ctx.db.begin();
    let region = t.add_dp_region_with(
        "add",
        sc_db::ArithRecord {
            kind: sc_db::ArithKind::Add,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    t.set_dp_ports(region, vec![(sc_db::Role::Sum(0), Some(net), false)])
        .unwrap();
    let _ = t.commit("mark");
    let pass = n.run(n.marks(), None).unwrap();
    let names = n.names();
    assert!(
        names.contains(&"dead_2".to_owned()) && names.contains(&"dead_1".to_owned()),
        "{names:?}"
    );
    assert!(n.ctx.db.snapshot().design.dp_regions.is_alive(region));
    // Only `marked` (unmarked here) goes.
    assert_eq!(pass.report.instances(), 1, "{:?}", pass.report);
    let notes = n.ctx.env.events.take_sorted().0;
    assert!(
        notes.iter().all(|(_, _, d)| d.code().as_str() != "DB0016"),
        "no region dissolved"
    );
}
