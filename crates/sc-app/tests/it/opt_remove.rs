//! `opt.remove_buffers` with `scope = "all"` on small sky130 netlists (needs `SC_SKY130_HD`):
//! every plain buffer of the netlist comes out unless it is on a net with a port, marked `Hold`,
//! on the clock network, named by a constraint, or has the Liberty `dont_touch`; the independent
//! check refuses a plan that is mutated past the keep rules; the result is the same at 1 and 8
//! threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::items_after_statements,
    clippy::format_push_string,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test code"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use sc_api::knob::KnobValue;
use sc_core::id::{InstId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::MasterIo;
use sc_db::view::{ViewOpts, view};
use sc_db::{Design, InstOrigin};
use sc_kernel::Ctx;
use sc_opt::Hier;
use sc_opt::codes::REMOVAL_CHECK_ALL;
use sc_opt::remove::{Guard, Named, Scope, verify};
use serde_json::{Value, json};

use super::opt_buffer::{BUF, setup_with};
use super::opt_repair_design::inst;
use super::synth_check::{call, ctx, emitted, registry};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";
const AND: &str = "sky130_fd_sc_hd__and2_1";

/// `a` goes through `d1` and `d2` to two flops; `z` is the output of the first.
fn chain() -> String {
    format!(
        "module top (input clk, input a, output z);\n  wire w1, w2, q1;\n  \
         {BUF} d1 (.A(a), .X(w1));\n  {BUF} d2 (.A(w1), .X(w2));\n  \
         {DFF} f0 (.CLK(clk), .D(w2), .Q(z));\n  {DFF} f1 (.CLK(clk), .D(w2), .Q(q1));\nendmodule\n"
    )
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

fn remove(reg: &sc_app::Registry, c: &mut Ctx, params: Value, threads: usize) -> Value {
    sc_kernel::run_at(threads, || call(reg, c, "opt.remove_buffers", params))
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn alive(d: &Design, name: &str) -> bool {
    use sc_core::names::NameLookup as _;
    (0..d.insts.len())
        .map(InstId::new)
        .any(|i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
}

/// The name of the net on pin `pin` of instance `name`.
fn net_of(d: &Design, name: &str, pin: &str) -> String {
    let i = inst(d, name);
    let p = d
        .pins_of(i)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap();
    let n = d.pins.net.get(p.raw()).unwrap();
    d.name(*d.nets.name.get(n.raw())).to_owned()
}

fn net_id(d: &Design, name: &str, pin: &str) -> NetId {
    let i = inst(d, name);
    let p = d
        .pins_of(i)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == pin)
        .unwrap();
    d.pins.net.get(p.raw()).unwrap()
}

fn messages(c: &mut Ctx) -> Vec<(String, String)> {
    emitted(c)
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// The notes of the removal only: the timer's notes name the temporary folder of the run.
fn opt_notes(m: Vec<(String, String)>) -> Vec<(String, String)> {
    m.into_iter()
        .filter(|(c, _)| c.starts_with("OPT"))
        .collect()
}

#[test]
fn scope_all_removes_a_netlist_buffer_chain_that_scope_marked_keeps() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "");
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(messages(&mut c).iter().any(|(code, _)| code == "OPT0041"));
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 2, "{out}");
    assert_eq!(out["trees"], 1, "{out}");
    assert_eq!(out["moved"], 2, "{out}");
    assert_eq!(out["buffers_by_origin"], json!({"netlist": 2}), "{out}");
    let d = c.db.snapshot().design;
    assert!(!alive(&d, "d1") && !alive(&d, "d2"));
    assert_eq!(net_of(&d, "f0", "D"), "a");
    assert_eq!(net_of(&d, "f1", "D"), "a");
}

#[test]
fn scope_all_keeps_a_port_feedthrough_and_a_hold_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, input b, output z);\n  wire wh, q;\n  \
         {BUF} p (.A(a), .X(z));\n  {BUF} h (.A(b), .X(wh));\n  \
         {DFF} f0 (.CLK(clk), .D(wh), .Q(q));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
    let h = inst(&c.db.snapshot().design, "h");
    let mut t = c.db.begin();
    t.set_inst_origin(h, InstOrigin::Hold).unwrap();
    let _ = t.commit("hold");
    let _ = emitted(&mut c);
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"port": 1}), "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    let m = messages(&mut c);
    assert!(
        m.iter().any(|(code, text)| code == "OPT0095"
            && text.contains("carries a port")
            && text.contains("`p`")),
        "{m:?}"
    );
    let d = c.db.snapshot().design;
    assert!(alive(&d, "h") && alive(&d, "p"));
    assert_eq!(net_of(&d, "f0", "D"), "wh");
}

#[test]
fn scope_all_keeps_a_clock_net_buffer_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire ck, q1;\n  \
         {BUF} cb (.A(clk), .X(ck));\n  {DFF} f0 (.CLK(ck), .D(a), .Q(z));\n  \
         {DFF} f1 (.CLK(ck), .D(a), .Q(q1));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"clock": 1}), "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    let m = messages(&mut c);
    assert!(
        m.iter().any(|(code, text)| code == "OPT0108"
            && text.contains("on the clock network")
            && text.contains("`cb`")),
        "{m:?}"
    );
}

#[test]
fn scope_all_keeps_a_buffer_named_by_a_through_exception_with_its_code() {
    let dir = tempfile::tempdir().unwrap();
    // The base constraints are three lines; the exception is line 4.
    let (reg, mut c) = setup_with(
        dir.path(),
        &chain(),
        50,
        "set_false_path -through [get_pins d2/X]\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    // d1 goes; d2 is named through its output pin and stays, as the leaf of what is left.
    assert_eq!(out["buffers"], 1, "{out}");
    assert_eq!(out["kept"], json!({"constrained": 1}), "{out}");
    let m = messages(&mut c);
    let hit = m.iter().find(|(code, _)| code == "OPT0109").unwrap();
    assert!(hit.1.contains("`set_false_path`"), "{hit:?}");
    assert!(hit.1.contains("line 4"), "{hit:?}");
    assert!(hit.1.contains("`d2`"), "{hit:?}");
    let d = c.db.snapshot().design;
    assert!(!alive(&d, "d1") && alive(&d, "d2"));
    assert_eq!(net_of(&d, "d2", "A"), "a");
    assert_eq!(net_of(&d, "f0", "D"), "w2");
}

#[test]
fn scope_all_keeps_a_buffer_whose_output_net_a_through_exception_names() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &chain(),
        50,
        "set_false_path -through [get_nets w2]\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 1, "{out}");
    let m = messages(&mut c);
    let hit = m.iter().find(|(code, _)| code == "OPT0109").unwrap();
    assert!(
        hit.1.contains("`set_false_path`") && hit.1.contains("line 4"),
        "{hit:?}"
    );
}

#[test]
fn scope_all_keeps_the_tree_of_a_set_dont_touch_buffer_with_its_note() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "set_dont_touch [get_cells d1]\n");
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    let m = messages(&mut c);
    let hit = m.iter().find(|(code, _)| code == "OPT0090").unwrap();
    assert!(hit.1.contains("d1"), "{hit:?}");
    let d = c.db.snapshot().design;
    assert!(alive(&d, "d1") && alive(&d, "d2"));
}

/// The remove family: a buffer with the keep flag (no constraint at all) keeps its tree, with the
/// note, as under `set_dont_touch`; the same chain without the flag is removed.
#[test]
fn scope_all_keeps_the_tree_of_a_kept_buffer_with_its_note() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "");
    super::synth_check::keep(&mut c, &["d1"]);
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    let m = messages(&mut c);
    let hit = m.iter().find(|(code, _)| code == "OPT0090").unwrap();
    assert!(hit.1.contains("d1"), "{hit:?}");
    let d = c.db.snapshot().design;
    assert!(alive(&d, "d1") && alive(&d, "d2"));
    // Without the flag the chain goes.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 2, "{out}");
}

#[test]
fn scope_all_keeps_the_tree_of_a_set_dont_touch_net_and_takes_a_later_false_out() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "set_dont_touch [get_nets w1]\n");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert!(messages(&mut c).iter().any(|(code, _)| code == "OPT0090"));
    // A later `false` unmarks the net, so the chain goes as without the command.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &chain(),
        50,
        "set_dont_touch [get_nets w1]\nset_dont_touch [get_nets w1] false\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 2, "{out}");
    assert!(!messages(&mut c).iter().any(|(code, _)| code == "OPT0090"));
}

#[test]
fn scope_all_keeps_a_liberty_dont_touch_buffer() {
    let dir = tempfile::tempdir().unwrap();
    // The library as the other tests have it, with the Liberty flag on `buf_1`.
    let mut set = super::synth_check::sky130().clone();
    let mut lib = (*set.libs[0].library).clone();
    let m = lib.masters.iter_mut().find(|m| m.name == BUF).unwrap();
    m.io = Some(MasterIo {
        dont_touch: true,
        ..MasterIo::default()
    });
    set.libs[0].library = Arc::new(lib);
    set.libs[0].digest = [7; 32];
    let reg = registry();
    let mut c = ctx(&reg, None, false);
    let mut t = c.db.begin();
    t.set_libs(set).unwrap();
    let _ = t.commit("libs");
    let (v, s) = (dir.path().join("d.v"), dir.path().join("d.sdc"));
    std::fs::write(&v, chain()).unwrap();
    std::fs::write(
        &s,
        "create_clock -name clk -period 10 [get_ports clk]\nset_input_delay 1 -clock clk [get_ports a]\n",
    )
    .unwrap();
    for (k, val) in [
        ("hier.mode", KnobValue::Str("shared".into())),
        ("synth.wire.site", KnobValue::List(vec!["unithd".into()])),
    ] {
        knob(&mut c, k, val);
    }
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "uniquify", json!({})).unwrap();
    let _ = emitted(&mut c);
    let epoch = c.db.snapshot().epoch;
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(alive(&c.db.snapshot().design, "d1"));
}

fn and_design() -> String {
    format!(
        "module top (input clk, input a, input b, output z);\n  wire w, ck, q;\n  \
         {AND} g (.A(a), .B(b), .X(w));\n  {BUF} cb (.A(clk), .X(ck));\n  \
         {DFF} f0 (.CLK(ck), .D(w), .Q(z));\n  {DFF} f1 (.CLK(ck), .D(a), .Q(q));\nendmodule\n"
    )
}

#[test]
fn the_check_rejects_a_deleted_and_gate_under_scope_all() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, mut c) = setup_with(dir.path(), &and_design(), 50, "");
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let hier = Hier::new(&snap.design, libs).unwrap();
    let g = inst(&snap.design, "g");
    let epoch = snap.epoch;
    let guard = Guard::default();
    let mut txn = c.db.begin();
    txn.delete_inst(g).unwrap();
    let e = verify(&hier, &txn, Scope::All(&guard)).unwrap_err();
    assert_eq!(e.code(), &REMOVAL_CHECK_ALL);
    assert!(
        e.message.contains("self-check (b)") && e.message.contains("no buffer by function"),
        "{}",
        e.message
    );
    assert_eq!(e.payload["check"], "b");
    drop(txn);
    assert_eq!(c.db.snapshot().epoch, epoch);
}

#[test]
fn the_check_rejects_a_deleted_clock_buffer_under_scope_all() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, mut c) = setup_with(dir.path(), &and_design(), 50, "");
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let hier = Hier::new(d, libs).unwrap();
    let cb = inst(d, "cb");
    let (clk, ck) = (net_id(d, "cb", "A"), net_id(d, "cb", "X"));
    // The plan is mutated past the keep rule: the buffer goes and its loads move to `clk`.
    let moved: Vec<_> = d
        .pins_of(inst(d, "f0"))
        .into_iter()
        .chain(d.pins_of(inst(d, "f1")))
        .filter(|&p| d.name(*d.pins.port.get(p.raw())) == "CLK")
        .collect();
    fn edit<'a>(
        c: &'a mut Ctx,
        moved: &[sc_core::id::PinId],
        clk: NetId,
        cb: InstId,
    ) -> sc_db::Txn<'a> {
        let mut txn = c.db.begin();
        for &p in moved {
            txn.connect(p, Some(clk)).unwrap();
        }
        txn.delete_inst(cb).unwrap();
        txn
    }
    let guard = Guard {
        clock_nets: BTreeSet::from([ck]),
        ..Guard::default()
    };
    let txn = edit(&mut c, &moved, clk, cb);
    let e = verify(&hier, &txn, Scope::All(&guard)).unwrap_err();
    assert_eq!(e.code(), &REMOVAL_CHECK_ALL);
    assert!(
        e.message.contains("self-check (b)") && e.message.contains("on the clock network"),
        "{}",
        e.message
    );
    drop(txn);
    // The same edit passes (b) when nothing keeps the buffer: the guard is what refuses it.
    let txn = edit(&mut c, &moved, clk, cb);
    let r = sc_opt::remove::verify_cells(&hier, &txn, Scope::All(&Guard::default()));
    assert!(r.is_ok(), "{r:?}");
    drop(txn);
    // And under `Marked` the netlist buffer is refused for its origin.
    let txn = edit(&mut c, &moved, clk, cb);
    let e = verify(&hier, &txn, Scope::Marked).unwrap_err();
    assert!(
        e.message.contains("self-check (b)") && e.message.contains("not inserted by a repair step"),
        "{}",
        e.message
    );
    // A buffer named by a constraint is refused too.
    drop(txn);
    let named = Guard {
        named_insts: [(
            cb,
            Named {
                command: "set_false_path".into(),
                at: "x.sdc, line 4".into(),
            },
        )]
        .into(),
        ..Guard::default()
    };
    let txn = edit(&mut c, &moved, clk, cb);
    let e = verify(&hier, &txn, Scope::All(&named)).unwrap_err();
    assert!(
        e.message.contains("is named by `set_false_path`"),
        "{}",
        e.message
    );
}

fn text(d: &Design) -> std::collections::BTreeMap<String, Vec<String>> {
    view(
        d,
        ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

#[test]
fn scope_all_is_the_same_at_1_and_8_threads() {
    let run = |threads: i64| {
        let dir = tempfile::tempdir().unwrap();
        // 23000 chains: 69000 instances, more than `remove::BLOCK` rows, so the candidates are
        // listed in two blocks that join in block order.
        let mut v = String::from("module top (input clk, input a, output z);\n");
        for i in 0..23_000 {
            v.push_str(&format!(
                "  wire x{i}, y{i}, q{i};\n  {BUF} b{i} (.A(a), .X(x{i}));\n  \
                 {BUF} c{i} (.A(x{i}), .X(y{i}));\n  {DFF} f{i} (.CLK(clk), .D(y{i}), .Q(q{i}));\n"
            ));
        }
        v.push_str(&format!("  {BUF} p (.A(a), .X(z));\nendmodule\n"));
        let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
        knob(&mut c, "run.threads", KnobValue::Int(threads));
        let out = remove(&reg, &mut c, json!({"scope": "all"}), threads as usize);
        let codes = opt_notes(messages(&mut c));
        (out, codes, text(&c.db.snapshot().design))
    };
    let (o1, m1, d1) = run(1);
    let (o8, m8, d8) = run(8);
    assert_eq!(o1["buffers"], 46_000, "{o1}");
    const { assert!(sc_opt::remove::BLOCK < 69_000) };
    assert_eq!(o1, o8);
    assert_eq!(m1, m8);
    assert_eq!(d1, d8);
}

#[test]
fn a_buffer_in_an_arithmetic_region_leaves_the_other_tags() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &chain(), 50, "");
    let d = c.db.snapshot().design;
    let (d1, f0, f1) = (inst(&d, "d1"), inst(&d, "f0"), inst(&d, "f1"));
    let mut t = c.db.begin();
    let r = t.add_dp_region("mul");
    let other = t.add_dp_region("add");
    t.set_inst_dp_region(d1, Some(r)).unwrap();
    t.set_inst_dp_region(f0, Some(r)).unwrap();
    t.set_inst_dp_region(f1, Some(other)).unwrap();
    let _ = t.commit("tags");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 2, "{out}");
    let d = c.db.snapshot().design;
    assert!(!alive(&d, "d1"));
    // The region keeps the cell that stays, and the other region is unchanged.
    assert_eq!(d.insts.dp_region_of(inst(&d, "f0")), Some(r));
    assert_eq!(d.insts.dp_region_of(inst(&d, "f1")), Some(other));
    let members = |reg: sc_core::id::DpRegionId| {
        (0..d.insts.len())
            .map(InstId::new)
            .filter(|&i| d.insts.is_alive(i) && d.insts.dp_region_of(i) == Some(reg))
            .count()
    };
    assert_eq!((members(r), members(other)), (1, 1));
}

/// The notes of the code `code`.
fn notes_of(m: &[(String, String)], code: &str) -> Vec<String> {
    m.iter()
        .filter(|(c, _)| c == code)
        .map(|(_, t)| t.clone())
        .collect()
}

/// `chain()` with the exception `through` at line 4: the output of the removal and the notes.
fn chain_with(through: &str) -> (Value, Vec<(String, String)>, Design) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &chain(),
        50,
        &format!("set_false_path -through {through}\n"),
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    let m = messages(&mut c);
    (out, m, c.db.snapshot().design)
}

#[test]
fn a_hierarchical_query_names_the_last_level_of_every_pin() {
    // `X` alone matches the last level `X` of `d1/X` and `d2/X`; as text against the whole
    // name it matches neither.
    let (out, m, d) = chain_with("[get_pins -hierarchical X]");
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"constrained": 2}), "{out}");
    assert!(alive(&d, "d1") && alive(&d, "d2"));
    let n = notes_of(&m, "OPT0109");
    assert!(
        n[0].contains("2 buffers") && n[0].contains("line 4"),
        "{n:?}"
    );
}

#[test]
fn of_objects_from_a_flop_pin_names_the_net_a_buffer_drives() {
    // The input of the query is `f0/D`, no buffer; its result is the net `w2` of `d2`.
    let (out, _, d) = chain_with("[get_nets -of_objects [get_pins f0/D]]");
    assert_eq!(out["buffers"], 1, "{out}");
    assert_eq!(out["kept"], json!({"constrained": 1}), "{out}");
    assert!(!alive(&d, "d1") && alive(&d, "d2"));
}

#[test]
fn of_objects_from_a_net_names_the_buffer_pins_on_it() {
    // The pins on `w2` are `d2/X`, `f0/D` and `f1/D`: the buffer is named by its pin.
    let (out, m, d) = chain_with("[get_pins -of_objects [get_nets w2]]");
    assert_eq!(out["buffers"], 1, "{out}");
    assert!(!alive(&d, "d1") && alive(&d, "d2"));
    let n = notes_of(&m, "OPT0109");
    assert!(n[0].contains("`d2`"), "{n:?}");
}

#[test]
fn a_query_with_no_pattern_and_a_filter_reads_every_cell() {
    // No pattern is the pattern `*`; the filter keeps `d2`.
    let (out, _, d) = chain_with("[get_cells -filter {name == d2}]");
    assert_eq!(out["buffers"], 1, "{out}");
    assert!(!alive(&d, "d1") && alive(&d, "d2"));
}

#[test]
fn a_module_port_pin_names_the_net_of_the_buffer_that_drives_it() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module sub (input clk, input i, output o);\n  {DFF} f (.CLK(clk), .D(i), .Q(o));\nendmodule\n\
         module top (input clk, input a, output z);\n  wire w;\n  {BUF} d (.A(a), .X(w));\n  \
         sub u (.clk(clk), .i(w), .o(z));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        50,
        "set_false_path -through [get_pins u/i]\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"constrained": 1}), "{out}");
    let m = messages(&mut c);
    let n = notes_of(&m, "OPT0109");
    assert!(
        n[0].contains("`set_false_path`") && n[0].contains("`d`"),
        "{n:?}"
    );
    assert!(alive(&c.db.snapshot().design, "d"));
}

#[test]
fn the_clock_walk_stops_at_register_clock_pins() {
    // `b` is after the `Q` of a register: the clock reaches `f0/CLK` and stops there.
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire q0, w;\n  \
         {DFF} f0 (.CLK(clk), .D(a), .Q(q0));\n  {BUF} b (.A(q0), .X(w));\n  \
         {DFF} f1 (.CLK(clk), .D(w), .Q(z));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 1, "{out}");
    assert_eq!(out["kept"], json!({}), "{out}");
    assert!(!alive(&c.db.snapshot().design, "b"));
}

#[test]
fn a_buffer_on_the_network_of_a_generated_clock_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire q0, ck2;\n  \
         {DFF} f0 (.CLK(clk), .D(a), .Q(q0));\n  {BUF} gb (.A(q0), .X(ck2));\n  \
         {DFF} f1 (.CLK(ck2), .D(a), .Q(z));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        50,
        "create_generated_clock -name g -source [get_ports clk] -divide_by 2 [get_pins f0/Q]\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"clock": 1}), "{out}");
    let m = messages(&mut c);
    assert!(notes_of(&m, "OPT0108")[0].contains("`gb`"), "{m:?}");
}

#[test]
fn a_buffer_behind_a_clock_gate_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire g, ck;\n  \
         sky130_fd_sc_hd__dlclkp_1 cg (.CLK(clk), .GATE(a), .GCLK(g));\n  \
         {BUF} gb (.A(g), .X(ck));\n  {DFF} f0 (.CLK(ck), .D(a), .Q(z));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"clock": 1}), "{out}");
}

#[test]
fn a_query_the_timer_cannot_resolve_refuses_the_scope_with_opt0092() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &chain(),
        50,
        "set_false_path -through [get_pins -regexp {d.*/X}]\n",
    );
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.remove_buffers", json!({"scope": "all"})).unwrap_err();
    assert_eq!(e.code().as_str(), "OPT0116", "{}", e.message);
    assert!(e.message.contains("TIM0202"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, epoch);
    assert!(alive(&c.db.snapshot().design, "d1"));
}

#[test]
fn a_clock_filtered_query_names_the_buffers_on_the_register_outputs() {
    // The cells of the nets of the outputs of the registers clocked by `clk`: `f0`, `b`, `f1`.
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire q0, w;\n  \
         {DFF} f0 (.CLK(clk), .D(a), .Q(q0));\n  {BUF} b (.A(q0), .X(w));\n  \
         {DFF} f1 (.CLK(clk), .D(w), .Q(z));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        50,
        "set_false_path -through [get_cells -of_objects [get_nets -of_objects \
         [all_registers -clock clk -output_pins]]]\n",
    );
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["kept"], json!({"constrained": 1}), "{out}");
    assert!(alive(&c.db.snapshot().design, "b"));
}

#[test]
fn scope_all_keeps_buffers_in_a_loop_and_without_an_input_net_with_their_own_codes() {
    let dir = tempfile::tempdir().unwrap();
    let v = format!(
        "module top (input clk, input a, output z);\n  wire l1, l2, l3, w, q;\n  \
         {BUF} b1 (.A(l2), .X(l1));\n  {BUF} b2 (.A(l1), .X(l2));\n  {BUF} b3 (.A(l2), .X(l3));\n  \
         {BUF} u (.X(w));\n  \
         {DFF} f0 (.CLK(clk), .D(l3), .Q(z));\n  {DFF} f1 (.CLK(clk), .D(w), .Q(q));\nendmodule\n"
    );
    let (reg, mut c) = setup_with(dir.path(), &v, 50, "");
    let out = remove(&reg, &mut c, json!({"scope": "all"}), 1);
    let m = messages(&mut c);
    // The loop counts its buffers (b1 and b2, and b3 that hangs on it), the lone buffer is one.
    assert_eq!(out["kept"]["loop"], 3, "{out}");
    assert_eq!(out["kept"]["not_buffer"], 1, "{out}");
    let l = m.iter().find(|(code, _)| code == "OPT0103").unwrap();
    assert!(l.1.starts_with("3 buffers are kept"), "{m:?}");
    let n = m.iter().find(|(code, _)| code == "OPT0102").unwrap();
    assert!(
        n.1.starts_with("1 buffers are kept") && n.1.contains("`u`"),
        "{m:?}"
    );
    assert!(!m.iter().any(|(code, _)| code == "OPT0095"), "{m:?}");
}
