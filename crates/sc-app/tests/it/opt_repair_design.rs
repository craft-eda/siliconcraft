//! `opt.remove_buffers` and `opt.repair_design` on a placed sky130 netlist (needs
//! `SC_SKY130_HD`): the buffers of `opt.buffer` come out again and the netlist is the one
//! before them; the repair on the placement places every new buffer; a second repair on its own
//! output changes nothing; a buffer that is not needed is taken out by the recovery; the result
//! is the same at 1 and 8 threads.
#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::id::InstId;
use sc_db::view::{ViewOpts, view};
use sc_db::{Design, InstOrigin, PlaceStatus};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with};
use super::synth_check::{call, emitted};

const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

/// `d` (a `buf_1` behind input `a`) drives the data pins of `n` flops; `k` (a `buf_1` that the
/// tests mark as inserted) sits between `b` and two flops that `b`'s driver drives well alone.
fn design(n: usize) -> String {
    let mut v =
        String::from("module top (input clk, input a, input b, output z);\n  wire w, wb, wk;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    writeln!(v, "  {BUF} e (.A(b), .X(wb));\n  {BUF} k (.A(wb), .X(wk));").unwrap();
    writeln!(
        v,
        "  {DFF} h0 (.CLK(clk), .D(wk), .Q(z));\n  wire h;\n  {DFF} h1 (.CLK(clk), .D(wk), .Q(h));"
    )
    .unwrap();
    v.push_str("endmodule\n");
    v
}

const SDC: &str = "set_input_delay 1 -clock clk [get_ports b]\n\
                   set_input_transition 0.02 [get_ports b]\n\
                   set_output_delay 1 -clock clk [get_ports z]\n";

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

/// The design read, uniquified, with the threads set.
fn start(dir: &Path, threads: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = setup_with(dir, &design(400), 50, SDC);
    knob(&mut c, "run.threads", KnobValue::Int(threads));
    (reg, c)
}

fn place(reg: &sc_app::Registry, c: &mut Ctx) {
    call(
        reg,
        c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(reg, c, "place.global", json!({"init": "center"})).unwrap();
}

fn marked(d: &Design) -> Vec<InstId> {
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && d.insts.origin_of(i) == InstOrigin::Repair)
        .collect()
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

fn inst(d: &Design, name: &str) -> InstId {
    use sc_core::names::NameLookup;
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

fn run(reg: &sc_app::Registry, c: &mut Ctx, id: &str, threads: usize) -> Value {
    sc_kernel::run_at(threads, || call(reg, c, id, json!({})))
        .unwrap()
        .unwrap_or_else(|e| panic!("{id}: {}: {}", e.code().as_str(), e.message))
}

#[test]
fn the_buffers_of_opt_buffer_come_out_again() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    let before = c.db.snapshot().design;
    let out = run(&reg, &mut c, "opt.buffer", 1);
    assert!(out["buffers"].as_u64().unwrap() > 0, "{out}");
    let mid = c.db.snapshot().design;
    assert_eq!(marked(&mid).len() as u64, out["buffers"].as_u64().unwrap());
    assert!(
        marked(&mid)
            .iter()
            .all(|&i| mid.insts.origin_of(i) == InstOrigin::Repair)
    );
    let _ = emitted(&mut c);
    let r = run(&reg, &mut c, "opt.remove_buffers", 1);
    assert_eq!(r["buffers"], out["buffers"], "{r}");
    let after = c.db.snapshot().design;
    assert!(marked(&after).is_empty());
    assert_eq!(text(&after), text(&before));
    // Nothing left to take out: the note, and no edit.
    let epoch = c.db.snapshot().epoch;
    let r = run(&reg, &mut c, "opt.remove_buffers", 1);
    assert_eq!(r["buffers"], 0);
    assert_eq!(c.db.snapshot().epoch, epoch);
    let codes: Vec<String> = emitted(&mut c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert!(codes.contains(&"OPT0041".to_owned()), "{codes:?}");
}

/// The flow `opt.buffer`, `opt.remove_buffers`, placement, `opt.repair_design` at
/// `threads`, with `k` marked as inserted. Returns the context and the output of the repair.
fn flow(dir: &Path, threads: usize) -> (std::sync::Arc<sc_app::Registry>, Ctx, Value) {
    flow_with(dir, threads, false)
}

/// [`flow`]; with `per_round` the repair is the reference with a new timer per round.
fn flow_with(
    dir: &Path,
    threads: usize,
    per_round: bool,
) -> (std::sync::Arc<sc_app::Registry>, Ctx, Value) {
    let (reg, mut c) = start(dir, i64::try_from(threads).unwrap());
    run(&reg, &mut c, "opt.buffer", threads);
    run(&reg, &mut c, "opt.remove_buffers", threads);
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    let out = if per_round {
        sc_kernel::run_at(threads, || {
            sc_app::repair_design_timer_per_round(&mut c).map(|o| serde_json::to_value(o).unwrap())
        })
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
    } else {
        run(&reg, &mut c, "opt.repair_design", threads)
    };
    (reg, c, out)
}

/// The one synced timer of the command gives what a new timer for every round gives, through
/// the removals and undos of the recovery.
#[test]
fn the_synced_timer_gives_what_a_timer_per_round_gives() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (_, ca, oa) = flow_with(a.path(), 1, false);
    let (_, cb, ob) = flow_with(b.path(), 1, true);
    assert_eq!(oa, ob);
    assert_eq!(
        text(&ca.db.snapshot().design),
        text(&cb.db.snapshot().design)
    );
}

#[test]
fn the_repair_on_the_placement_places_its_buffers_and_recovers_one_not_needed() {
    let dir = tempfile::tempdir().unwrap();
    let (_reg, c, out) = flow(dir.path(), 1);
    let d = c.db.snapshot().design;
    let new = out["buffers"].as_u64().unwrap();
    assert!(new > 0, "{out}");
    // Every inserted buffer is placed where the tree put it.
    let m = marked(&d);
    assert_eq!(m.len() as u64, new, "{out}");
    for &i in &m {
        assert_eq!(*d.insts.status.get(i.raw()), PlaceStatus::Placed);
    }
    // `k` is not needed: the recovery takes it out.
    assert_eq!(out["recovery"]["removed"], 1, "{out}");
    assert!(
        !(0..d.insts.len()).any(|i| {
            use sc_core::names::NameLookup;
            d.insts.is_alive(InstId::new(i)) && d.name(*d.insts.name.get(i)) == "k"
        }),
        "k is still there"
    );
    // The net of `d` meets the rules on the placement.
    assert_eq!(out["drc_after"]["capacitance"], 0, "{out}");
    assert_eq!(out["drc_after"]["transition"], 0, "{out}");
}

#[test]
fn a_second_repair_on_its_own_output_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c, _) = flow(dir.path(), 1);
    let first = c.db.snapshot();
    let depth = c.db.history().len();
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    let second = c.db.snapshot();
    // The tries of the recovery commit and are undone: no group is left of them.
    assert_eq!(c.db.history().len(), depth, "{out}");
    assert_eq!(out["buffers"], 0, "{out}");
    assert_eq!(out["recovery"]["removed"], 0, "{out}");
    assert_eq!(out["removal"]["buffers"], 0, "{out}");
    assert!(first.design.content_eq(&second.design), "{out}");
}

#[test]
fn the_repair_is_the_same_at_1_and_8_threads() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (_, ca, oa) = flow(a.path(), 1);
    let (_, cb, ob) = flow(b.path(), 8);
    assert_eq!(oa, ob);
    // The constraints name their files, which differ: compare the netlist and the placement.
    let (da, db) = (ca.db.snapshot().design, cb.db.snapshot().design);
    assert_eq!(text(&da), text(&db));
    assert_eq!(da.insts.len(), db.insts.len());
    for i in 0..da.insts.len() {
        let f = |d: &Design| {
            let id = InstId::new(i);
            (
                d.insts.is_alive(id),
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                *d.insts.status.get(i),
                d.insts.origin_of(id),
            )
        };
        assert_eq!(f(&da), f(&db), "instance {i}");
    }
}

/// `x` (a `buf_8` behind input `c`, which arrives late) drives the flop `fc` on a failing path
/// and the marked `k`, which drives 30 inverters that start no timed path. Without `k` the
/// inverters load `x`: within its limits, but the failing path gets slower, so the recovery
/// tries `k` and keeps it.
#[test]
fn a_buffer_that_keeps_a_failing_path_faster_stays() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from(
        "module top (input clk, input a, input c, output z);\n  wire wx, wk;\n  \
         sky130_fd_sc_hd__buf_8 x (.A(c), .X(wx));\n",
    );
    writeln!(
        v,
        "  {DFF} fc (.CLK(clk), .D(wx), .Q(z));\n  {BUF} k (.A(wx), .X(wk));"
    )
    .unwrap();
    for i in 0..30 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(wk), .Y(q{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    let sdc = "set_input_delay 9.9 -clock clk [get_ports c]\n\
               set_input_transition 0.02 [get_ports c]\n\
               set_output_delay 1 -clock clk [get_ports z]\n";
    let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    assert_eq!(out["recovery"]["candidates"], 1, "{out}");
    assert_eq!(out["recovery"]["tries"], 1, "{out}");
    assert_eq!(out["recovery"]["removed"], 0, "{out}");
    let d = c.db.snapshot().design;
    assert_eq!(marked(&d), vec![inst(&d, "k")]);
}

/// Two independent candidates in one try: `k` (as in the test above) gets worse and `k2`, a
/// `buf_1` between `e` and two flops that `e` drives well alone, does not. The edit of both is
/// undone, `k` is dropped, and the edit of `k2` alone is kept; the next pass tries `k` alone
/// and keeps it.
#[test]
fn a_try_drops_the_buffer_that_got_worse_and_keeps_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from(
        "module top (input clk, input a, input b, input c, output z, output y);\n  \
         wire wx, wk, wb, wk2, h;\n  sky130_fd_sc_hd__buf_8 x (.A(c), .X(wx));\n",
    );
    writeln!(
        v,
        "  {DFF} fc (.CLK(clk), .D(wx), .Q(z));\n  {BUF} k (.A(wx), .X(wk));"
    )
    .unwrap();
    for i in 0..30 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(wk), .Y(q{i}));").unwrap();
    }
    writeln!(
        v,
        "  {BUF} e (.A(b), .X(wb));\n  {BUF} k2 (.A(wb), .X(wk2));\n  \
         {DFF} h0 (.CLK(clk), .D(wk2), .Q(y));\n  {DFF} h1 (.CLK(clk), .D(wk2), .Q(h));"
    )
    .unwrap();
    v.push_str("endmodule\n");
    let sdc = "set_input_delay 9.9 -clock clk [get_ports c]\n\
               set_input_transition 0.02 [get_ports {b c}]\n\
               set_input_delay 1 -clock clk [get_ports b]\n\
               set_output_delay 1 -clock clk [get_ports {y z}]\n";
    let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
    let d = c.db.snapshot().design;
    let (k, k2) = (inst(&d, "k"), inst(&d, "k2"));
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    t.set_inst_origin(k2, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k and k2");
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    assert_eq!(out["recovery"]["candidates"], 2, "{out}");
    // Both, then `k2` alone (kept); the next pass `k` alone (undone).
    assert_eq!(out["recovery"]["tries"], 3, "{out}");
    assert_eq!(out["recovery"]["removed"], 1, "{out}");
    let d = c.db.snapshot().design;
    assert_eq!(marked(&d), vec![inst(&d, "k")]);
}

/// An inserted buffer that stays because its net has a port (a kept tree), on a net that breaks
/// a limit, is no buffer of this stage: the repair gives the net a tree. Its cell is the largest
/// allowed, so a tree is the only move.
#[test]
fn a_kept_tree_that_violates_gets_a_tree_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  \
         sky130_fd_sc_hd__buf_16 k (.A(a), .X(z));\n",
    );
    for i in 0..40 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(z), .Y(q{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    let sdc = "set_input_transition 0.02 [get_ports a]\n\
               set_max_transition 0.06 [current_design]\n";
    let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    assert_eq!(out["removal"]["trees"], 0, "{out}");
    assert_eq!(out["removal"]["kept"]["port"], 1, "{out}");
    assert_eq!(out["repair"]["buffered_nets"], 1, "{out}");
    assert_ne!(out["repair"]["buffers"], 0, "{out}");
    assert_eq!(out["drc_after"]["transition"], 0, "{out}");
    let notes = emitted(&mut c);
    assert!(
        !notes.iter().any(|d| d.code().as_str() == "OPT0034"),
        "{notes:?}"
    );
}

/// With `opt.buffer.recover` off the buffer that is not needed stays, and the output has no
/// recovery; the same flow with it on takes the buffer out.
#[test]
fn recovery_runs_only_when_the_knob_asks_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, on) = flow(dir.path(), 1);
    assert_eq!(on["recovery"]["removed"], 1, "{on}");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    knob(&mut c, "opt.buffer.recover", KnobValue::Bool(false));
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    let off = run(&reg, &mut c, "opt.repair_design", 1);
    assert!(off["recovery"].is_null(), "{off}");
    assert!(marked(&c.db.snapshot().design).contains(&k));
}

/// The margin makes the repair fix a net that meets its limit; `timing.drc` reads the limits as
/// they are, so it finds nothing before or after. Without the margin the repair has no work.
#[test]
fn a_slew_margin_overfixes_and_the_check_reads_the_limit_as_it_is() {
    let build = |margin: f64| {
        let dir = tempfile::tempdir().unwrap();
        let mut v = String::from(
            "module top (input clk, input a);\n  wire w;\n  \
             sky130_fd_sc_hd__buf_4 d (.A(a), .X(w));\n",
        );
        for i in 0..30 {
            writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(w), .Y(q{i}));").unwrap();
        }
        v.push_str("endmodule\n");
        let sdc = "set_input_transition 0.02 [get_ports a]\n\
                   set_max_transition 0.5 [current_design]\n";
        let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
        knob(&mut c, "opt.buffer.slew_margin", KnobValue::Float(margin));
        place(&reg, &mut c);
        let drc = |reg: &sc_app::Registry, c: &mut Ctx| {
            knob(c, "timing.wire", KnobValue::Str("steiner".into()));
            knob(c, "timing.delay_calc", KnobValue::Str("correlate".into()));
            call(reg, c, "timing.drc", json!({"nets": "all"})).unwrap()["transition"]["violations"]
                .clone()
        };
        assert_eq!(drc(&reg, &mut c), 0);
        let out = run(&reg, &mut c, "opt.repair_design", 1);
        assert_eq!(drc(&reg, &mut c), 0);
        out
    };
    let plain = build(0.0);
    assert_eq!(plain["drc_before"]["transition"], 0, "{plain}");
    assert_eq!(
        plain["repair"]["rounds"].as_array().unwrap().len(),
        0,
        "{plain}"
    );
    let tight = build(90.0);
    assert_ne!(tight["drc_before"]["transition"], 0, "{tight}");
    assert_ne!(
        tight["repair"]["rounds"].as_array().unwrap().len(),
        0,
        "{tight}"
    );
    assert_eq!(tight["drc_after"]["transition"], 0, "{tight}");
}

/// The capacitance margin works as the slew margin does: a net well inside its limit is above
/// the tightened one, the repair works on it, and `timing.drc` still finds nothing.
#[test]
fn a_cap_margin_overfixes_and_the_check_reads_the_limit_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from(
        "module top (input clk, input a);\n  wire w;\n  \
         sky130_fd_sc_hd__buf_4 d (.A(a), .X(w));\n",
    );
    for i in 0..30 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(w), .Y(q{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    let sdc = "set_input_transition 0.02 [get_ports a]\n";
    let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
    knob(&mut c, "opt.buffer.cap_margin", KnobValue::Float(99.0));
    place(&reg, &mut c);
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    assert_ne!(out["drc_before"]["capacitance"], 0, "{out}");
    knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let drc = call(&reg, &mut c, "timing.drc", json!({"nets": "all"})).unwrap();
    assert_eq!(drc["capacitance"]["violations"], 0, "{drc}");
}

/// A run stopped by the work budget after it committed (the trees, a recovery try) takes all
/// its commits back: the netlist, the marks and the placement are those before the command.
#[test]
fn a_failure_after_a_commit_takes_the_commits_back() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    run(&reg, &mut c, "opt.buffer", 1);
    run(&reg, &mut c, "opt.remove_buffers", 1);
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    let before = c.db.snapshot().design;
    let state = |d: &Design| {
        let places: Vec<_> = (0..d.insts.len())
            .filter(|&i| d.insts.is_alive(InstId::new(i)))
            .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i), *d.insts.status.get(i)))
            .collect();
        (text(d), marked(d), places)
    };
    let want = state(&before);
    let mut budget = 1000_u64;
    let mut hit = false;
    loop {
        c.env.job = sc_kernel::Job::new(Some(budget));
        let epoch = c.db.snapshot().epoch;
        match call(&reg, &mut c, "opt.repair_design", json!({})) {
            Ok(_) => break,
            Err(e) => {
                let code = e.code().as_str().to_owned();
                assert_eq!(code, "KRN0002", "{}", e.message);
                assert!(state(&c.db.snapshot().design) == want, "budget {budget}");
                hit |= c.db.snapshot().epoch != epoch;
            }
        }
        budget += budget / 2;
    }
    assert!(
        hit,
        "no budget stopped the run after a commit (last {budget})"
    );
}
