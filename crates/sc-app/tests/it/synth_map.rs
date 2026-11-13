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
    assert_eq!(knob("hier.mode"), KnobValue::Str("keep".into()));
    assert_eq!(knob("map.cut_size"), KnobValue::Int(6));
    assert_eq!(knob("map.priority_cuts"), KnobValue::Int(8));
}

#[test]
fn maps_commits_and_undoes() {
    let reg = registry();
    let ir = design();
    let mut c = ctx(&reg, true, Some(ir.clone()));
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
    // escalation that is `SYN0529` and nothing is committed, with it the rounds decide every
    // output.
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
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0529", "{e:?}");
    assert!(
        e.message
            .ends_with("is undecided within the conflict budget; the netlist is not committed; raise `check.escalation_conflicts`"),
        "{}",
        e.message
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 0);
    let mut c = ctx(&reg, true, Some(design_with_chain()));
    budget(&mut c);
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["modules"], 1);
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
    t.add_constraints("t.sdc", cmds).unwrap();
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

/// The gates of the stored literal table: (root literal, instance).
fn gates(c: &Ctx) -> Vec<(u32, u32)> {
    c.db.snapshot()
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets()
        .modules
        .iter()
        .flat_map(|m| m.gates.iter().map(|(l, i)| (l.raw(), i.raw())))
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
fn a_scoped_map_without_an_earlier_map_is_syn0415_and_changes_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 10);
    let before = c.db.snapshot().epoch;
    let err = scoped(&mut c, &reg, "critical", "slack").unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0415");
    assert!(
        err.message.contains("map.scope = critical"),
        "{}",
        err.message
    );
    assert_eq!(c.db.snapshot().epoch, before);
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
    // The map record names every gate of the literal table.
    let snap = c.db.snapshot();
    let rec = snap
        .design
        .ext::<sc_synth::MapRecord>(&sc_synth::MAP_RECORD)
        .unwrap();
    for (_, i) in &after_gates {
        assert!(
            rec.cell(sc_core::id::InstId::new(*i)).is_some(),
            "gate {i} has no record row"
        );
    }
    c.db.undo().unwrap();
    assert_eq!(insts(&c), before_insts, "undo brings the area netlist back");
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
    let out = scoped(&mut c, &reg, "noncritical", "percent_cells:30").unwrap();
    assert!(out["scope"]["excluded"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        insts(&c).contains(&sized),
        "the resized gate {sized:?} was remapped"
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
    t.add_constraints("t.sdc", cmds).unwrap();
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

#[test]
fn a_scoped_map_splices_every_copy_alike_and_reads_back() {
    let reg = registry();
    let mut c = uniquified_ctx(&reg);
    let (leaf, copy) = (module_named(&c, "leaf"), module_named(&c, "leaf_1"));
    let before = module_insts(&c, copy);
    objective(&mut c, "delay");
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    // The self-check is on: the read-back proves `leaf` against the Bit IR and compares the
    // copy with it by structure.
    let out = scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
    assert_eq!(out["scope"]["copies"], 1, "{out}");
    let replaced = out["scope"]["replaced"].as_u64().unwrap();
    assert!(replaced >= 2 && replaced.is_multiple_of(2), "{out}");
    // The copy changed, and it is the same as its origin.
    assert_ne!(module_insts(&c, copy), before);
    assert_eq!(module_insts(&c, copy), module_insts(&c, leaf));
    let snap = c.db.snapshot();
    let d = &snap.design;
    let origins = sc_synth::copy_origins(d);
    assert_eq!(origins.get(&copy.raw()), Some(&leaf));
    let ix = sc_synth::ModIndex::new(d);
    sc_synth::same_structure(d, &ix, &origins, copy, leaf).unwrap();
    // Then the noncritical rest, also into both copies.
    objective(&mut c, "area");
    let out = scoped(&mut c, &reg, "noncritical", "percent_cells:30").unwrap();
    assert_eq!(out["scope"]["copies"], 1, "{out}");
    assert_eq!(module_insts(&c, copy), module_insts(&c, leaf));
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
fn a_copy_changed_apart_is_read_back_on_its_own() {
    let reg = registry();
    let mut c = uniquified_ctx(&reg);
    let copy = module_named(&c, "leaf_1");
    // Swap the two inputs of an XNOR gate of the copy: the same function, another structure.
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let gate = (0..d.insts.len())
        .find(|&i| {
            *d.insts.alive.get(i)
                && *d.insts.parent.get(i) == copy
                && matches!(*d.insts.master.get(i), sc_db::MasterRef::LibCell(l)
                    if libs.master(l).name.starts_with("sky130_fd_sc_hd__xnor2"))
        })
        .map(sc_core::id::InstId::new);
    let Some(gate) = gate else {
        panic!("no xnor2 in the copy: {:?}", module_insts(&c, copy));
    };
    let pins = d.pins_of(gate);
    let net = |p: sc_core::id::PinId| *d.pins.net.get(p.raw());
    let ins: Vec<_> = pins
        .iter()
        .copied()
        .filter(|&p| matches!(c.db.name(*d.pins.port.get(p.raw())), "A" | "B"))
        .collect();
    let (na, nb) = (net(ins[0]), net(ins[1]));
    let mut t = c.db.begin();
    t.connect(ins[0], nb).unwrap();
    t.connect(ins[1], na).unwrap();
    let _ = t.commit("swap");
    let snap = c.db.snapshot();
    let d = &snap.design;
    let origins = sc_synth::copy_origins(d);
    let ix = sc_synth::ModIndex::new(d);
    let why =
        sc_synth::same_structure(d, &ix, &origins, copy, module_named(&c, "leaf")).unwrap_err();
    assert!(why.contains("has other connections"), "{why}");
    // The scoped map still reads back: the copy is proved on its own.
    objective(&mut c, "delay");
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap();
}

#[test]
fn a_wrong_copy_fails_the_read_back() {
    let reg = registry();
    let mut c = uniquified_ctx(&reg);
    let copy = module_named(&c, "leaf_1");
    // Turn an XNOR gate of the copy into a NAND: the copy is wrong, its origin is not.
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let cell = |n: &str| {
        (0..libs.cell_count())
            .map(sc_core::id::LibCellId::new)
            .find(|&l| libs.master(l).name == n)
            .unwrap()
    };
    let (xnor, nand) = (
        cell("sky130_fd_sc_hd__xnor2_1"),
        cell("sky130_fd_sc_hd__nand2_1"),
    );
    let gate = (0..d.insts.len())
        .find(|&i| {
            *d.insts.alive.get(i)
                && *d.insts.parent.get(i) == copy
                && *d.insts.master.get(i) == sc_db::MasterRef::LibCell(xnor)
        })
        .map(sc_core::id::InstId::new)
        .unwrap();
    let mut t = c.db.begin();
    t.set_master(gate, sc_db::MasterRef::LibCell(nand)).unwrap();
    let _ = t.commit("wrong");
    let before = c.db.snapshot().epoch;
    objective(&mut c, "delay");
    knob(&mut c, "map.scope_halo", KnobValue::Int(0));
    let err = scoped(&mut c, &reg, "critical", "percent_cells:30").unwrap_err();
    assert_eq!(err.code().as_str(), "CHK0001", "{}", err.message);
    assert!(
        err.message.starts_with("synth.map: module leaf_1: output"),
        "{}",
        err.message
    );
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn leaves_without_an_arrival_give_a_note() {
    let reg = registry();
    // No input delay: the inputs have no arrival time.
    let mut c = ctx(&reg, true, Some(chain_design()));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 [get_ports clk]\nset_output_delay 0 -clock clk [get_ports y]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", cmds).unwrap();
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
        .filter(|d| d.code().as_str() == "SYN0423")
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
fn multi_output_on_with_a_scoped_map_is_syn0423() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1_000_000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    knob(&mut c, "map.multi_output", KnobValue::Str("on".into()));
    objective(&mut c, "delay");
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    let notes = multi_notes(&mut c);
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].message,
        "`map.multi_output` is on and ignored: `map.scope` is not `all`; the knob acts on the map of the whole design only"
    );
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

// ---- the gain model ------------------------------------------------------------------------

fn gain(c: &mut Ctx, g: Option<f64>) {
    knob(c, "map.cost_model", KnobValue::Str("gain".into()));
    if let Some(g) = g {
        knob(c, "map.global_gain", KnobValue::Float(g));
    }
}

fn codes(c: &mut Ctx) -> Vec<String> {
    emitted(c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

/// The messages of the diagnostics with `code` that the command emitted.
fn messages(c: &mut Ctx, code: &str) -> Vec<String> {
    emitted(c)
        .into_iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message)
        .collect()
}

#[test]
fn the_global_gain_has_no_default() {
    let reg = registry();
    assert_eq!(
        reg.knob("map.global_gain").unwrap().default,
        KnobValue::Unset
    );
    assert_eq!(
        reg.knob("map.cost_model").unwrap().default,
        KnobValue::Str("area".into())
    );
}

#[test]
fn the_gain_model_without_a_global_gain_is_syn0442_and_changes_nothing() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    gain(&mut c, None);
    let before = c.db.snapshot().epoch;
    let err = call(&reg, &mut c).unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0442");
    assert_eq!(
        err.message,
        "map.cost_model = gain needs a value for map.global_gain (Hu's global gain G, swept from 1.6 to 2.5 in the paper); set it in the knob file of the kit or the design"
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(live_modules(&c), 0);
}

#[test]
fn a_gain_map_is_written_and_proved_and_the_area_map_is_the_default() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    let area = call(&reg, &mut c).unwrap();
    c.db.undo().unwrap();
    // Without an earlier netlist the gain map has no times and says so; the self-check of
    // `synth.map` proves the written netlist against the Bit IR.
    gain(&mut c, Some(2.0));
    let out = call(&reg, &mut c).unwrap();
    let seen = codes(&mut c);
    assert!(seen.contains(&"SYN0450".to_owned()), "{seen:?}");
    assert!(
        !seen.contains(&"SYN0005".to_owned()),
        "the check ran: {seen:?}"
    );
    assert_eq!(live_modules(&c), 1);
    assert!(out["gates"].as_u64().unwrap() > 0, "{out}");
    // The area map is the default: another run with the model set back is the first result.
    c.db.undo().unwrap();
    knob(&mut c, "map.cost_model", KnobValue::Str("area".into()));
    assert_eq!(call(&reg, &mut c).unwrap(), area);
}

#[test]
fn a_gain_map_after_a_map_reads_the_times_and_replaces_the_netlist() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    gain(&mut c, Some(2.0));
    let out = call(&reg, &mut c).unwrap();
    let seen = codes(&mut c);
    assert!(!seen.contains(&"SYN0450".to_owned()), "{seen:?}");
    assert_eq!(live_modules(&c), 1);
    assert!(out["gates"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn the_delay_map_scoped_maps_and_multi_output_ignore_the_gain_model_with_their_notes() {
    let reg = registry();
    let mut c = timed_ctx(&reg, 1000);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    gain(&mut c, None);
    objective(&mut c, "delay");
    // The delay map is unchanged: no global gain is asked for, the note says why.
    call(&reg, &mut c).unwrap();
    assert_eq!(
        messages(&mut c, "SYN0451"),
        [
            "`map.cost_model` is `gain` and ignored: `map.objective` is `delay`; the delay map covers with the area-flow engine"
        ]
    );
    // A scoped map runs the area-flow engine too.
    scoped(&mut c, &reg, "critical", "slack").unwrap();
    assert_eq!(
        messages(&mut c, "SYN0451"),
        [
            "`map.cost_model` is `gain` and ignored: `map.scope` is not `all`; the scoped map covers with the area-flow engine"
        ]
    );
    knob(&mut c, "map.scope", KnobValue::Str("all".into()));
    objective(&mut c, "area");
    c.db.undo().unwrap();
    c.db.undo().unwrap();
    gain(&mut c, Some(2.0));
    knob(&mut c, "map.multi_output", KnobValue::Str("on".into()));
    call(&reg, &mut c).unwrap();
    assert_eq!(
        messages(&mut c, "SYN0452"),
        [
            "`map.multi_output` is on and ignored: `map.cost_model` is `gain`; the gain mapper has cells with one output only"
        ]
    );
}

/// `x = a & b` read by 24 gates, each an output: a node with many readers and a tight clock.
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, c are circuit inputs, x and g its signals"
)]
fn fanout_ctx(reg: &Registry, flop: bool) -> Ctx {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut x = ir.and(m, a, b, None).unwrap();
    if flop {
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let spec = DffSpec {
            clk,
            d: x,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        x = ir.dff(m, spec, "q", None).unwrap().1;
    }
    let cs: Vec<_> = (0..24).map(|i| ir.add_input(m, "c", i).unwrap()).collect();
    for (i, c) in cs.iter().enumerate() {
        let g = ir.and(m, x, *c, None).unwrap();
        ir.add_output(m, "y", u32::try_from(i).unwrap(), g).unwrap();
    }
    let mut c = ctx(reg, true, Some(ir));
    let sdc = "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 10 -waveform {0 5}\nset_input_delay 0 -clock clk [get_ports {a b c*}]\nset_output_delay 0 -clock clk [get_ports y*]\nset_load 100 [get_ports y*]\n";
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", cmds).unwrap();
    let _ = t.commit("sdc");
    c
}

#[test]
fn a_gain_map_with_copies_is_followed_by_a_full_delay_map() {
    let reg = registry();
    let mut c = fanout_ctx(&reg, false);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    gain(&mut c, Some(2.0));
    call(&reg, &mut c).unwrap();
    let copies = messages(&mut c, "SYN0441");
    assert!(!copies.is_empty(), "the fixture makes gate copies");
    // The full delay map (no scope) reads the netlist with the copies and replaces it.
    objective(&mut c, "delay");
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(live_modules(&c), 1);
    assert!(out["gates"].as_u64().unwrap() > 0, "{out}");
}

/// An input `a` that feeds 12 gates, each an output with a heavy load; `extra` is added to the
/// SDC. Gives the context and the literal of `a`.
fn weak_input_ctx(reg: &Registry, extra: &str) -> (Ctx, sc_bit::Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let cs: Vec<_> = (0..12).map(|i| ir.add_input(m, "c", i).unwrap()).collect();
    for (i, c) in cs.iter().enumerate() {
        let g = ir.and(m, a, *c, None).unwrap();
        ir.add_output(m, "y", u32::try_from(i).unwrap(), g).unwrap();
    }
    let mut c = ctx(reg, true, Some(ir));
    let sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period 1000 -waveform {{0 500}}\nset_input_delay 0 -clock clk [get_ports {{a c*}}]\nset_output_delay 0 -clock clk [get_ports y*]\nset_load 60 [get_ports y*]\n{extra}"
    );
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("t.sdc", cmds).unwrap();
    let _ = t.commit("sdc");
    (c, a)
}

/// Whether the stored literal table has a signal with several nets or gates, and the gates that
/// are copies.
fn copies_of(c: &Ctx) -> (bool, usize) {
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    let m = &table.modules[0];
    let extra = m.gates.windows(2).filter(|w| w[0].0 == w[1].0).count();
    (m.has_copies(), extra)
}

#[test]
fn the_driving_cell_of_an_input_reaches_the_gain_map_through_the_provider() {
    let reg = registry();
    let run = |extra: &str| {
        let (mut c, _) = weak_input_ctx(&reg, extra);
        call(&reg, &mut c).unwrap();
        let _ = emitted(&mut c);
        gain(&mut c, Some(2.0));
        call(&reg, &mut c).unwrap();
        copies_of(&c)
    };
    // The only difference between the two runs is the driving cell of `a`: a small inverter
    // cannot drive the 12 readers, and the map copies gates; an ideal input needs no copy.
    assert_eq!(run(""), (false, 0));
    let (has, extra) = run("set_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 [get_ports a]\n");
    assert!(has && extra > 0, "{has} {extra}");
}

#[test]
fn a_buffer_tree_on_a_register_output_is_written_and_followed_by_a_full_delay_map() {
    let reg = registry();
    let mut c = fanout_ctx(&reg, true);
    call(&reg, &mut c).unwrap();
    let _ = emitted(&mut c);
    gain(&mut c, Some(2.0));
    call(&reg, &mut c).unwrap();
    let snap = c.db.snapshot();
    let table = snap
        .design
        .ext::<sc_synth::StoredLitNets>(&sc_synth::LIT_NETS)
        .unwrap()
        .lit_nets();
    assert!(
        table.modules[0].has_copies(),
        "the flop output has buffers: its literal has several nets"
    );
    objective(&mut c, "delay");
    let out = call(&reg, &mut c).unwrap();
    assert!(out["gates"].as_u64().unwrap() > 0, "{out}");
}

#[test]
fn a_gain_map_is_the_same_at_any_thread_count() {
    let reg = registry();
    let run = || {
        let mut c = timed_ctx(&reg, 200);
        call(&reg, &mut c).unwrap();
        gain(&mut c, Some(2.0));
        let out = call(&reg, &mut c).unwrap();
        (out.to_string(), insts(&c), gates(&c))
    };
    let first = sc_kernel::pool(1).unwrap().install(run);
    assert_eq!(sc_kernel::pool(8).unwrap().install(run), first);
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
