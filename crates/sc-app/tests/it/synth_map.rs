//! The stage `map`: the contract, the knobs, what the command commits and how it fails (needs
//! `SC_SKY130_HD`).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;

use craft_api::knob::{KnobValue, KnobValues};
use craft_bit::{BIT, BitIr, DffSpec};
use craft_cmd_base::BuildId;
use craft_db::{Db, LibSet, LoadedLib};
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::rewrite::Hooks;
use serde_json::{Value, json};

pub(crate) fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

pub(crate) fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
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
pub(crate) fn design() -> BitIr {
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

pub(crate) fn ctx(reg: &Registry, libs: bool, bit: Option<BitIr>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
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

pub(crate) fn call(reg: &Registry, ctx: &mut Ctx) -> Result<Value, Diagnostic> {
    crate::synth_check::stage(reg, ctx, "map", json!({}))
}

fn live_modules(ctx: &Ctx) -> usize {
    let snap = ctx.db.snapshot();
    let m = &snap.design.modules;
    (0..m.len()).filter(|&i| *m.alive.get(i)).count()
}

#[test]
fn knob_defaults() {
    let reg = registry();
    let knob = |n: &str| reg.knob(n).unwrap().default.clone();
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
    assert!(err.message.contains("stage `lower`"), "{}", err.message);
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
    // No `logic_opt` ran here, so no room is recorded and the cover says it takes no tied form.
    assert_eq!(notes[0].code().as_str(), "SYN0549", "{notes:?}");
    assert!(notes[0].message.contains("recorded no room"), "{notes:?}");
    let notes = &notes[1..];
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
        .insert("run.self_check".to_owned(), KnobValue::Bool(false));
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
    // No `logic_opt` ran here, so no room is recorded and the cover says it takes no tied form.
    assert_eq!(notes[0].code().as_str(), "SYN0549", "{notes:?}");
    assert!(notes[0].message.contains("recorded no room"), "{notes:?}");
    let notes = &notes[1..];
    let codes: Vec<&str> = notes.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(codes, ["SYN0005", "SYN0513"], "{notes:?}");
    assert_eq!(
        notes[0].message,
        "pass techmap was not compared with its input"
    );
    assert_eq!(
        notes[1].message,
        "2 modules are not instantiated (alpha, beta), so the netlist has no top"
    );
}

/// Eight inputs combined by AND and XOR in a chain into a flop and an output `y`.
pub(crate) fn chain_design() -> BitIr {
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
pub(crate) fn timed_ctx(reg: &Registry, period_ps: u32) -> Ctx {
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

pub(crate) fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.into(), v);
}

pub(crate) fn emitted(c: &mut Ctx) -> Vec<Diagnostic> {
    c.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

/// The live instances of the design: ID, name and master.
pub(crate) fn insts(c: &Ctx) -> Vec<(u32, String, String)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| {
            let master = match *d.insts.master.get(i) {
                craft_db::MasterRef::LibCell(l) => {
                    d.libs.as_deref().unwrap().master(l).name.clone()
                }
                craft_db::MasterRef::Module(m) => format!("module {}", m.raw()),
            };
            (i, d.inst_name(i).into_owned(), master)
        })
        .collect()
}

/// The gates of the netlist as a region may take them: (0, instance), ascending.
pub(crate) fn gates(c: &Ctx) -> Vec<(u32, u32)> {
    sc_synth::net_region::design_gates(
        &c.db.snapshot().design,
        &sc_synth::net_region::FixedCells::default(),
    )
    .unwrap()
    .into_iter()
    .flat_map(|(_, g)| g.into_iter().map(|x| (0, x.inst.raw())))
    .collect()
}

/// The stage `map` with `map.scope` and `map.critical` set; `percent_cells:<p>` sets
/// `map.critical_percent` too.
pub(crate) fn scoped(
    c: &mut Ctx,
    reg: &Registry,
    scope: &str,
    critical: &str,
) -> Result<Value, Diagnostic> {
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

/// A scoped map covers with the model `m1` (the cell line at `timing.gain_target`, the fanout
/// term on), so `map.gain` and `map.fanout_term` do not reach it: a value given for them is the
/// note `APP1439` and the result is that of the defaults.
#[test]
fn a_scoped_map_covers_with_the_step_model_whatever_map_gain_says() {
    let reg = registry();
    let run = |given: bool| {
        let mut c = timed_ctx(&reg, 10);
        call(&reg, &mut c).unwrap();
        knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
        if given {
            knob(&mut c, "map.gain", KnobValue::Float(12.0));
            c.env.knobs.mark_given("map.gain");
            knob(&mut c, "map.fanout_term", KnobValue::Bool(false));
            c.env.knobs.mark_given("map.fanout_term");
            knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
            c.env.knobs.mark_given("timing.wire");
        }
        let _ = emitted(&mut c);
        scoped(&mut c, &reg, "critical", "slack").unwrap();
        let notes: Vec<String> = emitted(&mut c)
            .into_iter()
            .filter(|d| d.code().as_str() == "APP1439")
            .map(|d| d.message)
            .collect();
        (insts(&c), notes)
    };
    let (base, none) = run(false);
    let (given, notes) = run(true);
    assert!(none.is_empty(), "{none:?}");
    assert_eq!(
        given, base,
        "a scoped map ignores map.gain and map.fanout_term"
    );
    assert_eq!(notes.len(), 3, "{notes:?}");
    // The timer view raises its note first (`prepare`), then the cover its two.
    for (note, want) in notes.iter().zip([
        "fixes `timing.wire` at \"none\"",
        "fixes `map.gain` at `timing.gain_target` = 4",
        "fixes `map.fanout_term` at true",
    ]) {
        assert!(note.contains(want), "{note}");
    }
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
    crate::synth_check::call(&reg, &mut c, "design.flatten", json!({}))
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

/// The fault of `sc_synth::rewrite::Hooks` belongs to the thread that sets it, so no other test sees it.
#[test]
fn a_failing_region_check_is_syn0429_and_leaves_the_design_unchanged() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let before_insts = insts(&c);
    let before = c.db.snapshot().epoch;
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    let fault = Hooks::corrupt_splices();
    let err = scoped(&mut c, &reg, "critical", "slack").unwrap_err();
    drop(fault);
    assert_eq!(err.code().as_str(), "SYN0429", "{}", err.message);
    assert_eq!(c.db.snapshot().epoch, before, "the transaction is dropped");
    assert_eq!(insts(&c), before_insts);
}

/// A hook set by one test does not reach a scoped map that runs on another thread of the same
/// process (the tests of one binary share a process under `cargo test`).
#[test]
fn a_hook_set_on_one_thread_does_not_reach_a_scoped_map_on_another() {
    let fault = Hooks::corrupt_splices();
    // `run_at` runs the closure on a thread of a pool, not on this one.
    let other = craft_kernel::run_at(1, || {
        let reg = registry();
        let mut c = timed_ctx(&reg, 10);
        call(&reg, &mut c).unwrap();
        knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
        scoped(&mut c, &reg, "critical", "slack").map(|_| ())
    })
    .unwrap();
    drop(fault);
    if let Err(e) = other {
        panic!("{}: {}", e.code().as_str(), e.message);
    }
}

#[test]
fn a_critical_splice_keeps_the_instances_outside_and_reads_back() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let before_insts = insts(&c);
    let before_gates = gates(&c);
    let before = c.db.snapshot().epoch;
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
    crate::synth_check::call(&reg, &mut c, "design.flatten", json!({}))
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
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
    // Resize one gate by hand: another drive strength of the same cell.
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let (inst, new_cell) = gates(&c)
        .iter()
        .find_map(|&(_, i)| {
            let craft_db::MasterRef::LibCell(cur) = *snap.design.insts.master.get(i) else {
                return None;
            };
            let m = libs.master(cur);
            let base = m.name.rsplit_once('_')?.0;
            (0..libs.cell_count()).find_map(|k| {
                let l = craft_core::id::LibCellId::new(k);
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
        craft_core::id::InstId::new(inst),
        craft_db::MasterRef::LibCell(new_cell),
    )
    .unwrap();
    let _ = t.commit("size");
    let sized = insts(&c).into_iter().find(|i| i.0 == inst).unwrap();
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
        .map(craft_core::id::LibCellId::new)
        .find(|&l| libs.master(l).name == "sky130_fd_sc_hd__buf_1")
        .unwrap();
    let g = craft_core::id::InstId::new(gates(&c)[0].1);
    let out_pin = d
        .pins_of(g)
        .into_iter()
        .find(|p| {
            let n = c.db.name(*d.pins.port.get(p.raw()));
            libs.master(match *d.insts.master.get(g.raw()) {
                craft_db::MasterRef::LibCell(l) => l,
                craft_db::MasterRef::Module(_) => unreachable!(),
            })
            .pins
            .iter()
            .any(|q| q.name == n && q.direction == craft_db::library::PinDirection::Output)
        })
        .unwrap();
    let net = d.pins.net.get(out_pin.raw()).unwrap();
    let top = *d.insts.parent.get(g.raw());
    let mut t = c.db.begin();
    let o = t.add_net(craft_db::ROOT_SCOPE, "buf_out", top).unwrap();
    let b = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "buf0",
            top,
            craft_db::MasterRef::LibCell(buf),
        )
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
        let out = scoped(&mut c, &reg, "critical", "slack").unwrap();
        let out2 = scoped(&mut c, &reg, "noncritical", "slack").unwrap();
        (out.to_string(), out2.to_string(), insts(&c), gates(&c))
    };
    let first = craft_kernel::pool(1).unwrap().install(run);
    for threads in [8, 16] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads} threads"
        );
    }
}

/// A leaf (the chain of `chain_design` on `a`, a flop `q` and the output `y`) instantiated
/// twice in `top`: `u0` on `a`, `u1` on `b`, with `y0`, `y1` and the flops out.
pub(crate) fn shared_design() -> BitIr {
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

fn multi_notes(c: &mut Ctx) -> Vec<Diagnostic> {
    emitted(c)
        .into_iter()
        .filter(|d| d.message.contains("map.multi_output"))
        .collect()
}

#[test]
fn a_scoped_map_with_the_default_multi_output_says_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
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
    c.db.undo().unwrap();
    knob(&mut c, "map.multi_output", KnobValue::Str("off".into()));
    call(&reg, &mut c).unwrap();
    assert_eq!(multi_notes(&mut c).len(), 0);
}

// ---- the removed gain mapper ---------------------------------------------------------------

fn resolved(reg: &Registry, knobs: &str) -> Result<(), Diagnostic> {
    let text = format!(
        "[[step]]\npath = \"map\"\ncommand = \"synthesize\"\nparams = {{ from = \"map\", to = \"map\" }}\n\n[knobs]\n{knobs}\n"
    );
    let flow = sc_app::flow::Flow::parse(&text, "f.toml", reg)?;
    sc_app::resolve::resolve(reg, &flow, &[]).map(|_| ())
}

#[test]
fn a_flow_that_still_sets_a_removed_knob_is_refused() {
    let reg = registry();
    for name in [
        "map.global_gain",
        "map.cost_model",
        "datapath.default_adder",
    ] {
        let e = resolved(&reg, &format!("\"{name}\" = 2.0")).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0201", "{name}");
        assert!(e.message.contains(name), "{}", e.message);
    }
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

/// Runs the stage `map` as step `map` under the phase layer and returns the `(path, calls)` of the
/// phases it recorded, in first-open order.
fn map_phases(reg: &Registry, c: &mut Ctx) -> Vec<(String, u64)> {
    map_phases_with(reg, c, |reg, c| {
        call(reg, c).unwrap();
    })
}

/// Like [`map_phases`], with `run` as the body that runs under the step span.
fn map_phases_with(
    reg: &Registry,
    c: &mut Ctx,
    run: impl FnOnce(&Registry, &mut Ctx),
) -> Vec<(String, u64)> {
    use sc_app::phases::{PhaseLayer, Recorder};
    use tracing_subscriber::layer::SubscriberExt as _;
    let meta = reg.command("synthesize").unwrap().meta();
    c.env.step = "map".into();
    let rec = Recorder::new(None);
    rec.start();
    let sub = tracing_subscriber::registry().with(PhaseLayer::new(Arc::clone(&rec)));
    tracing::subscriber::with_default(sub, || {
        // The handle is made under the recording subscriber: its spans belong to it.
        c.env.live = craft_api::live::Live::for_step(
            0,
            "map".into(),
            "synth.map",
            meta.phases,
            meta.optional_phases,
            meta.progress,
        );
        let _s = c.env.live.step_span().entered();
        run(reg, c);
    });
    rec.finish()
        .phases
        .into_iter()
        .map(|p| (p.path, p.calls))
        .collect()
}

#[test]
fn a_scoped_map_opens_only_declared_phases_and_times_its_bounds() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    knob(&mut c, "map.critical_slack", KnobValue::Float(1e9));
    // A phase missing from the meta panics in a debug build.
    let rows = map_phases_with(&reg, &mut c, |reg, c| {
        let out = scoped(c, reg, "critical", "slack").unwrap();
        assert!(out["scope"]["replaced"].as_u64().unwrap() > 0, "{out}");
    });
    assert!(
        rows.iter().any(|(p, n)| p.ends_with("bounds") && *n > 0),
        "{rows:?}"
    );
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
        let path = format!("stage_map/map/{name}");
        let found = rows.iter().find(|(p, _)| *p == path);
        assert_eq!(found.map(|r| r.1), Some(1), "{path}: {rows:?}");
    }
    // The stage opens its own phase once, and the phase of the pass is inside it.
    for path in ["stage_map", "stage_map/map"] {
        let found = rows.iter().find(|(p, _)| *p == path);
        assert_eq!(found.map(|r| r.1), Some(1), "{path}: {rows:?}");
    }
    // One module: its covers are not merged under one phase of the step.
    assert!(
        rows.iter().all(|(p, _)| p != "stage_map/map/modules"),
        "{rows:?}"
    );
}

#[test]
fn several_modules_report_the_stages_and_not_the_phases_inside_their_tasks() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(two_roots()));
    knob(&mut c, "run.self_check", KnobValue::Bool(false));
    let rows = map_phases(&reg, &mut c);
    let paths: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
    // Module tasks run on pool threads at the same time. A phase opened inside one would be
    // keyed under the step and its wall time would span the gaps between the tasks, so the
    // covers of all modules are one phase, `modules`.
    for stage in [
        "stage_map",
        "stage_map/map/flops",
        "stage_map/map/modules",
        "stage_map/map/write",
    ] {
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
        .insert("run.self_check".to_owned(), KnobValue::Bool(false));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "map", "synthesize", &log);
    call(&reg, &mut c).unwrap();
    let mut units = log.units();
    units.sort();
    let of = |key: &str| ("modules".to_owned(), key.to_owned());
    assert_eq!(units, [of("alpha"), of("beta")]);
}

#[test]
fn a_flow_that_sets_a_removed_delay_map_knob_is_refused() {
    let reg = registry();
    for (knob, value) in [
        ("map.load_rounds", "1"),
        ("map.timer_rounds", "1"),
        ("map.objective", "\"delay\""),
    ] {
        assert!(reg.knob(knob).is_none(), "{knob} is still registered");
        let e = resolved(&reg, &format!("\"{knob}\" = {value}")).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0201", "{knob}");
        assert!(e.message.contains(knob), "{}", e.message);
    }
}

#[test]
fn the_delay_map_codes_are_gone() {
    let have: Vec<&str> = sc_synth::codes::CODES
        .iter()
        .map(|c| c.code.as_str())
        .collect();
    for gone in ["SYN0410", "SYN0412", "SYN0424", "SYN0425"] {
        assert!(!have.contains(&gone), "{gone} is still registered");
    }
}

/// The notes of the code `code` that the last command emitted.
fn notes_of(c: &mut Ctx, code: &str) -> Vec<Diagnostic> {
    emitted(c)
        .into_iter()
        .filter(|d| d.code().as_str() == code)
        .collect()
}

#[test]
fn a_wns_range_map_without_a_given_range_says_the_registered_range_applies() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    scoped(&mut c, &reg, "critical", "wns_range").unwrap();
    let all = emitted(&mut c);
    assert!(
        all.iter().all(|d| d.code().as_str() != "SYN0461"),
        "{all:?}"
    );
    let notes: Vec<_> = all
        .iter()
        .filter(|d| d.code().as_str() == "SYN0465")
        .collect();
    assert_eq!(notes.len(), 1, "{all:?}");
    let m = &notes[0].message;
    assert!(
        m.contains("no measured timer error for the model `")
            && m.contains(
                "the registered `map.critical_range` of 0.03 times the delay of the worst path"
            ),
        "{m}"
    );
}

#[test]
fn a_given_critical_range_reaches_the_note_even_at_its_default_value() {
    for value in [0.5, 0.03] {
        let reg = registry();
        let mut c = timed_ctx(&reg, 10);
        call(&reg, &mut c).unwrap();
        let _ = emitted(&mut c);
        knob(&mut c, "map.critical_range", KnobValue::Float(value));
        c.env.knobs.mark_given("map.critical_range");
        scoped(&mut c, &reg, "critical", "wns_range").unwrap();
        let all = emitted(&mut c);
        assert!(
            all.iter().all(|d| d.code().as_str() != "SYN0465"),
            "{all:?}"
        );
        let notes: Vec<_> = all
            .iter()
            .filter(|d| d.code().as_str() == "SYN0461")
            .collect();
        assert_eq!(notes.len(), 1, "{value}: {all:?}");
        let m = &notes[0].message;
        assert!(
            m.contains(&format!(
                "`map.critical_range` is given as {value}: the epsilon of `map.critical = wns_range` is "
            )) && m.contains(&format!("{value} times the delay of the worst path"))
                && !m.contains("measured timer error of"),
            "{m}"
        );
    }
}

#[test]
fn a_met_worst_slack_has_no_epsilon_and_no_note_about_it() {
    let reg = registry();
    for given in [false, true] {
        let mut c = timed_ctx(&reg, 1_000_000);
        call(&reg, &mut c).unwrap();
        let _ = emitted(&mut c);
        if given {
            c.env.knobs.mark_given("map.critical_range");
        }
        scoped(&mut c, &reg, "critical", "wns_range").unwrap();
        for code in ["SYN0461", "SYN0465"] {
            let n = notes_of(&mut c, code);
            assert!(n.is_empty(), "given {given}: {n:?}");
        }
    }
}

#[test]
fn the_default_selector_is_wns_range() {
    let reg = registry();
    assert_eq!(
        reg.knob("map.critical").unwrap().default,
        KnobValue::Str("wns_range".into())
    );
}

/// A context with `bit`, the library and the constraints `sdc`.
pub(crate) fn sdc_ctx(reg: &Registry, bit: BitIr, sdc: &str) -> Ctx {
    let mut c = ctx(reg, true, Some(bit));
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
    c
}

/// The M1 delay of one `cell` arc as the region model prices it, in fs, at `load_ff`.
fn m1_arc(c: &Ctx, cell: &str, from: u16, to: Option<u16>, load_ff: f64) -> i64 {
    use sc_synth::MatchDelay;
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let lib = sc_synth::MatchLib::new(libs, &sc_synth::DontUse::default()).unwrap();
    let model = sc_synth::CellLine::gain(libs, &lib, &sc_timing::TimingKnobs::default());
    let id = libs.cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap();
    let d = match to {
        Some(t) => model.arc_delay(id, from, t, load_ff),
        None => model.pin_delay(id, from, load_ff),
    };
    d.unwrap() + model.fanout_delay(load_ff, id)
}

/// The worst slack of the M1 timer view of the committed design, in ps.
fn m1_wns(c: &Ctx) -> f64 {
    let mut p_t = sc_timing::Timing::new(&c.db, &c.env).unwrap();
    let p = p_t.gain(&c.db, &c.env).unwrap();
    p.figures().unwrap().wns_ps.unwrap()
}

const AREA_SDC: &str = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 250 [get_ports clk]\nset_input_delay 0 -clock clk [get_ports {a b}]\nset_output_delay 0 -clock clk [get_ports o]\nset_load 5 [get_ports o]\n";

/// `c = a & b` and `s = a ^ b`, both outputs: one half adder.
#[allow(clippy::many_single_char_names, reason = "test; short names")]
pub(crate) fn ha_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.and(m, a, b, None).unwrap();
    let s = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    ir
}

const HA_SDC: &str = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 250 -waveform {0 125} [get_ports a]\nset_input_delay 0 -clock clk [get_ports {a b}]\nset_output_delay 0 -clock clk [get_ports {c s}]\nset_load 5 [get_ports s]\nset_load 40 [get_ports c]\n";

#[test]
fn the_critical_remap_keeps_a_half_adder_when_the_split_is_not_faster() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, ha_design(), HA_SDC);
    // The fixture: the sum output has 5 fF and the carry output 40 fF. By the model the cover
    // reads, the half adder is then not slower than the split on either output: SUM 349.8 ps
    // against the xor2 352.6 ps (no fanout term at 5 fF), COUT 250 + 135 ps against the and2
    // 179 + 270 ps (the and2 needs two buffer stages for 40 fF, the half adder one). Pins:
    // ha A 0, B 1, COUT 2, SUM 3.
    let arc = |cell: &str, to: u16, l: f64| {
        m1_arc(&c, cell, 0, Some(to), l).max(m1_arc(&c, cell, 1, Some(to), l))
    };
    let pin = |cell: &str, l: f64| m1_arc(&c, cell, 0, None, l).max(m1_arc(&c, cell, 1, None, l));
    assert!(
        arc("ha_1", 3, 5.0) <= pin("xor2_1", 5.0),
        "sum precondition"
    );
    assert!(
        arc("ha_1", 2, 40.0) <= pin("and2_1", 40.0),
        "carry precondition"
    );
    call(&reg, &mut c).unwrap();
    assert!(m1_wns(&c) < 0.0, "the output misses");
    let before = insts(&c);
    let out = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
    assert_eq!(out["scope"]["unchanged"], 1, "{out}");
    assert_eq!(out["scope"]["replaced"], 0, "{out}");
    assert_eq!(insts(&c), before);
}

/// The half adder with `map.multi_output_critical` and a light carry output, so the sum is the
/// worst path. The half adder of the library has three drives, so the rule leaves it to the
/// cover, which keeps it. With the other drives unusable it is a cell of one drive inside the
/// critical range of the round: the sum is then the output of a cell of one output. With the
/// switch off the half adder of one drive drives both outputs.
#[test]
fn the_critical_remap_takes_the_sum_off_a_half_adder_of_one_drive_inside_the_critical_range() {
    let reg = registry();
    let sdc = HA_SDC.replace("set_load 40 [get_ports c]", "set_load 2 [get_ports c]");
    assert_ne!(sdc, HA_SDC);
    let cells = |c: &Ctx, name: &str| insts(c).into_iter().filter(|i| i.2.contains(name)).count();
    for (rule, one_drive, split) in [(true, false, 0), (false, true, 0), (true, true, 1)] {
        let mut c = sdc_ctx(&reg, ha_design(), &sdc);
        if one_drive {
            let other = ["sky130_fd_sc_hd__ha_2", "sky130_fd_sc_hd__ha_4"];
            knob(
                &mut c,
                "synth.dont_use",
                KnobValue::List(other.map(str::to_owned).to_vec()),
            );
        }
        call(&reg, &mut c).unwrap();
        assert_eq!(cells(&c, "__ha_"), 1, "the area map made a half adder");
        assert!(m1_wns(&c) < 0.0, "the output misses");
        knob(&mut c, "map.multi_output_critical", KnobValue::Bool(rule));
        let out = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
        assert_eq!(
            cells(&c, "__xor2_"),
            split,
            "rule {rule}, one drive {one_drive}: {out}"
        );
    }
}

/// `c = a & b`, `s = a ^ b` (a half adder) and `y` the AND of `c` with four more inputs.
#[allow(clippy::many_single_char_names, reason = "test; short names")]
pub(crate) fn split_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let d: Vec<_> = (0..4).map(|i| ir.add_input(m, "d", i).unwrap()).collect();
    let carry = ir.and(m, a, b, None).unwrap();
    let sum = ir.xor(m, a, b, None).unwrap();
    let mut y = carry;
    for x in d {
        y = ir.and(m, y, x, None).unwrap();
    }
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "s", 0, sum).unwrap();
    ir.add_output(m, "c", 0, carry).unwrap();
    ir
}

const SPLIT_SDC: &str = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 500 -waveform {0 250} [get_ports d*]\nset_input_delay 0 -clock clk [get_ports {a b d*}]\nset_output_delay 0 -clock clk [get_ports {y s c}]\nset_load 2 [get_ports {y s c}]\n";

/// The constraint file of `split_design` for a clock `period` in ps. The carry port `c` has a
/// heavy load, so the carry path through the half adder is the slow one.
fn split_sdc(period: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {period} -waveform {{0 {}}} [get_ports d*]\nset_input_delay 0 -clock clk [get_ports {{a b d*}}]\nset_output_delay 0 -clock clk [get_ports {{y s c}}]\nset_load 2 [get_ports {{y s}}]\nset_load 40 [get_ports c]\n",
        period / 2
    )
}

/// How far below the delay of the area map of `split_design` the clock of the tests that need the
/// carry path critical is set.
const SPLIT_MARGIN_PS: f64 = 70.0;

/// The period that makes the carry path of the area map of `split_design` miss by
/// [`SPLIT_MARGIN_PS`]: the delay of that path, read from a run at a loose clock (the worst
/// slack there is the path delay less the period), less the margin. It follows the cover: a
/// change of the area map that makes the path faster moves the period with it, so the path stays
/// critical by its required time and not by its shape.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a period of a few hundred ps, checked above the margin"
)]
pub(crate) fn split_critical_period() -> u32 {
    const LOOSE: u32 = 350;
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_design(), &split_sdc(LOOSE));
    call(&reg, &mut c).unwrap();
    let delay = f64::from(LOOSE) - m1_wns(&c);
    assert!(delay > SPLIT_MARGIN_PS, "the path delay {delay} ps");
    (delay - SPLIT_MARGIN_PS).round() as u32
}

/// The carry path misses, and the critical remap recovers it. The area map covers the carry with
/// the cells that make the path fast, so the remap needs no split of the half adder: it covers
/// the logic behind the carry again and keeps the half adder.
#[test]
fn the_critical_remap_recovers_a_missed_carry_path_and_keeps_the_half_adder() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_design(), &split_sdc(split_critical_period()));
    // The carry arc of the half adder is slower than the and2 beside it (by the model the cover
    // reads, at a load of one and2 pin), and the sum output has slack, so the cover takes the
    // split for the critical carry.
    let ha = m1_arc(&c, "ha_1", 0, Some(2), 1.5).max(m1_arc(&c, "ha_1", 1, Some(2), 1.5));
    let and = m1_arc(&c, "and2_1", 0, None, 1.5).max(m1_arc(&c, "and2_1", 1, None, 1.5));
    assert!(and < ha, "precondition: and2 {and} fs, ha {ha} fs");
    call(&reg, &mut c).unwrap();
    let ha_cells = |c: &Ctx| {
        insts(c)
            .into_iter()
            .filter(|i| i.2.ends_with("__ha_1"))
            .count()
    };
    assert_eq!(ha_cells(&c), 1, "the area map made a half adder");
    let wns0 = m1_wns(&c);
    assert!(wns0 < 0.0, "the carry path misses: {wns0} ps");
    let out = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
    assert!(out["scope"]["replaced"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["scope"]["multi_output_replaced"], 0, "{out}");
    assert_eq!(ha_cells(&c), 1, "the half adder stays");
    assert!(m1_wns(&c) > wns0, "the carry path is faster");
}

/// A 16-bit ripple adder: `s<i> = a<i> ^ b<i> ^ c<i>`, `c<i+1> = maj(a<i>, b<i>, c<i>)`, the
/// carry out `c16`.
pub(crate) fn ripple_design() -> BitIr {
    ripple_build(false)
}

/// [`ripple_design`] and, apart from it, a half adder `hc`, `hs` on the inputs `ha_a`, `ha_b`.
pub(crate) fn ripple_and_ha() -> BitIr {
    ripple_build(true)
}

fn ripple_build(with_ha: bool) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut carry = ir.add_input(m, "ci", 0).unwrap();
    let ins: Vec<_> = (0..16)
        .map(|i| {
            (
                ir.add_input(m, &format!("a{i}"), 0).unwrap(),
                ir.add_input(m, &format!("b{i}"), 0).unwrap(),
            )
        })
        .collect();
    let ha = with_ha.then(|| {
        (
            ir.add_input(m, "ha_a", 0).unwrap(),
            ir.add_input(m, "ha_b", 0).unwrap(),
        )
    });
    let mut sums = Vec::new();
    for (a, b) in ins {
        let p = ir.xor(m, a, b, None).unwrap();
        sums.push(ir.xor(m, p, carry, None).unwrap());
        let g = ir.and(m, a, b, None).unwrap();
        let t = ir.and(m, p, carry, None).unwrap();
        carry = ir.and(m, g.not(), t.not(), None).unwrap().not();
    }
    for (i, s) in sums.into_iter().enumerate() {
        ir.add_output(m, &format!("s{i}"), 0, s).unwrap();
    }
    ir.add_output(m, "c16", 0, carry).unwrap();
    if let Some((a, b)) = ha {
        let c = ir.and(m, a, b, None).unwrap();
        let s = ir.xor(m, a, b, None).unwrap();
        ir.add_output(m, "hc", 0, c).unwrap();
        ir.add_output(m, "hs", 0, s).unwrap();
    }
    ir
}

const RIPPLE_SDC: &str = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 300 -waveform {0 150} [get_ports ci]\nset_input_delay 0 -clock clk [get_ports {ci a* b*}]\nset_output_delay 0 -clock clk [get_ports {s* c16}]\nset_load 2 [get_ports {s* c16}]\n";

#[test]
fn on_a_16_bit_chain_the_remap_lowers_the_carry_arrival() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, ripple_design(), RIPPLE_SDC);
    call(&reg, &mut c).unwrap();
    let wns0 = m1_wns(&c);
    let out = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
    assert!(
        out["scope"]["multi_output_replaced"].as_u64().unwrap() > 0,
        "{out}"
    );
    assert!(m1_wns(&c) > wns0, "the carry out is earlier");
}

#[test]
fn a_region_cover_with_groups_passes_check_region() {
    // The remap of the 16-bit chain runs with the self-check on (the default): every region is
    // read again and compared with the one before it (`SYN0429` otherwise).
    let reg = registry();
    let mut c = sdc_ctx(&reg, ripple_design(), RIPPLE_SDC);
    call(&reg, &mut c).unwrap();
    let out = scoped(&mut c, &reg, "critical", "wns_range").unwrap();
    assert!(out["scope"]["regions"].as_u64().unwrap() >= 1, "{out}");
}

#[test]
fn a_region_whose_new_cover_equals_its_cells_is_not_spliced() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, split_design(), SPLIT_SDC);
    call(&reg, &mut c).unwrap();
    scoped(&mut c, &reg, "critical", "percent_cells:100").unwrap();
    let netlist = insts(&c);
    let epoch = c.db.snapshot().epoch;
    let out = scoped(&mut c, &reg, "critical", "percent_cells:100").unwrap();
    let s = &out["scope"];
    assert!(s["regions"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(s["unchanged"], s["regions"], "{out}");
    assert_eq!(s["replaced"], 0, "{out}");
    assert_eq!(insts(&c), netlist);
    assert_eq!(c.db.snapshot().epoch, epoch);
}

#[test]
fn the_area_remap_leaves_cells_with_two_outputs() {
    let reg = registry();
    let mut c = sdc_ctx(&reg, design(), AREA_SDC);
    call(&reg, &mut c).unwrap();
    let before = insts(&c);
    // The netlist has a half adder, a cell with two outputs, for the remap to leave.
    assert!(before.iter().any(|i| i.2.ends_with("__ha_1")), "{before:?}");
    // Nothing is critical, so the area remap takes every gate that is not a two-output cell.
    scoped(&mut c, &reg, "noncritical", "percent_cells:0").unwrap();
    assert_eq!(insts(&c), before);
}

// ---- the arithmetic mark ----------------------------------------------------------------------

/// `o = (a & b) & c`, the gates in the region 0 of the design, and the signal `t = a & b` as the
/// role `Sum(0)` of an adder record when `marked`. Without the role a 3-input AND absorbs `t`.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c are inputs, t and o gates, m the module"
)]
fn chain_in_region(marked: bool) -> (Ctx, craft_bit::Lit) {
    chain_in_region_as(marked, craft_db::ArithKind::Add)
}

/// The net of the signal `t` in the phase the map made it, and whether it is the complement.
fn role_net(m: &sc_synth::ModuleNets, t: craft_bit::Lit) -> Option<(craft_core::id::NetId, bool)> {
    m.net(t)
        .map(|n| (n, false))
        .or_else(|| m.net(t.not()).map(|n| (n, true)))
}

/// `chain_in_region` with the region of the kind `kind`: an adder has the roles `A(0)` and
/// `Sum(0)`, a sum region the role `Sum(0)`, the read of a memory the roles `Row(0, 0)` and
/// `RData(0)`.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c are inputs, t and o gates, m the module"
)]
fn chain_in_region_as(marked: bool, kind: craft_db::ArithKind) -> (Ctx, craft_bit::Lit) {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let r0 = craft_core::id::DpRegionId::new(0);
    let t = ir.and(m, a, b, Some(r0)).unwrap();
    let o = ir.and(m, t, c, Some(r0)).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    if marked {
        let roles = if kind == craft_db::ArithKind::ArrayRead {
            vec![
                (craft_db::Role::Row(0, 0), a),
                (craft_db::Role::RData(0), t),
            ]
        } else if kind == craft_db::ArithKind::Sum {
            vec![(craft_db::Role::Sum(0), t)]
        } else {
            vec![(craft_db::Role::A(0), a), (craft_db::Role::Sum(0), t)]
        };
        ir.set_arith_ports(m, r0, roles);
    }
    (region_ctx(&reg, ir, kind), t)
}

/// A session that holds `ir` and one region record of the kind `kind`, with the self-checks on.
fn region_ctx(reg: &Registry, ir: BitIr, kind: craft_db::ArithKind) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut tx = c.db.begin();
    tx.set_libs(sky130().clone()).unwrap();
    let rec = craft_db::ArithRecord {
        kind,
        width: 1,
        parent: None,
        arch: 0,
    };
    tx.add_dp_region_with("add", rec);
    tx.set_extension(Arc::new(ir)).unwrap();
    let _ = tx.commit("setup");
    c
}

#[test]
fn the_data_net_of_an_array_read_survives_the_mapping_and_the_ports_name_it() {
    let reg = registry();
    // The mapping compares the netlist with the Bit IR, so a cover that keeps the role net
    // is the circuit.
    let (mut c, t) = chain_in_region_as(true, craft_db::ArithKind::ArrayRead);
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    // The role asks for a net in either phase: the cheaper one, the port says which.
    let (net_t, inverted) = role_net(&table.modules[0], t).expect("the data bit has a net");
    let r0 = craft_core::id::DpRegionId::new(0);
    let ports = snap.design.dp_regions.ports(r0);
    let roles: Vec<craft_db::Role> = ports.iter().map(|p| p.0).collect();
    assert_eq!(
        roles,
        vec![craft_db::Role::Row(0, 0), craft_db::Role::RData(0)]
    );
    assert_eq!((ports[1].1, ports[1].2), (Some(net_t), inverted));
    // The record keeps its kind and the row select (an input) has its net too.
    assert_eq!(
        snap.design.dp_regions.record(r0).map(|r| r.kind),
        Some(craft_db::ArithKind::ArrayRead)
    );
    assert!(ports[0].1.is_some());
    assert!(snap.design.nets.is_alive(net_t));
    // The array is not left out of the mapping: its gates are cells of the region.
    let tagged = (0..snap.design.insts.len())
        .filter(|&i| {
            snap.design
                .insts
                .dp_region_of(craft_core::id::InstId::new(i))
                == Some(r0)
        })
        .count();
    assert!(tagged >= 2, "{tagged}");
}

#[test]
fn a_role_net_is_never_absorbed_into_a_cell_and_the_ports_name_it() {
    let reg = registry();
    let (mut c, t) = chain_in_region(true);
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    // The role asks for a net in either phase: the cheaper one, the port says which.
    let (net_t, inverted) = role_net(&table.modules[0], t).expect("the role signal has a net");
    let r0 = craft_core::id::DpRegionId::new(0);
    let ports = snap.design.dp_regions.ports(r0);
    let roles: Vec<craft_db::Role> = ports.iter().map(|p| p.0).collect();
    assert_eq!(roles, vec![craft_db::Role::A(0), craft_db::Role::Sum(0)]);
    assert_eq!((ports[1].1, ports[1].2), (Some(net_t), inverted));
    assert!(snap.design.nets.is_alive(net_t));
    // The cells of the region carry its tag.
    let tagged = (0..snap.design.insts.len())
        .filter(|&i| {
            snap.design
                .insts
                .dp_region_of(craft_core::id::InstId::new(i))
                == Some(r0)
        })
        .count();
    assert!(tagged >= 2, "{tagged}");
    // The comparison with the Bit IR passed, so the netlist is the circuit.
    // Without the role the same circuit maps to fewer cells: nothing forces `t`.
    let (mut plain, t2) = chain_in_region(false);
    call(&reg, &mut plain).unwrap();
    let snap2 = plain.db.snapshot();
    let table2 = snap2
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    let cells = |s: &craft_db::Design| {
        (0..s.insts.len())
            .filter(|&i| s.insts.is_alive(craft_core::id::InstId::new(i)))
            .count()
    };
    assert!(
        role_net(&table2.modules[0], t2).is_none() || cells(&snap2.design) < cells(&snap.design),
        "the role costs a cell or the plain map kept the net anyway"
    );
}

/// A tree and its final adder: `t = a & b` in the `Sum` region 0, `o = t & c` in the `Add` region 1
/// that has region 0 as its parent. The roles: `Sum(0)` on `o` for both, `A(0)` on `t` for the
/// adder and `FuseA(0, 0)` on `a` for the sum region (one addend). Returns the session and `t`.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c are inputs, t and o gates, m the module"
)]
fn sum_over_add_ctx() -> (Ctx, craft_bit::Lit) {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let (r0, r1) = (
        craft_core::id::DpRegionId::new(0),
        craft_core::id::DpRegionId::new(1),
    );
    let t = ir.and(m, a, b, Some(r0)).unwrap();
    let o = ir.and(m, t, c, Some(r1)).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    ir.set_arith_ports(
        m,
        r0,
        vec![
            (craft_db::Role::FuseA(0, 0), a),
            (craft_db::Role::Sum(0), o),
        ],
    );
    ir.set_arith_ports(
        m,
        r1,
        vec![(craft_db::Role::A(0), t), (craft_db::Role::Sum(0), o)],
    );
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut tx = c.db.begin();
    tx.set_libs(sky130().clone()).unwrap();
    let rec = |kind, parent| craft_db::ArithRecord {
        kind,
        width: 1,
        parent,
        arch: 0,
    };
    let s = tx.add_dp_region_with("top.sum0", rec(craft_db::ArithKind::Sum, None));
    tx.add_dp_region_with("top.add0", rec(craft_db::ArithKind::Add, Some(s)));
    tx.set_dp_addends(
        s,
        vec![craft_db::Addend {
            neg: false,
            product: false,
            ext: craft_db::Ext::None,
            width_a: 1,
            width_b: 0,
            signed_a: false,
            signed_b: false,
            shift: 0,
            constant: false,
        }],
    )
    .unwrap();
    tx.set_extension(Arc::new(ir)).unwrap();
    let _ = tx.commit("setup");
    (c, t)
}

/// The map keeps the tag and the parent link of a sum region and its final adder: the cells carry
/// the tags, the records keep the kind, the parent and the addends, and the role nets of both
/// regions are named in their ports (the netlist equals the circuit, by the check of the map).
/// Mutation: `role_nodes` that skips the roles of a region of the kind `Sum` (or of one with
/// fused roles) lets the cover absorb `t`, which the second assertion of the ports sees.
#[test]
fn the_map_keeps_the_tags_and_the_parent_link_of_a_sum_region_and_its_adder() {
    let reg = registry();
    let (mut c, _) = sum_over_add_ctx();
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let (r0, r1) = (
        craft_core::id::DpRegionId::new(0),
        craft_core::id::DpRegionId::new(1),
    );
    assert_eq!(
        d.dp_regions.record(r0).unwrap().kind,
        craft_db::ArithKind::Sum
    );
    let add = d.dp_regions.record(r1).unwrap();
    assert_eq!((add.kind, add.parent), (craft_db::ArithKind::Add, Some(r0)));
    assert_eq!(d.dp_regions.addends(r0).len(), 1);
    assert_eq!(d.dp_regions.addends(r1).len(), 0);
    let roles = |r| -> Vec<craft_db::Role> { d.dp_regions.ports(r).iter().map(|p| p.0).collect() };
    assert_eq!(
        roles(r0),
        vec![craft_db::Role::Sum(0), craft_db::Role::FuseA(0, 0)]
    );
    assert_eq!(
        roles(r1),
        vec![craft_db::Role::A(0), craft_db::Role::Sum(0)]
    );
    // Both regions name the same net for the sum bit and the adder names the net of `t`.
    let sum = |r| {
        d.dp_regions
            .ports(r)
            .iter()
            .find(|p| p.0 == craft_db::Role::Sum(0))
            .copied()
    };
    assert!(sum(r0).unwrap().1.is_some());
    assert_eq!(sum(r0), sum(r1));
    let a_net = d.dp_regions.ports(r1)[0];
    assert!(a_net.1.is_some_and(|n| d.nets.is_alive(n)));
    for r in [r0, r1] {
        let n = (0..d.insts.len())
            .filter(|&i| d.insts.dp_region_of(craft_core::id::InstId::new(i)) == Some(r))
            .count();
        assert!(n >= 1, "region {r}: {n} cells");
    }
}

/// A `Sum` region alone (the partial products and counters of a multiplier whose adder is
/// elsewhere) keeps its net like an adder does: the role net has a net and the ports name it.
#[test]
fn a_sum_role_net_is_never_absorbed_into_a_cell() {
    let reg = registry();
    let (mut c, t) = chain_in_region_as(true, craft_db::ArithKind::Sum);
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    let (net_t, inverted) = role_net(&table.modules[0], t).expect("the role signal has a net");
    let r0 = craft_core::id::DpRegionId::new(0);
    let ports = snap.design.dp_regions.ports(r0);
    assert_eq!(ports.len(), 1);
    assert_eq!(
        (ports[0].0, ports[0].1, ports[0].2),
        (craft_db::Role::Sum(0), Some(net_t), inverted)
    );
    assert_eq!(
        snap.design.dp_regions.record(r0).map(|r| r.kind),
        Some(craft_db::ArithKind::Sum)
    );
}

/// A 16-bit `a + b` and `a - b` (or only the ones in `kinds`), lowered with or without the marks
/// and mapped by the command.
fn mapped_adders(kinds: &[(&'static str, craft_word::OpKind)], marks: bool) -> Ctx {
    let mut c = lowered_adders(kinds, marks, |_| {});
    call(&registry(), &mut c).unwrap();
    c
}

/// The same, lowered and stored but not mapped yet; `tweak` edits the Bit IR first.
#[allow(clippy::many_single_char_names, clippy::similar_names)]
fn lowered_adders(
    kinds: &[(&'static str, craft_word::OpKind)],
    marks: bool,
    tweak: impl FnOnce(&mut craft_bit::BitIr),
) -> Ctx {
    use craft_word::{OpSpec, ValueId, WordIr};
    let mut w = WordIr::new();
    let m = w.add_module("top").unwrap();
    let val = |w: &WordIr, op: craft_word::OpId| ValueId::new(w.op_results(op).start);
    let input = |w: &mut WordIr, name: &str| {
        let op = w
            .add_op(m, OpSpec::Input { name, width: 16 }, None, None)
            .unwrap();
        val(w, op)
    };
    let a = input(&mut w, "a");
    let b = input(&mut w, "b");
    let mut outs = Vec::new();
    for &(name, kind) in kinds {
        let op = w
            .add_op(
                m,
                OpSpec::Nary {
                    kind,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        outs.push((name, val(&w, op)));
    }
    for (name, v) in outs {
        w.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    let lib = sc_synth::MatchLib::new(sky130(), &sc_synth::DontUse::none()).unwrap();
    let opts = sc_synth::LowerOpts {
        arith_regions: marks.then_some(0),
        ..sc_synth::LowerOpts::default()
    };
    let mut lowered = sc_synth::lower(&w, sky130(), &lib, &opts).unwrap();
    assert_eq!(lowered.regions.len(), if marks { kinds.len() } else { 0 });
    tweak(&mut lowered.bit);
    let reg = registry();
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    t.set_libs(sky130().clone()).unwrap();
    for (name, rec) in &lowered.regions {
        t.add_dp_region_with(name, *rec);
    }
    t.set_extension(Arc::new(lowered.bit)).unwrap();
    let _ = t.commit("setup");
    c
}

#[test]
fn a_role_with_no_net_is_syn0544() {
    // A role on a gate that nothing reads and that is removed: the cover makes no net for it.
    let mut c = lowered_adders(&[("s", craft_word::OpKind::Add)], true, |ir| {
        let m = ir.modules()[0];
        let ins: Vec<_> = ir
            .nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(ir.node_kind(n), craft_bit::NodeKind::Input))
            .map(|n| craft_bit::Lit::new(n, false))
            .collect();
        let g = ir.and(m, ins[0], ins[1], None).unwrap();
        let mut ports = ir
            .arith_ports(m, craft_core::id::DpRegionId::new(0))
            .to_vec();
        ports.push((craft_db::Role::Cout, g));
        ir.set_arith_ports(m, craft_core::id::DpRegionId::new(0), ports);
        ir.kill_node(g.node()).unwrap();
    });
    let e = call(&registry(), &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0546", "{}", e.message);
    assert!(
        e.message.contains("Cout") && e.message.contains("has no net in the netlist"),
        "{}",
        e.message
    );
}

#[test]
fn a_subtract_alone_gets_no_inverter_for_its_marks() {
    // `a - b` is `a + !b + 1`. The operands are primary inputs: a role on `b` must demand the
    // input as it is (the port says it is complemented), not an inverter of it.
    let kinds = [("d", craft_word::OpKind::Sub)];
    let count = |c: &Ctx| {
        let d = c.db.snapshot().design;
        let libs = sky130();
        (0..d.insts.len())
            .filter(|&i| d.insts.is_alive(craft_core::id::InstId::new(i)))
            .filter(|&i| match *d.insts.master.get(i) {
                craft_db::MasterRef::LibCell(l) => libs.master(l).name.contains("inv"),
                craft_db::MasterRef::Module(_) => false,
            })
            .count()
    };
    let hist = |c: &Ctx| {
        let d = c.db.snapshot().design;
        let libs = sky130();
        let mut h = std::collections::BTreeMap::new();
        for i in 0..d.insts.len() {
            if d.insts.is_alive(craft_core::id::InstId::new(i))
                && let craft_db::MasterRef::LibCell(l) = *d.insts.master.get(i)
            {
                *h.entry(libs.master(l).name.clone()).or_insert(0u32) += 1;
            }
        }
        h
    };
    let (cw, cwo) = (mapped_adders(&kinds, true), mapped_adders(&kinds, false));
    let (with, without) = (count(&cw), count(&cwo));
    assert!(
        with <= without + 1,
        "the marks cost {} inverters\n{:?}\n{:?}",
        with.saturating_sub(without),
        hist(&cw),
        hist(&cwo)
    );
}

/// A role on a node whose function is constant (not by structure: `(a & b) & (a & !b)`) has no
/// net after the mapping, because the cover drives it from the constant. The port holds the
/// value; this was `SYN0546` on a region of `cvfpu.full` (the sum bit of a counter tree).
#[test]
fn a_role_on_a_node_that_is_constant_by_function_gets_a_constant_port() {
    let mut c = lowered_adders(&[("s", craft_word::OpKind::Add)], true, |ir| {
        let m = ir.modules()[0];
        let ins: Vec<_> = ir
            .nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(ir.node_kind(n), craft_bit::NodeKind::Input))
            .map(|n| craft_bit::Lit::new(n, false))
            .collect();
        let p = ir.and(m, ins[0], ins[1], None).unwrap();
        let q = ir.and(m, ins[0], ins[1].not(), None).unwrap();
        let zero = ir.and(m, p, q, None).unwrap();
        assert_ne!(zero, craft_bit::Lit::FALSE, "constant by function only");
        let r0 = craft_core::id::DpRegionId::new(0);
        let mut ports = ir.arith_ports(m, r0).to_vec();
        ports.push((craft_db::Role::Cout, zero));
        ir.set_arith_ports(m, r0, ports);
    });
    call(&registry(), &mut c).unwrap();
    let d = c.db.snapshot().design;
    let ports = d.dp_regions.ports(craft_core::id::DpRegionId::new(0));
    let cout = ports
        .iter()
        .find(|p| p.0 == craft_db::Role::Cout)
        .expect("the carry-out is a port");
    assert_eq!((cout.1, cout.2), (None, false), "the constant 0");
}

#[test]
fn map_emits_dp_ports_for_every_live_adder_region() {
    use craft_word::OpKind;
    let c = mapped_adders(&[("s", OpKind::Add), ("d", OpKind::Sub)], true);
    let d = c.db.snapshot().design;
    for k in 0..2 {
        let r = craft_core::id::DpRegionId::new(k);
        assert!(d.dp_regions.is_alive(r));
        let ports = d.dp_regions.ports(r);
        // 16 bits of each operand and of the sum; the carry-in is a constant and has no net.
        let count = |f: fn(&craft_db::Role) -> bool| ports.iter().filter(|p| f(&p.0)).count();
        assert_eq!(count(|x| matches!(x, craft_db::Role::A(_))), 16);
        assert_eq!(count(|x| matches!(x, craft_db::Role::B(_))), 16);
        assert_eq!(count(|x| matches!(x, craft_db::Role::Sum(_))), 16);
        assert!(ports.iter().all(|p| p.1.is_none_or(|n| d.nets.is_alive(n))));
    }
    // The carry-in is a constant: the port holds its value, 0 for the sum and 1 for the
    // difference (`a + !b + 1`).
    let cin = |k: u32| {
        let ports = d.dp_regions.ports(craft_core::id::DpRegionId::new(k));
        let p = ports.iter().find(|p| p.0 == craft_db::Role::Cin).copied();
        p.expect("the carry-in is a port")
    };
    assert_eq!((cin(0).1, cin(0).2), (None, false));
    assert_eq!((cin(1).1, cin(1).2), (None, true));
    // The operand `a` of the sum is read as it is: its port is not complemented.
    let add = d.dp_regions.ports(craft_core::id::DpRegionId::new(0));
    assert!(
        add.iter()
            .filter(|p| matches!(p.0, craft_db::Role::A(_)))
            .all(|p| !p.2),
        "an operand that the adder reads as it is has a plain port"
    );
}

/// The corpus flow maps an inlined body and flattens it again: the macro placer reads the scopes
/// from the `hier` record (`Problem::build` takes it when the record has scopes), so the record that the
/// stage `map` writes from the scope tree of the body must be there after `design.flatten`
/// (nothing to expand) and name the gates of each scope by its path.
#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "the pins of one small design"
)]
fn the_scopes_of_an_inlined_body_reach_the_flatten_and_the_macro_placer() {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 3).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0, 1], &["", "u1", "v"])
        .unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.xor(m, c, d, None).unwrap();
    ir.set_node_origin(x.node(), 1).unwrap();
    ir.set_node_origin(y.node(), 2).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let mut c = ctx(&reg, true, Some(ir));
    call(&reg, &mut c).unwrap();
    crate::synth_check::call(&reg, &mut c, "design.flatten", json!({}))
        .unwrap_or_else(|d| panic!("{d:?}"));
    let snap = c.db.snapshot();
    craft_db::hierarchy::scoped(&snap.design).expect("the macro placer finds a hierarchy record");
    let paths: Vec<&str> = craft_db::TopScopes::of(&snap.design)
        .iter()
        .map(|h| h.path)
        .collect();
    assert_eq!(paths, ["", "u1", "u1/v"]);
    let names: Vec<String> = insts(&c).into_iter().map(|i| i.1).collect();
    assert!(
        names.iter().any(|n| n.starts_with("u1/g"))
            && names.iter().any(|n| n.starts_with("u1/v/g")),
        "{names:?}"
    );
}

/// The markers of `design.block` are in the record before the stage `map` runs (the RTL flow
/// marks a definition by name before the design has a module). The record that the stage
/// writes for the scopes of an inlined body keeps them.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn the_markers_of_design_block_survive_the_record_of_the_scopes() {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 2).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0], &["", "u1"]).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    ir.set_node_origin(x.node(), 1).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    let mut c = ctx(&reg, true, Some(ir));
    let mut t = c.db.begin();
    craft_db::set_block(&mut t, "core").unwrap();
    let _ = t.commit("design.block");
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .expect("the record");
    assert_eq!(craft_db::blocks(rec).collect::<Vec<_>>(), ["core"]);
    assert!(rec.is_block("core"));
    let paths: Vec<&str> = craft_db::TopScopes::of(&snap.design)
        .iter()
        .map(|h| h.path)
        .collect();
    assert_eq!(paths, ["", "u1"], "the scopes are there beside the marker");
}
