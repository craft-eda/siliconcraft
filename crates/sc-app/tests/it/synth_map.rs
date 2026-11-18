//! `synth.map`: the contract, the knobs, what the command commits and how it fails (needs
//! `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use sc_api::command::CommandKind;
use sc_api::diag::Diagnostic;
use sc_api::fact::{Fact, SYNTH_CONTRACTS};
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{BuildId, Registry};
use sc_bit::{BIT, BitIr, DffSpec};
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::Ctx;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_io::testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// `q <= (a & b)` on `clk`, and `o = a ^ b`.
fn design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let and = ir.and(m, a, b, None).unwrap();
    let xor = ir.xor(m, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: and,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir.add_output(m, "o", 0, xor).unwrap();
    ir
}

/// [`design`] with an enable on the register: the check folds the enable into the data pin on
/// both sides, and those multiplexers are not cells of the mapping, so no hint of the cover
/// decides them.
fn design_with_enable() -> BitIr {
    enable_and_chain(false)
}

fn enable_and_chain(chain: bool) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let deep = chain.then(|| {
        let mut top = ir.and(m, a, b, None).unwrap();
        for _ in 0..300 {
            top = ir.and(m, top, b, None).unwrap();
        }
        top
    });
    let and = ir.and(m, a, b, None).unwrap();
    let xor = ir.xor(m, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: and,
        en: Some(en),
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir.add_output(m, "o", 0, xor).unwrap();
    if let Some(top) = deep {
        ir.add_output(m, "y", 0, top).unwrap();
    }
    ir
}

/// [`design_with_enable`] with one more output `y`, `a & b` as a chain of 300 ANDs that each
/// read `b` again: the cover maps it to one AND cell over `a` and `b`, but the cone of its
/// literal is too deep for the truth table of a hint, and structural hashing matches the cell
/// only to the first AND of the chain, so the output needs the solver.
fn design_with_chain() -> BitIr {
    enable_and_chain(true)
}

fn ctx(reg: &Registry, libs: bool, bit: Option<BitIr>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    if libs {
        t.set_libs(sky130().clone()).unwrap();
    }
    if let Some(b) = bit {
        t.set_extension(Arc::new(b)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

fn call(reg: &Registry, ctx: &mut Ctx) -> Result<Value, Diagnostic> {
    reg.command("synth.map").unwrap().run_json(ctx, json!({}))
}

fn live_modules(ctx: &Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let m = &snap.design.modules;
    (0..m.len()).filter(|&i| *m.alive.get(i)).count()
}

#[test]
fn contract_and_knobs() {
    let reg = registry();
    let m = reg.command("synth.map").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "synth.map")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.requires, [Fact::Bit, Fact::Library, Fact::Constraints]);
    assert_eq!(m.provides, [Fact::Netlist]);
    assert_eq!(
        m.knobs,
        [
            "map",
            "synth",
            "hier",
            "check",
            "sat",
            "opt",
            "timing",
            "wire",
            "place.global",
            "place.mlg",
            "kernel.backend.place"
        ]
    );
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert!(m.cancellable);
    let knob = |n: &str| reg.knob(n).unwrap().default.clone();
    assert_eq!(knob("hier.mode"), KnobValue::Str("flat".into()));
    assert_eq!(knob("map.cut_size"), KnobValue::Int(6));
    assert_eq!(knob("map.priority_cuts"), KnobValue::Int(8));
}

#[test]
fn the_default_maps_an_xor_beside_an_and_to_one_half_adder() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["gates"], 1, "{out}");
    assert_eq!(out["by_cell"]["sky130_fd_sc_hd__ha_1"], 1, "{out}");
    assert_eq!(out["multi"]["chosen2"], 1, "{out}");
    assert_eq!(out["multi"]["cells_pairs"], 1, "{out}");
    let mut c = ctx(&reg, true, Some(design()));
    knob(&mut c, "map.multi_output", KnobValue::Str("off".into()));
    let off = call(&reg, &mut c).unwrap();
    assert_eq!(off["gates"], 2, "{off}");
    assert!(off.get("multi").is_none(), "{off}");
}

#[test]
fn maps_commits_and_undoes() {
    let reg = registry();
    let ir = design();
    let mut c = ctx(&reg, true, Some(ir.clone()));
    // The design is an XOR beside an AND: with the groups on it is one half adder.
    knob(&mut c, "map.multi_output", KnobValue::Str("off".into()));
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["flops"], 1);
    assert_eq!(out["gates"], 2, "{out}");
    assert_eq!(out["cells"], 3);
    assert_eq!(out["by_cell"]["sky130_fd_sc_hd__dfxtp_1"], 1);
    // The XOR is three ANDs, two levels, and the AND beside it one.
    assert_eq!(out["aig_levels"], 2);
    assert!(out["seq_area_um2"].as_f64().unwrap() > 0.0);
    assert!(out["area_um2"].as_f64().unwrap() > out["seq_area_um2"].as_f64().unwrap());
    assert_eq!(live_modules(&c), 1);
    assert_ne!(c.db.snapshot().epoch, before);
    // The Bit IR is as it was.
    let bit = c.db.snapshot().design.ext::<BitIr>(&BIT).cloned().unwrap();
    assert!(bit.content_eq(&ir));
    // The literal table of the mapping is stored: one module, a net for each port bit and
    // gate root.
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .expect("the literal table is stored")
        .lit_nets();
    assert_eq!(table.modules.len(), 1);
    assert_eq!(table.modules[0].gates.len(), 2);
    assert!(table.modules[0].nets.len() >= 5, "{table:?}");
    c.db.undo().unwrap();
    assert_eq!(live_modules(&c), 0);
    assert!(
        c.db.snapshot()
            .design
            .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
            .is_none()
    );
}

#[test]
fn the_escalation_decides_what_the_first_budget_leaves_open() {
    // A budget of 0 leaves the AND chain open in the read-back check (local matching off;
    // hashing and the hints of the cover decide the rest); without
    // escalation the outputs stay open (a warning and a count, the netlist is committed), with
    // it the rounds decide every output.
    let reg = registry();
    let budget = |c: &mut Ctx| {
        c.env
            .knobs
            .insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
        c.env
            .knobs
            .insert("check.local_match".into(), KnobValue::Bool(false));
    };
    let mut c = ctx(&reg, true, Some(design_with_chain()));
    budget(&mut c);
    c.env
        .knobs
        .insert("check.escalation_conflicts".into(), KnobValue::Int(0));
    let open = call(&reg, &mut c).unwrap();
    assert_eq!(live_modules(&c), 1);
    let unproved = open["outputs_unproved"].as_u64().unwrap();
    assert!(unproved > 0, "{open}");
    assert_eq!(open["outputs_different"], 0);
    let sc_api_diags = c.env.events.take_sorted().0;
    let codes: Vec<&str> = sc_api_diags
        .iter()
        .map(|(_, _, d)| d.code().as_str())
        .collect();
    assert_eq!(
        codes.iter().filter(|c| **c == "CHK0002").count() as u64,
        unproved,
        "{codes:?}"
    );
    assert!(codes.contains(&"SYN0542"), "{codes:?}");
    let mut c = ctx(&reg, true, Some(design_with_chain()));
    budget(&mut c);
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["outputs_unproved"], 0, "{out}");
    assert!(out["outputs_proved"].as_u64().unwrap() > 0, "{out}");
    assert_eq!(live_modules(&c), 1);
    // Without escalation, local matching (on by default) decides every output alone.
    let mut c = ctx(&reg, true, Some(design_with_enable()));
    c.env
        .knobs
        .insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
    c.env
        .knobs
        .insert("check.escalation_conflicts".into(), KnobValue::Int(0));
    call(&reg, &mut c).unwrap();
    assert_eq!(live_modules(&c), 1);
}

#[test]
fn dont_use_keeps_a_cell_out() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    c.env.knobs.insert(
        "synth.dont_use".to_owned(),
        KnobValue::List(vec!["*dfxtp_1".to_owned()]),
    );
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["flops"], 1);
    assert!(
        out["by_cell"].get("sky130_fd_sc_hd__dfxtp_1").is_none(),
        "{out}"
    );
}

#[test]
fn no_bit_ir_is_syn0506_and_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0506");
    assert!(err.message.contains("synth.lower"), "{}", err.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn no_library_is_syn0507_and_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, false, Some(design()));
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0507");
    assert!(err.message.contains("lib.load"), "{}", err.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn a_second_run_is_syn0505_and_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    call(&reg, &mut c).unwrap();
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0505");
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 1);
}

#[test]
fn a_missing_flop_is_syn0404_and_changes_nothing() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    c.env.knobs.insert(
        "synth.dont_use".to_owned(),
        KnobValue::List(vec![
            "*__df*".to_owned(),
            "*__edf*".to_owned(),
            "*__sdf*".to_owned(),
        ]),
    );
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0404");
    assert!(err.message.contains("register q"), "{}", err.message);
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 0);
}

fn two_roots() -> BitIr {
    let mut ir = BitIr::new();
    for name in ["alpha", "beta"] {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        ir.add_output(m, "y", 0, a.not()).unwrap();
    }
    ir
}

#[test]
fn several_roots_leave_no_top_to_check_and_fail_with_syn0518() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(two_roots()));
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0518");
    assert_eq!(
        err.message,
        "the design has no top: 2 modules are not instantiated (alpha, beta)"
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 0);
    // The warning of the mapping is not lost with the netlist.
    let notes: Vec<Diagnostic> = c
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect();
    let codes: Vec<&str> = notes.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SYN0513"], "{notes:?}");
    assert_eq!(
        notes[0].message,
        "2 modules are not instantiated (alpha, beta), so the netlist has no top"
    );
}

#[test]
fn without_the_self_check_several_roots_warn_and_leave_the_top_unset() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(two_roots()));
    c.env
        .knobs
        .insert("synth.self_check".to_owned(), KnobValue::Bool(false));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 2);
    assert_eq!(c.db.snapshot().design.top, None);
    let notes: Vec<Diagnostic> = c
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect();
    let codes: Vec<&str> = notes.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SYN0005", "SYN0513"], "{notes:?}");
    assert_eq!(
        notes[0].message,
        "pass synth.map was not compared with its input"
    );
    assert_eq!(
        notes[1].message,
        "2 modules are not instantiated (alpha, beta), so the netlist has no top"
    );
}

/// Eight inputs combined by AND and XOR in a chain into a flop and an output `y`.
fn chain_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let ins: Vec<_> = (0..8).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let mut c = ins[0];
    for (k, x) in ins.iter().enumerate().skip(1) {
        c = if k % 3 == 0 {
            ir.xor(m, c, *x, None).unwrap()
        } else {
            ir.and(m, c, x.not(), None).unwrap()
        };
    }
    let spec = DffSpec {
        clk,
        d: c,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir.add_output(m, "y", 0, c).unwrap();
    ir
}

/// A context with the chain design and a clock of `period_ps` on `clk`, inputs at 0 and `y`
/// due at the period.
fn timed_ctx(reg: &Registry, period_ps: u32) -> Ctx {
    let mut c = ctx(reg, true, Some(chain_design()));
    let sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period_ps} [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_output_delay 0 -clock clk [get_ports y]\n"
    );
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    c
}

fn objective(c: &mut Ctx, v: &str) {
    c.env
        .knobs
        .insert("map.objective".into(), KnobValue::Str(v.into()));
}

#[test]
fn a_delay_map_without_an_area_map_is_syn0412_and_changes_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    objective(&mut c, "delay");
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0412");
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 0);
}

#[test]
fn a_delay_map_replaces_the_area_netlist() {
    let reg = registry();
    let run = |period: u32| {
        let mut c = timed_ctx(&reg, period);
        let area = call(&reg, &mut c).unwrap();
        assert!(area.get("relaxed").is_none(), "{area}");
        let lit_nets = |c: &Ctx| {
            c.db.snapshot()
                .design
                .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
                .map(sc_synth::StoredLitNets::lit_nets)
        };
        let after_area = c.db.snapshot().epoch;
        let area_nets = lit_nets(&c);
        objective(&mut c, "delay");
        let delay = call(&reg, &mut c).unwrap();
        // One netlist, read back and compared with the Bit IR (self-check on).
        assert_eq!(live_modules(&c), 1);
        assert!(c.db.snapshot().design.top.is_some());
        assert_ne!(c.db.snapshot().epoch, after_area);
        c.db.undo().unwrap();
        assert_eq!(lit_nets(&c), area_nets, "undo brings the area netlist back");
        assert_eq!(live_modules(&c), 1);
        (area, delay)
    };
    // A loose clock: every candidate meets its required time, so the recovery passes choose
    // what the area passes chose.
    let (area, loose) = run(1_000_000);
    assert_eq!(loose["relaxed"], 0, "{loose}");
    assert_eq!(loose["area_um2"], area["area_um2"]);
    assert_eq!(loose["by_cell"], area["by_cell"]);
    // A clock no cover meets: every output is held to its delay-optimal arrival.
    let (_, tight) = run(10);
    assert!(tight["relaxed"].as_u64().unwrap() >= 1, "{tight}");
    let (t, l) = (
        tight["worst_arrival_ps"].as_f64().unwrap(),
        loose["worst_arrival_ps"].as_f64().unwrap(),
    );
    assert!(t > 0.0 && t <= l, "tight {t} ps, loose {l} ps");
    assert!(tight["area_um2"].as_f64().unwrap() >= loose["area_um2"].as_f64().unwrap());
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c are circuit inputs, x and o its signals"
)]
fn a_wire_of_the_area_cover_is_in_the_literal_table_on_its_drivers_net() {
    // `o = x & (x | c)` is `x`: the area cover makes it a wire to `x`. The delay map looks up
    // the required time of the demand `o` by its literal, so the table must name it.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let x_or_c = ir.and(m, x.not(), c.not(), None).unwrap().not();
    let o = ir.and(m, x, x_or_c, None).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let reg = registry();
    let mut c = ctx(&reg, true, Some(ir));
    call(&reg, &mut c).unwrap();
    let t =
        c.db.snapshot()
            .design
            .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
            .map(sc_synth::StoredLitNets::lit_nets)
            .unwrap();
    let e = &t.modules[0];
    assert!(e.is_gate(x) && !e.is_gate(o));
    assert!(e.net(o).is_some());
    assert_eq!(e.net(o), e.net(x));
}

#[test]
fn map_relax_is_accepted_and_keeps_the_misses() {
    let reg = registry();
    let run = |relax: Option<&str>| {
        let mut c = timed_ctx(&reg, 10);
        call(&reg, &mut c).unwrap();
        objective(&mut c, "delay");
        if let Some(r) = relax {
            c.env
                .knobs
                .insert("map.relax".into(), KnobValue::Str(r.into()));
        }
        call(&reg, &mut c).unwrap()
    };
    let per = run(None);
    let worst = run(Some("worst"));
    assert_eq!(per["relaxed"], worst["relaxed"], "{per} {worst}");
    assert!(
        worst["area_um2"].as_f64().unwrap() <= per["area_um2"].as_f64().unwrap(),
        "{per} {worst}"
    );
    // This design has one cone per output, so both variants give the same netlist; the
    // cover-level tests in sc-synth show the difference.
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.into(), v);
}

fn emitted(c: &mut Ctx) -> Vec<Diagnostic> {
    c.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

/// The live instances of the design: ID, name and master.
fn insts(c: &Ctx) -> Vec<(u32, String, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| {
            let master = match *d.insts.master.get(i) {
                sc_db::MasterRef::LibCell(l) => d.libs.as_deref().unwrap().master(l).name.clone(),
                sc_db::MasterRef::Module(m) => format!("module {}", m.raw()),
            };
            (i, c.db.name(*d.insts.name.get(i)).to_owned(), master)
        })
        .collect()
}

/// The gates of the netlist as a region may take them: (0, instance), ascending.
fn gates(c: &Ctx) -> Vec<(u32, u32)> {
    sc_synth::net_region::design_gates(&c.db.snapshot().design, &std::collections::BTreeSet::new())
        .unwrap()
        .into_iter()
        .flat_map(|(_, g)| g.into_iter().map(|x| (0, x.inst.raw())))
        .collect()
}

/// `synth.map` with `map.scope` and `map.critical` set; `percent_cells:<p>` sets
/// `map.critical_percent` too.
fn scoped(c: &mut Ctx, reg: &Registry, scope: &str, critical: &str) -> Result<Value, Diagnostic> {
    knob(c, "map.scope", KnobValue::Str(scope.into()));
    let mode = match critical.split_once(':') {
        Some((m, p)) => {
            knob(
                c,
                "map.critical_percent",
                KnobValue::Float(p.parse().unwrap()),
            );
            m
        }
        None => critical,
    };
    knob(c, "map.critical", KnobValue::Str(mode.into()));
    call(reg, c)
}

#[test]
fn a_scoped_map_needs_no_earlier_literal_table() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let mut t = c.db.begin();
    t.remove_extension(&sc_synth::LIT_NETS);
    let _ = t.commit("no table");
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    let out = scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn a_critical_remap_after_flatten_remaps_by_the_netlist() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(shared_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_input_delay 300 -clock clk [get_ports b*]\nset_output_delay 0 -clock clk [get_ports y*]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    call(&reg, &mut c).unwrap();
    reg.command("design.flatten")
        .unwrap()
        .run_json(&mut c, json!({}))
        .unwrap_or_else(|d| panic!("{d:?}"));
    // After the flatten every gate is named by its path: the stored table names instances that
    // the flatten replaced, and the remap reads the netlist as it is.
    assert!(
        gates(&c).len() >= 2
            && insts(&c)
                .iter()
                .any(|i| i.1.starts_with("u0/g") || i.1.starts_with("u1/g")),
        "{:?}",
        insts(&c)
    );
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    let out = scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn a_critical_map_with_nothing_critical_keeps_the_epoch_and_says_so() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    let before = c.db.snapshot().epoch;
    let netlist = insts(&c);
    objective(&mut c, "delay");
    let out = scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(insts(&c), netlist);
    assert_eq!(out["scope"]["replaced"], 0, "{out}");
    let notes: Vec<Diagnostic> = emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0414")
        .collect();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .message
            .contains("map.scope = critical with map.critical = slack: no gate is in the scope"),
        "{}",
        notes[0].message
    );
}

/// The hook of `sc_app::scoped_hook` is process-wide; nextest runs each test in a process of its
/// own, so no other test sees it.
#[test]
fn a_failing_region_check_is_syn0429_and_leaves_the_design_unchanged() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let before_insts = insts(&c);
    let before = c.db.snapshot().epoch;
    objective(&mut c, "delay");
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    sc_app::scoped_hook::corrupt_next_splice(true);
    let err = scoped(&mut c, &reg, "critical", "slack").unwrap_err();
    sc_app::scoped_hook::corrupt_next_splice(false);
    assert_eq!(err.code().as_str(), "SYN0429", "{}", err.message);
    assert_eq!(c.db.snapshot().epoch, before, "the transaction is dropped");
    assert_eq!(insts(&c), before_insts);
}

#[test]
fn a_critical_splice_keeps_the_instances_outside_and_reads_back() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let before_insts = insts(&c);
    let before_gates = gates(&c);
    let before = c.db.snapshot().epoch;
    objective(&mut c, "delay");
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    // The worst 30 % of the gates, no halo: some gates stay outside. The self-check (read
    // back and proved against the Bit IR) is on.
    let out = scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
    assert_ne!(c.db.snapshot().epoch, before);
    let replaced = usize::try_from(out["scope"]["replaced"].as_u64().unwrap()).unwrap();
    assert!(replaced >= 1 && replaced < before_gates.len(), "{out}");
    let after_gates = gates(&c);
    let kept: Vec<u32> = before_gates
        .iter()
        .filter(|g| after_gates.iter().any(|a| a.1 == g.1))
        .map(|g| g.1)
        .collect();
    assert_eq!(kept.len() + replaced, before_gates.len());
    let after_insts = insts(&c);
    // Every instance that was not replaced keeps its ID, name and master.
    for i in &before_insts {
        if kept.contains(&i.0) || !before_gates.iter().any(|g| g.1 == i.0) {
            assert!(after_insts.contains(i), "{i:?} lost");
        } else {
            assert!(!after_insts.iter().any(|a| a.0 == i.0), "{i:?} not deleted");
        }
    }
    // New gates continue the names of the module.
    let old_names: Vec<&String> = before_insts.iter().map(|i| &i.1).collect();
    for a in &after_insts {
        if !before_insts.iter().any(|b| b.0 == a.0) {
            assert!(a.1.starts_with('g') && !old_names.contains(&&a.1), "{a:?}");
        }
    }
    c.db.undo().unwrap();
    assert_eq!(insts(&c), before_insts, "undo brings the area netlist back");
}

#[test]
#[allow(clippy::many_single_char_names, reason = "test; short names")]
fn a_small_region_cost_cuts_regions_along_nets_and_the_remap_still_checks() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(shared_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_input_delay 0 -clock clk [get_ports b*]\nset_output_delay 0 -clock clk [get_ports y*]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    call(&reg, &mut c).unwrap();
    reg.command("design.flatten")
        .unwrap()
        .run_json(&mut c, json!({}))
        .unwrap_or_else(|d| panic!("{d:?}"));
    let whole = scoped(&mut c, &reg, "noncritical", "percent_cells:0").unwrap();
    c.db.undo().unwrap();
    knob(&mut c, "map.region_cost", KnobValue::Int(10));
    let cut = scoped(&mut c, &reg, "noncritical", "percent_cells:0").unwrap();
    assert!(
        cut["scope"]["regions"].as_u64() > whole["scope"]["regions"].as_u64(),
        "{whole} {cut}"
    );
}

#[test]
fn critical_then_noncritical_reads_back_and_a_resized_gate_stays() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    objective(&mut c, "delay");
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
    // Resize one gate by hand: another drive strength of the same cell.
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let (inst, new_cell) = gates(&c)
        .iter()
        .find_map(|&(_, i)| {
            let sc_db::MasterRef::LibCell(cur) = *snap.design.insts.master.get(i) else {
                return None;
            };
            let m = libs.master(cur);
            let base = m.name.rsplit_once('_')?.0;
            (0..libs.cell_count()).find_map(|k| {
                let l = sc_core::id::LibCellId::new(k);
                let o = libs.master(l);
                (l != cur
                    && o.name.rsplit_once('_').map(|x| x.0) == Some(base)
                    && o.pins
                        .iter()
                        .map(|p| &p.name)
                        .eq(m.pins.iter().map(|p| &p.name)))
                .then_some((i, l))
            })
        })
        .unwrap();
    let mut t = c.db.begin();
    t.set_master(
        sc_core::id::InstId::new(inst),
        sc_db::MasterRef::LibCell(new_cell),
    )
    .unwrap();
    let _ = t.commit("size");
    let sized = insts(&c).into_iter().find(|i| i.0 == inst).unwrap();
    objective(&mut c, "area");
    // No gate is critical, so the remap takes every gate, the resized one as it is now.
    let out = scoped(&mut c, &reg, "noncritical", "percent_cells:0").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        !insts(&c).contains(&sized),
        "the resized gate {sized:?} is remapped from its new master"
    );
}

#[test]
#[allow(clippy::many_single_char_names, reason = "test; short names")]
fn a_buffer_stays_a_leaf_of_the_remap() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    // A buffer on the output net of the first gate; its output net is read by nothing.
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let buf = (0..libs.cell_count())
        .map(sc_core::id::LibCellId::new)
        .find(|&l| libs.master(l).name == "sky130_fd_sc_hd__buf_1")
        .unwrap();
    let g = sc_core::id::InstId::new(gates(&c)[0].1);
    let out_pin = d
        .pins_of(g)
        .into_iter()
        .find(|p| {
            let n = c.db.name(*d.pins.port.get(p.raw()));
            libs.master(match *d.insts.master.get(g.raw()) {
                sc_db::MasterRef::LibCell(l) => l,
                sc_db::MasterRef::Module(_) => unreachable!(),
            })
            .pins
            .iter()
            .any(|q| q.name == n && q.direction == sc_db::library::PinDirection::Output)
        })
        .unwrap();
    let net = d.pins.net.get(out_pin.raw()).unwrap();
    let top = *d.insts.parent.get(g.raw());
    let mut t = c.db.begin();
    let o = t.add_net("buf_out", top).unwrap();
    let b = t
        .add_inst("buf0", top, sc_db::MasterRef::LibCell(buf))
        .unwrap();
    for (pin, n) in [("A", net), ("X", o)] {
        let p = t.add_pin(b, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("buffer");
    let out = scoped(&mut c, &reg, "noncritical", "percent_cells:0").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() >= 1, "{out}");
    let after = insts(&c);
    assert!(
        after.iter().any(|i| i.0 == b.raw() && i.1 == "buf0"),
        "the buffer keeps its ID and name"
    );
}

#[test]
fn a_scoped_map_is_the_same_at_any_thread_count() {
    let reg = registry();
    let run = || {
        let mut c = timed_ctx(&reg, 10);
        call(&reg, &mut c).unwrap();
        objective(&mut c, "delay");
        let out = scoped(&mut c, &reg, "critical", "slack").unwrap();
        objective(&mut c, "area");
        let out2 = scoped(&mut c, &reg, "noncritical", "slack").unwrap();
        (out.to_string(), out2.to_string(), insts(&c), gates(&c))
    };
    let first = sc_kernel::pool(1).unwrap().install(run);
    for threads in [8, 16] {
        assert_eq!(
            sc_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads} threads"
        );
    }
}

/// A leaf (the chain of `chain_design` on `a`, a flop `q` and the output `y`) instantiated
/// twice in `top`: `u0` on `a`, `u1` on `b`, with `y0`, `y1` and the flops out.
fn shared_design() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let ins: Vec<_> = (0..8)
        .map(|i| ir.add_input(leaf, "a", i).unwrap())
        .collect();
    let mut c = ins[0];
    for (k, x) in ins.iter().enumerate().skip(1) {
        c = if k % 3 == 0 {
            ir.xor(leaf, c, *x, None).unwrap()
        } else {
            ir.and(leaf, c, x.not(), None).unwrap()
        };
    }
    let spec = DffSpec {
        clk,
        d: c,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "q", 0, q).unwrap();
    ir.add_output(leaf, "y", 0, c).unwrap();
    let top = ir.add_module("top");
    let tclk = ir.add_input(top, "clk", 0).unwrap();
    let a: Vec<_> = (0..8).map(|i| ir.add_input(top, "a", i).unwrap()).collect();
    let b: Vec<_> = (0..8).map(|i| ir.add_input(top, "b", i).unwrap()).collect();
    let mut ia = vec![tclk];
    ia.extend(&a);
    let mut ib = vec![tclk];
    ib.extend(&b);
    let (_, o0) = ir.inst(top, leaf, "u0", &ia).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &ib).unwrap();
    ir.add_output(top, "q0", 0, o0[0]).unwrap();
    ir.add_output(top, "y0", 0, o0[1]).unwrap();
    ir.add_output(top, "q1", 0, o1[0]).unwrap();
    ir.add_output(top, "y1", 0, o1[1]).unwrap();
    ir
}

/// The shared design mapped for area and uniquified: `leaf` is `u0`'s, `u1` has a copy. The
/// inputs `b` come late, so the copy is the more critical one.
fn uniquified_ctx(reg: &Registry) -> Ctx {
    let mut c = ctx(reg, true, Some(shared_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_input_delay 300 -clock clk [get_ports b*]\nset_output_delay 0 -clock clk [get_ports y*]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    call(reg, &mut c).unwrap();
    let mut t = c.db.begin();
    assert_eq!(sc_db::uniquify(&mut t).unwrap(), 1);
    let _ = t.commit("uniquify");
    c
}

/// The module of each name.
fn module_named(c: &Ctx, name: &str) -> sc_core::id::ModuleId {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .find(|&m| *d.modules.alive.get(m) && c.db.name(*d.modules.name.get(m)) == name)
        .map(sc_core::id::ModuleId::new)
        .unwrap()
}

/// The instances of module `m`: name and master name.
fn module_insts(c: &Ctx, m: sc_core::id::ModuleId) -> Vec<(String, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut out: Vec<(String, String)> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.parent.get(i) == m)
        .map(|i| {
            let master = match *d.insts.master.get(i) {
                sc_db::MasterRef::LibCell(l) => d.libs.as_deref().unwrap().master(l).name.clone(),
                sc_db::MasterRef::Module(m) => format!("module {}", m.raw()),
            };
            (c.db.name(*d.insts.name.get(i)).to_owned(), master)
        })
        .collect();
    out.sort();
    out
}

/// The number of live instances of each live module, by module name.
fn module_uses(c: &Ctx) -> Vec<(String, usize)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut out: Vec<(String, usize)> = (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .map(|m| {
            let uses = (0..d.insts.len())
                .filter(|&i| {
                    *d.insts.alive.get(i)
                        && *d.insts.master.get(i)
                            == sc_db::MasterRef::Module(sc_core::id::ModuleId::new(m))
                })
                .count();
            (c.db.name(*d.modules.name.get(m)).to_owned(), uses)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_delay_map_keeps_every_copy_of_a_uniquified_netlist() {
    let reg = registry();
    let mut c = uniquified_ctx(&reg);
    let before = module_uses(&c);
    assert_eq!(
        before,
        [("leaf".into(), 1), ("leaf_1".into(), 1), ("top".into(), 0)]
    );
    let text =
        |c: &Ctx| sc_db::view::view(&c.db.snapshot().design, sc_db::view::ViewOpts::default());
    let area_text = text(&c);
    // `u1` has the copy.
    assert!(
        area_text["top"]
            .iter()
            .any(|l| l.starts_with("inst u1 leaf_1 ")),
        "{area_text:?}"
    );
    objective(&mut c, "delay");
    // The self-check is on: the read-back proves `leaf` and compares the copy by structure.
    let out = call(&reg, &mut c).unwrap_or_else(|d| panic!("{d:?}"));
    assert!(out["relaxed"].as_u64().is_some(), "{out}");
    // Every instance still has its own module, under the names of the uniquified netlist.
    assert_eq!(module_uses(&c), before);
    let (leaf, copy) = (module_named(&c, "leaf"), module_named(&c, "leaf_1"));
    assert_eq!(module_insts(&c, copy), module_insts(&c, leaf));
    let snap = c.db.snapshot();
    let d = &snap.design;
    let origins = sc_synth::copy_origins(d);
    assert_eq!(origins.get(&copy.raw()), Some(&leaf));
    let ix = sc_synth::ModIndex::new(d);
    sc_synth::same_structure(d, &ix, &origins, copy, leaf).unwrap();
    // The timer accepts the netlist (`TIM0101` on a shared module).
    reg.command("timing.drc")
        .unwrap()
        .run_json(&mut c, json!({}))
        .unwrap_or_else(|d| panic!("{d:?}"));
    // The copy stays with the same instance.
    let delay_text = text(&c);
    assert!(
        delay_text["top"]
            .iter()
            .any(|l| l.starts_with("inst u1 leaf_1 ")),
        "{delay_text:?}"
    );
    // The delay cover is another netlist, and the undo brings the uniquified area netlist
    // back.
    assert_ne!(delay_text, area_text);
    c.db.undo().unwrap();
    assert_eq!(text(&c), area_text);
}

#[test]
fn leaves_without_an_arrival_give_a_note() {
    let reg = registry();
    // No input delay: the inputs have no arrival time.
    let mut c = ctx(&reg, true, Some(chain_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_output_delay 0 -clock clk [get_ports y]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    objective(&mut c, "delay");
    scoped(&mut c, &reg, "critical", "percent_cells:100").unwrap();
    let notes: Vec<Diagnostic> = emitted(&mut c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0418")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].message.starts_with("module top: ")
            && notes[0]
                .message
                .contains("leaves of the region have no arrival time and are taken at time 0"),
        "{}",
        notes[0].message
    );
}

/// Knobs of the wire model `trial` for the sky130 library of these tests.
fn trial_knobs(c: &mut Ctx) {
    knob(c, "synth.provider.wire", KnobValue::Str("trial".into()));
    knob(c, "synth.wire.site", KnobValue::List(vec!["unithd".into()]));
    knob(
        c,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(vec!["met3".into()]),
    );
    knob(
        c,
        "synth.wire.io_layers_vertical",
        KnobValue::List(vec!["met2".into()]),
    );
}

/// The design has no die, row, I/O pin or placed instance.
fn assert_unplaced(c: &Ctx) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    assert!(d.die.is_none());
    assert_eq!((d.rows.len(), d.io_pins.len()), (0, 0));
    assert!(
        (0..d.insts.len()).all(|i| *d.insts.status.get(i) == sc_db::PlaceStatus::Unplaced),
        "an instance is placed"
    );
}

#[test]
fn a_delay_map_with_the_trial_wire_runs_the_trial_and_commits_no_placement() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    objective(&mut c, "delay");
    trial_knobs(&mut c);
    let _ = emitted(&mut c);
    call(&reg, &mut c).unwrap();
    assert_unplaced(&c);
    let (_, metrics) = c.env.events.take_sorted();
    let hpwl = metrics
        .iter()
        .find(|m| m.name == "synth.trial.hpwl.dbu")
        .expect("the trial reports its wirelength");
    assert!(hpwl.value > 0.0, "{}", hpwl.value);
}

#[test]
fn a_scoped_map_with_the_trial_wire_runs_the_trial_too() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    objective(&mut c, "delay");
    call(&reg, &mut c).unwrap();
    trial_knobs(&mut c);
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    let _ = c.env.events.take_sorted();
    scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
    assert_unplaced(&c);
    let (_, metrics) = c.env.events.take_sorted();
    assert!(
        metrics.iter().any(|m| m.name == "synth.trial.iters"),
        "the scoped map built its provider without the trial"
    );
}

#[test]
fn the_trial_wire_without_a_layer_is_pin0005_and_changes_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    objective(&mut c, "delay");
    trial_knobs(&mut c);
    knob(
        &mut c,
        "synth.wire.io_layers_horizontal",
        KnobValue::List(Vec::new()),
    );
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "PIN0005");
    assert_eq!(
        err.message,
        "io_layers_horizontal is empty; it must name at least one routing layer"
    );
    assert_eq!(c.db.snapshot().epoch, before);
}

fn multi_notes(c: &mut Ctx) -> Vec<Diagnostic> {
    emitted(c)
        .into_iter()
        .filter(|d| d.message.contains("map.multi_output"))
        .collect()
}

#[test]
fn multi_output_on_with_a_delay_map_says_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    knob(&mut c, "map.multi_output", KnobValue::Str("on".into()));
    objective(&mut c, "delay");
    call(&reg, &mut c).unwrap();
    assert_eq!(multi_notes(&mut c), Vec::<Diagnostic>::new());
}

#[test]
fn a_scoped_map_with_the_default_multi_output_says_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    objective(&mut c, "delay");
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert_eq!(multi_notes(&mut c), Vec::<Diagnostic>::new());
    // Set or not, a scoped map takes no group and says nothing.
    knob(&mut c, "map.multi_output", KnobValue::Str("on".into()));
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert_eq!(multi_notes(&mut c), Vec::<Diagnostic>::new());
}

#[test]
fn multi_output_on_with_an_area_map_says_nothing_and_off_says_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    knob(&mut c, "map.multi_output", KnobValue::Str("on".into()));
    call(&reg, &mut c).unwrap();
    assert_eq!(multi_notes(&mut c).len(), 0);
    knob(&mut c, "map.multi_output", KnobValue::Str("off".into()));
    objective(&mut c, "delay");
    call(&reg, &mut c).unwrap();
    assert_eq!(multi_notes(&mut c).len(), 0);
}

fn load_notes(c: &mut Ctx) -> Vec<Diagnostic> {
    emitted(c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0424")
        .collect()
}

#[test]
fn load_rounds_with_a_delay_map_cover_again_and_say_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    knob(&mut c, "map.load_rounds", KnobValue::Int(1));
    objective(&mut c, "delay");
    call(&reg, &mut c).unwrap();
    assert_eq!(load_notes(&mut c), Vec::<Diagnostic>::new());
}

#[test]
fn load_rounds_with_an_area_map_is_syn0424() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    knob(&mut c, "map.load_rounds", KnobValue::Int(1));
    call(&reg, &mut c).unwrap();
    let notes = load_notes(&mut c);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "`map.load_rounds` is above 0 and ignored: `map.objective` is not `delay`; the knob acts on the delay map"
    );
}

#[test]
fn load_rounds_with_a_scoped_map_is_syn0424() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    knob(&mut c, "map.load_rounds", KnobValue::Int(2));
    objective(&mut c, "delay");
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    let notes = load_notes(&mut c);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "`map.load_rounds` is above 0 and ignored: `map.scope` is not `all`; the knob acts on the map of the whole design only"
    );
}

fn timer_notes(c: &mut Ctx) -> Vec<Diagnostic> {
    emitted(c)
        .into_iter()
        .filter(|d| d.code().as_str() == "SYN0425")
        .collect()
}

#[test]
fn timer_rounds_with_a_delay_map_commit_once_and_say_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    objective(&mut c, "delay");
    knob(&mut c, "map.timer_rounds", KnobValue::Int(2));
    trial_knobs(&mut c);
    let before = c.db.snapshot().epoch;
    call(&reg, &mut c).unwrap();
    // Both rounds ran: the metric of the feedback is there once per round.
    let metrics = c.env.events.take_sorted().1;
    let count = |name: &str| metrics.iter().filter(|m| m.name == name).count();
    assert_eq!(count("synth.map.timer_tightened"), 2);
    assert_eq!(count("synth.map.timer_inputs_moved"), 2);
    assert_eq!(count("synth.map.timer_drift_ps"), 2);
    // The timer sees one input of the fixture 1.598 ps later than the map assumed in the first
    // round: it takes that arrival (the trial inputs reach `calibrated`).
    let first = |name: &str| metrics.iter().find(|m| m.name == name).map(|m| m.value);
    assert_eq!(first("synth.map.timer_inputs_moved"), Some(1.0));
    assert_eq!(first("synth.map.timer_drift_ps"), Some(1.598));
    // The trial maps ran on a scratch copy: the design has one new commit.
    assert_eq!(c.db.snapshot().epoch.0, before.0 + 1);
}

#[test]
fn timer_rounds_at_a_loose_period_change_nothing() {
    let reg = registry();
    let run = |rounds: i64| {
        let mut c = timed_ctx(&reg, 1_000_000);
        call(&reg, &mut c).unwrap();
        objective(&mut c, "delay");
        knob(&mut c, "map.timer_rounds", KnobValue::Int(rounds));
        trial_knobs(&mut c);
        let out = call(&reg, &mut c).unwrap();
        (out["area_um2"].clone(), out["by_cell"].clone())
    };
    assert_eq!(run(0), run(1));
}

#[test]
fn timer_rounds_with_an_area_map_is_syn0425() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    knob(&mut c, "map.timer_rounds", KnobValue::Int(1));
    call(&reg, &mut c).unwrap();
    let notes = timer_notes(&mut c);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "`map.timer_rounds` is above 0 and ignored: `map.objective` is not `delay`; the knob acts on the delay map"
    );
}

#[test]
fn timer_rounds_with_a_scoped_map_is_syn0425() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    knob(&mut c, "map.timer_rounds", KnobValue::Int(2));
    objective(&mut c, "delay");
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    let notes = timer_notes(&mut c);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "`map.timer_rounds` is above 0 and ignored: `map.scope` is not `all`; the knob acts on the map of the whole design only"
    );
}

// ---- the removed gain mapper ---------------------------------------------------------------

fn resolved(reg: &Registry, knobs: &str) -> Result<(), Diagnostic> {
    let text = format!("[[step]]\npath = \"map\"\ncommand = \"synth.map\"\n\n[knobs]\n{knobs}\n");
    let flow = sc_app::flow::Flow::parse(&text, "f.toml", reg)?;
    sc_app::resolve::resolve(reg, &flow, &[]).map(|_| ())
}

#[test]
fn the_cost_model_knob_has_one_value_and_the_gain_knobs_are_gone() {
    let reg = registry();
    assert_eq!(
        reg.knob("map.cost_model").unwrap().default,
        KnobValue::Str("area".into())
    );
    assert!(reg.knob("map.global_gain").is_none());
    resolved(&reg, "\"map.cost_model\" = \"area\"").unwrap();
}

#[test]
fn a_flow_that_still_sets_a_removed_gain_knob_or_value_is_refused() {
    let reg = registry();
    let e = resolved(&reg, "\"map.global_gain\" = 2.0").unwrap_err();
    assert_eq!(e.code().as_str(), "APP0201");
    assert!(e.message.contains("map.global_gain"), "{}", e.message);
    let e = resolved(&reg, "\"map.cost_model\" = \"gain\"").unwrap_err();
    assert_eq!(e.code().as_str(), "API0004");
    assert_eq!(
        e.message,
        "knob `map.cost_model` expects one of [area], got string \"gain\""
    );
}

/// `leaf` is a flop on `a ^ b`; `top` has two instances of it in series and no cell of its own.
fn design_with_two_leaves() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let x = ir.xor(leaf, a, b, None).unwrap();
    let spec = DffSpec {
        clk,
        d: x,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, a, b]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[clk, o1[0], b]).unwrap();
    ir.add_output(top, "y", 0, o2[0]).unwrap();
    ir
}

/// `area_um2` counts each module once and `netlist.area_um2` every instance: the leaf is the
/// only module with cells and it is instantiated twice. The AIG levels are those of one module.
#[test]
fn the_area_of_a_repeated_module_counts_once_and_per_instance() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design_with_two_leaves()));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 2);
    assert_eq!(out["instances"], 2);
    let once = out["area_um2"].as_f64().unwrap();
    let weighted = out["netlist"]["area_um2"].as_f64().unwrap();
    assert!(once > 0.0);
    assert!((weighted - 2.0 * once).abs() < 1e-9, "{weighted} {once}");
    assert_eq!(out["netlist"]["cells"], 2 * out["cells"].as_u64().unwrap());
    assert_eq!(out["aig_levels"], 2);
}

/// The levels are in the output and in the metric `synth.map.aig_levels`: an XOR is two levels
/// and a chain of 300 ANDs one level each.
#[test]
fn the_aig_levels_are_a_metric_and_follow_a_deep_chain() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["aig_levels"], 2);
    let (_, metrics) = c.env.events.take_sorted();
    let m = metrics
        .iter()
        .find(|m| m.name == "synth.map.aig_levels")
        .expect("the map records its AIG levels");
    assert_eq!(m.value.to_bits(), 2.0_f64.to_bits());
    let mut c = ctx(&reg, true, Some(design_with_chain()));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["aig_levels"], 301);
}

/// A design whose node IDs are not in topological order: `n = t1 & c` is made before `t2`, and
/// the use of `t1` is replaced by `t2`, so `n` reads a node with a higher ID.
fn reordered_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let ins: Vec<_> = (0..4).map(|i| ir.add_input(m, "a", i).unwrap()).collect();
    let t1 = ir.and(m, ins[0], ins[1], None).unwrap();
    let n = ir.and(m, t1, ins[2], None).unwrap();
    let t2 = ir.xor(m, ins[0], ins[3], None).unwrap();
    ir.replace_uses(t1, t2).unwrap();
    let d = ir.xor(m, n, ins[1], None).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir.add_output(m, "y", 0, d).unwrap();
    ir
}

#[test]
fn a_region_with_a_node_below_its_fanin_in_id_order_is_covered_and_spliced() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(reordered_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports a*]\nset_output_delay 0 -clock clk [get_ports y]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    call(&reg, &mut c).unwrap();
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    // Every gate in the region: `n` reads `t2`, which has the higher node ID.
    let out = scoped(&mut c, &reg, "critical", "percent_cells:100").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() >= 2, "{out}");
}

/// Runs `synth.map` as step `map` under the phase layer and returns the `(path, calls)` of the
/// phases it recorded, in first-open order.
fn map_phases(reg: &Registry, c: &mut Ctx) -> Vec<(String, u64)> {
    use sc_app::phases::{PhaseLayer, Recorder};
    use tracing_subscriber::layer::SubscriberExt as _;
    let meta = reg.command("synth.map").unwrap().meta();
    c.env.step = "map".into();
    let rec = Recorder::new(None);
    rec.start();
    let sub = tracing_subscriber::registry().with(PhaseLayer::new(Arc::clone(&rec)));
    tracing::subscriber::with_default(sub, || {
        // The handle is made under the recording subscriber: its spans belong to it.
        c.env.live = sc_api::live::Live::for_step(
            0,
            "map".into(),
            "synth.map",
            meta.phases,
            meta.optional_phases,
            meta.progress,
        );
        let _s = c.env.live.step_span().entered();
        call(reg, c).unwrap();
    });
    rec.finish()
        .phases
        .into_iter()
        .map(|p| (p.path, p.calls))
        .collect()
}

#[test]
fn the_map_step_splits_its_time_into_sub_phases() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()));
    let rows = map_phases(&reg, &mut c);
    for name in [
        "flops",
        "flops/flop_price",
        "demands",
        "cuts",
        "pairs",
        "candidates",
        "flow",
        "references",
        "exact_1",
        "exact_2",
        "emit",
        "write",
    ] {
        let path = format!("map/{name}");
        let found = rows.iter().find(|(p, _)| *p == path);
        assert_eq!(found.map(|r| r.1), Some(1), "{path}: {rows:?}");
    }
    // One module: its covers are not merged under one phase of the step.
    assert!(rows.iter().all(|(p, _)| p != "map/modules"), "{rows:?}");
}

#[test]
fn several_modules_report_the_stages_and_not_the_phases_inside_their_tasks() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(two_roots()));
    knob(&mut c, "synth.self_check", KnobValue::Bool(false));
    let rows = map_phases(&reg, &mut c);
    let paths: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
    // Module tasks run on pool threads at the same time. A phase opened inside one would be
    // keyed under the step and its wall time would span the gaps between the tasks, so the
    // covers of all modules are one phase, `modules`.
    for stage in ["map/flops", "map/modules", "map/write"] {
        assert!(paths.contains(&stage), "{stage}: {paths:?}");
    }
    for inside in ["cuts", "pairs", "candidates", "flow", "emit", "exact_1"] {
        assert!(
            !paths.iter().any(|p| p.ends_with(inside)),
            "{inside}: {paths:?}"
        );
    }
}

#[test]
fn map_names_the_modules_it_covers() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(two_roots()));
    c.env
        .knobs
        .insert("synth.self_check".to_owned(), KnobValue::Bool(false));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "map", "synth.map", &log);
    call(&reg, &mut c).unwrap();
    let mut units = log.units();
    units.sort();
    let of = |key: &str| ("modules".to_owned(), key.to_owned());
    assert_eq!(units, [of("alpha"), of("beta")]);
}
