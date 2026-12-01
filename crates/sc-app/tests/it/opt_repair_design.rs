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
pub(super) fn start(dir: &Path, threads: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = setup_with(dir, &design(400), 50, SDC);
    knob(&mut c, "run.threads", KnobValue::Int(threads));
    (reg, c)
}

pub(super) fn place(reg: &sc_app::Registry, c: &mut Ctx) {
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

pub(super) fn inst(d: &Design, name: &str) -> InstId {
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
            sc_cmd_timing::repair_design_timer_per_round(&mut c)
                .map(|o| serde_json::to_value(o).unwrap())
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
    // One measure before the edits of each wave, which both tries of the first pass share
    // (the undo restores it), and one after each edit.
    assert_eq!(out["recovery"]["measures"], 5, "{out}");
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
    // The run is cancelled when its first row arrives, after a round has committed (the work of
    // the timer is on the meter, which the budget of the step does not count).
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    log.cancel_on_first_row(c.env.job.clone());
    c.env.live = crate::common::live_to(&reg, "s", "opt.repair_design", &log);
    let _s = c.env.live.step_span().entered();
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "opt.repair_design", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003", "{}", e.message);
    assert!(
        state(&c.db.snapshot().design) == want,
        "the design is not the one before"
    );
    assert_ne!(c.db.snapshot().epoch, epoch, "no round committed");
}

/// The liveness, the place and the master of every instance.
fn cells(d: &Design) -> Vec<(bool, i32, i32, String)> {
    (0..d.insts.len())
        .map(|i| {
            (
                d.insts.is_alive(InstId::new(i)),
                *d.insts.x.get(i),
                *d.insts.y.get(i),
                format!("{:?}", d.insts.master.get(i)),
            )
        })
        .collect()
}

/// The design of [`design`] with 400 flops, plus `w1`, a `buf_1` behind input `c` that drives
/// the large inputs of 40 `buf_16`, below the tree threshold: the repair upsizes it. Placed and legalised, with the
/// recovery off.
fn legal_start(dir: &Path, threads: i64) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    placed_start(dir, threads, true)
}

/// [`legal_start`] without the legalisation when `legalise` is false.
fn placed_start(
    dir: &Path,
    threads: i64,
    legalise: bool,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let mut v = design(400).replace(
        "module top (input clk, input a, input b, output z);",
        "module top (input clk, input a, input b, input c, output z);",
    );
    let mut extra = format!("  wire wc;\n  {BUF} w1 (.A(c), .X(wc));\n");
    for i in 0..40 {
        writeln!(
            extra,
            "  wire r{i};\n  sky130_fd_sc_hd__buf_16 v{i} (.A(wc), .X(r{i}));"
        )
        .unwrap();
    }
    v = v.replace("endmodule\n", &format!("{extra}endmodule\n"));
    let sdc = format!("{SDC}set_input_transition 0.02 [get_ports c]\n");
    let (reg, mut c) = setup_with(dir, &v, 50, &sdc);
    knob(&mut c, "run.threads", KnobValue::Int(threads));
    knob(&mut c, "opt.buffer.recover", KnobValue::Bool(false));
    place(&reg, &mut c);
    if legalise {
        call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    }
    (reg, c)
}

/// On a legal placement, `legalize_changed` puts the buffers the repair inserted and the cells
/// it resized on free sites; the cells around them that moved to make room are written too and
/// counted; the placement is legal after it, and the note `OPT0044` gives the moves. Without it the new buffers stay where the trees put them, and
/// the placement is not legal.
#[test]
fn legalize_changed_places_the_changed_cells_and_writes_their_neighbours() {
    let go = |changed: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = legal_start(dir.path(), 1);
        let before = cells(&c.db.snapshot().design);
        let _ = emitted(&mut c);
        let out = call(
            &reg,
            &mut c,
            "opt.repair_design",
            json!({"legalize_changed": changed}),
        )
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
        let notes = emitted(&mut c);
        let after = cells(&c.db.snapshot().design);
        let check = call(&reg, &mut c, "place.check", json!({"require": "report"})).unwrap();
        (before, after, out, notes, check["violations"].clone())
    };
    let (before, after, out, notes, violations) = go(true);
    assert_ne!(out["buffers"], 0, "{out}");
    assert_eq!(violations, json!([]), "{out}");
    let mut resized = 0_u64;
    let mut neighbours = 0_u64;
    for (b, a) in before.iter().zip(&after) {
        neighbours += u64::from(b.0 && a.0 && b.3 == a.3 && (a.1, a.2) != (b.1, b.2));
        resized += u64::from(b.0 && a.0 && b.3 != a.3);
    }
    // Both kinds of change are there: new buffers and a resized cell.
    assert_ne!(resized, 0, "{out}");
    let new = after[before.len()..].iter().filter(|a| a.0).count() as u64;
    assert_ne!(new, 0, "{out}");
    assert_eq!(out["legalized"]["cells"], new + resized, "{out}");
    assert_ne!(out["legalized"]["moved"], 0, "{out}");
    // The design is packed, so the repair moves neighbours: a broken window path gives 0 == 0.
    assert!(neighbours >= 1, "{out}");
    assert_eq!(out["legalized"]["neighbours_moved"], neighbours, "{out}");
    assert!(
        out["legalized"]["hpwl_dbu"].as_f64().unwrap() > 0.0,
        "{out}"
    );
    let note = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0044")
        .unwrap_or_else(|| panic!("{notes:?}"));
    assert!(
        note.message.contains(&format!(
            "of {} cells the repair inserted or resized moved to the nearest free sites",
            new + resized
        )),
        "{}",
        note.message
    );
    // Without it the new buffers are off the sites and overlap, the output has no legalisation
    // and there is no note.
    let (_, _, out, notes, violations) = go(false);
    assert_ne!(out["buffers"], 0, "{out}");
    assert_ne!(violations, json!([]), "{out}");
    assert!(out["legalized"].is_null(), "{out}");
    assert!(!notes.iter().any(|d| d.code().as_str() == "OPT0044"));
}

/// On a design that is placed but not legalised, the window scope cannot place the changed
/// cells (the cells that are not named are not legal): the command does not fail, it says so with
/// `OPT0056` and places the changed cells with no other cell moving.
#[test]
fn a_design_that_is_not_legal_falls_back_to_the_changed_cells_with_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = placed_start(dir.path(), 1, false);
    let _ = emitted(&mut c);
    let out = call(
        &reg,
        &mut c,
        "opt.repair_design",
        json!({"legalize_changed": true}),
    )
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    let notes = emitted(&mut c);
    let note = notes
        .iter()
        .find(|d| d.code().as_str() == "OPT0056")
        .unwrap_or_else(|| panic!("{notes:?} {out}"));
    assert!(
        note.message
            .starts_with("window result not legal, placed with only the changed cells: "),
        "{}",
        note.message
    );
    assert_eq!(out["legalized"]["neighbours_moved"], 0, "{out}");
    assert_ne!(out["legalized"]["cells"], 0, "{out}");
}

/// `legalize_changed` gives the same design and output at 1 and 8 threads.
#[test]
fn legalize_changed_is_the_same_at_1_and_8_threads() {
    let go = |threads: usize| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = legal_start(dir.path(), i64::try_from(threads).unwrap());
        let out = sc_kernel::run_at(threads, || {
            call(
                &reg,
                &mut c,
                "opt.repair_design",
                json!({"legalize_changed": true}),
            )
        })
        .unwrap()
        .unwrap();
        (out, cells(&c.db.snapshot().design))
    };
    assert_eq!(go(1), go(8));
}

/// Runs `opt.repair_design` with a work budget; on success takes its commits back.
fn attempt(
    reg: &sc_app::Registry,
    c: &mut Ctx,
    depth: usize,
    budget: u64,
    changed: bool,
) -> Result<(), String> {
    c.env.job = sc_kernel::Job::new(Some(budget));
    let r = call(
        reg,
        c,
        "opt.repair_design",
        json!({"legalize_changed": changed}),
    );
    c.env.job = sc_kernel::Job::new(None);
    match r {
        Ok(_) => {
            while c.db.history().len() > depth {
                c.db.undo().unwrap();
            }
            c.db.discard_redo();
            Ok(())
        }
        Err(e) => Err(e.code().as_str().to_owned()),
    }
}
/// The smallest budget that lets the command finish.
fn least(reg: &sc_app::Registry, c: &mut Ctx, depth: usize, changed: bool) -> u64 {
    let mut hi = 1000_u64;
    while attempt(reg, c, depth, hi, changed).is_err() {
        hi *= 2;
    }
    let mut lo = 0_u64;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if attempt(reg, c, depth, mid, changed).is_ok() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// The smallest work budget that lets the command with `legalize_changed` finish is above the
/// one without it, so one unit less stops it in the placement of the changed cells, after the
/// commits of the trees and the rounds: every commit is taken back.
#[test]
fn a_failure_in_the_placement_of_the_changed_cells_takes_every_commit_back() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = legal_start(dir.path(), 1);
    let want = cells(&c.db.snapshot().design);
    let depth = c.db.history().len();
    let plain = least(&reg, &mut c, depth, false);
    let placed = least(&reg, &mut c, depth, true);
    assert!(placed > plain, "{placed} {plain}");
    assert_eq!(cells(&c.db.snapshot().design), want);
    let epoch = c.db.snapshot().epoch;
    assert_eq!(
        attempt(&reg, &mut c, depth, placed - 1, true),
        Err("KRN0002".to_owned())
    );
    // The commits were made and taken back: the epoch moved, the design is the one before.
    assert_ne!(c.db.snapshot().epoch, epoch);
    assert_eq!(c.db.history().len(), depth);
    assert_eq!(cells(&c.db.snapshot().design), want);
}

/// What the analysis manager did with `name`, zero for a type it never saw.
fn analysis(c: &Ctx, name: &str) -> sc_kernel::Stats {
    c.env
        .analyses
        .stats()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, s)| s)
        .unwrap_or_default()
}

/// The command leases one timer and one hierarchy index from the manager, builds each once
/// however many rounds it runs, and gives both back for the step after it.
#[test]
fn a_repair_leases_one_timer_and_one_index_and_keeps_both_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    run(&reg, &mut c, "opt.repair_design", 1);
    for name in ["timing", "hier_state"] {
        let s = analysis(&c, name);
        assert_eq!(s.builds, 1, "{name}: {s:?}");
        assert_eq!(s.rebuilds, 0, "{name}: {s:?}");
    }
    assert_eq!(c.env.analyses.held(), ["timing", "hier_state"]);
}

/// A command stopped by a cancel in its loop leaves no lease in the manager, and the next run
/// builds a new timer.
#[test]
fn a_stopped_repair_drops_its_leases() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    run(&reg, &mut c, "opt.buffer", 1);
    run(&reg, &mut c, "opt.remove_buffers", 1);
    place(&reg, &mut c);
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    let stopping = c.env.job.clone();
    log.cancel_on_first_row(stopping);
    c.env.live = crate::common::live_to(&reg, "s", "opt.repair_design", &log);
    {
        let _s = c.env.live.step_span().entered();
        assert!(call(&reg, &mut c, "opt.repair_design", json!({})).is_err());
    }
    assert_eq!(c.env.analyses.held(), Vec::<&str>::new());
    c.env.job = sc_kernel::Job::default();
    c.env.live = sc_api::live::Live::none();
    run(&reg, &mut c, "opt.repair_design", 1);
    assert!(analysis(&c, "timing").builds > 1);
}

/// The key of a timer is every knob its values are built with; the limit margin of a command is
/// no part of it.
#[test]
fn a_timer_is_keyed_by_its_knobs_and_not_by_the_limit_margin() {
    use sc_api::knob::Knobs as _;
    use sc_timing::{Rules, Timing, TimingKey, TimingKnobs, WireKnobs};
    let dir = tempfile::tempdir().unwrap();
    let (_reg, mut c) = start(dir.path(), 1);
    let tk = TimingKnobs::from_values(&c.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&c.env.knobs).unwrap();
    let cfg = |margin: f64| Rules {
        fanout_fallback: None,
        margin: sc_timing::drc::LimitMargin::of_percent(margin, 0.0),
    };
    let mut an = sc_kernel::Analyses::new();
    // One request that reads the timer, on the committed placement, and gives it back.
    let read = |an: &mut sc_kernel::Analyses, c: &mut Ctx, margin: f64, bound: u32| {
        let mut l = an
            .lease::<Timing>(
                &c.db,
                &mut c.env,
                (),
                TimingKey {
                    tk: tk.clone(),
                    wk: wk.clone(),
                    bound,
                    per_call: false,
                },
            )
            .unwrap();
        let snap = c.db.snapshot();
        let at = sc_db::DesignPlacement::of(c.db.id(), &snap);
        l.placed(&c.db, &at, cfg(margin), &c.env.job).unwrap();
        an.give_back(&c.db, l);
    };
    let stats = |an: &sc_kernel::Analyses| {
        let s = an
            .stats()
            .into_iter()
            .find(|(n, _)| *n == "timing")
            .unwrap()
            .1;
        (s.builds, s.rebuilds, s.syncs)
    };
    read(&mut an, &mut c, 0.0, 11);
    assert_eq!(stats(&an), (1, 0, 0));
    // The limit margin steers the queries only: it is no part of the key, so the value is served
    // again as it is.
    read(&mut an, &mut c, 0.0, 11);
    read(&mut an, &mut c, 10.0, 11);
    assert_eq!(stats(&an), (1, 0, 0));
    // The strip bound is built into the estimator: another bound is another key and a new value.
    read(&mut an, &mut c, 10.0, 12);
    assert_eq!(stats(&an), (2, 1, 0));
}

/// A command that stops after its trees, with no repair, gives its timer and its index back too,
/// so the step after it finds them: a value that a command leaves leased is dropped at the end
/// of the step.
#[test]
fn the_trees_only_command_gives_its_values_back() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 1);
    place(&reg, &mut c);
    run(&reg, &mut c, "opt.buffer_trees", 1);
    assert_eq!(c.env.analyses.held(), ["timing", "hier_state"]);
    // The next command, on the committed placement, is served by them: no timer is built.
    let before = analysis(&c, "timing").builds;
    run(&reg, &mut c, "opt.repair_design", 1);
    assert_eq!(analysis(&c, "timing").builds, before);
}

/// The exact-limit violations of the design: `timing.drc` reads the limits as they are.
fn exact_drc(reg: &sc_app::Registry, c: &mut Ctx) -> u64 {
    knob(c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(c, "timing.delay_calc", KnobValue::Str("correlate".into()));
    let o = call(reg, c, "timing.drc", json!({"nets": "all"})).unwrap();
    ["transition", "capacitance", "fanout"]
        .iter()
        .map(|k| o[k]["violations"].as_u64().unwrap())
        .sum()
}

/// A tree of inserted buffers whose nets all meet the limits as they are stays when the margin
/// of the repair puts one of its nets above the tightened limit: the margin steers how a broken
/// net is repaired and never takes a legal tree out.
#[test]
fn a_margin_does_not_take_out_a_tree_that_meets_the_limits() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = String::from(
        "module top (input clk, input a);\n  wire w, wk;\n  \
         sky130_fd_sc_hd__buf_4 d (.A(a), .X(w));\n  \
         sky130_fd_sc_hd__buf_4 k (.A(w), .X(wk));\n",
    );
    for i in 0..8 {
        writeln!(v, "  wire q{i};\n  {INV} f{i} (.A(wk), .Y(q{i}));").unwrap();
    }
    v.push_str("endmodule\n");
    let sdc = "set_input_transition 0.02 [get_ports a]\n\
               set_max_transition 0.5 [current_design]\n";
    let (reg, mut c) = setup_with(dir.path(), &v, 50, sdc);
    let k = inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(k, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    place(&reg, &mut c);
    assert_eq!(exact_drc(&reg, &mut c), 0, "the tree is legal as placed");
    knob(&mut c, "opt.buffer.slew_margin", KnobValue::Float(90.0));
    knob(&mut c, "opt.buffer.cap_margin", KnobValue::Float(90.0));
    knob(&mut c, "opt.buffer.recover", KnobValue::Bool(false));
    let out = run(&reg, &mut c, "opt.repair_design", 1);
    let before = out["drc_before"].to_string();
    assert!(
        out["drc_before"]["transition"].as_u64().unwrap()
            + out["drc_before"]["capacitance"].as_u64().unwrap()
            > 0,
        "the margin puts a net above its limit: {before}"
    );
    assert_eq!(out["removal"]["trees"], 0, "{out}");
    assert!(marked(&c.db.snapshot().design).contains(&k), "{out}");
    assert_eq!(exact_drc(&reg, &mut c), 0);
}

/// The resize family: the repair resizes some cells; with the keep flag on exactly those cells
/// (no constraint at all) none of them is resized, and the marked cells are named once each.
#[test]
fn a_kept_cell_is_not_resized_by_the_repair() {
    use sc_core::names::NameLookup as _;
    let go = |kept: &[String]| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = legal_start(dir.path(), 1);
        let names: Vec<&str> = kept.iter().map(String::as_str).collect();
        super::synth_check::keep(&mut c, &names);
        let before = c.db.snapshot().design;
        let _ = emitted(&mut c);
        call(
            &reg,
            &mut c,
            "opt.repair_design",
            json!({"legalize_changed": true}),
        )
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
        let notes = emitted(&mut c);
        (before, c.db.snapshot().design, notes)
    };
    let (before, after, _) = go(&[]);
    let resized: Vec<String> = (0..before.insts.len())
        .filter(|&i| {
            before.insts.is_alive(InstId::new(i))
                && after.insts.is_alive(InstId::new(i))
                && before.insts.master.get(i) != after.insts.master.get(i)
        })
        .map(|i| before.name(*before.insts.name.get(i)).to_owned())
        .collect();
    assert!(!resized.is_empty());
    let (before, after, notes) = go(&resized);
    for name in &resized {
        let i = inst(&before, name);
        assert_eq!(
            before.insts.master.get(i.raw()),
            after.insts.master.get(i.raw()),
            "{name}"
        );
    }
    assert!(notes.iter().any(|n| n.code().as_str() == "OPT0090"));
}
