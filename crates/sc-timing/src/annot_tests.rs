//! The latency annotations: the precedence at a pin, the same timing as `set_clock_latency`, the
//! local update, the notes, the stored form and the thread count. The designs have no library
//! files: the cells of `timer_tests`.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Db, Extension, PortDir, SectionRegistry};
use craft_kernel::Job;

use crate::annot::{ClockSinkKey, Entry, LATENCY_ANNOTATIONS, LatencyAnnotations, Writer};
use crate::cons::fault::{Fault, set};
use crate::cons::{AnnotRow, Resolved};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::timer::Timer;
use crate::timer::tests::{HEAD, IO, SC, at, design, design_db, knobs, timer, timer_with};
use crate::types::{ClockId, El, Rf, VertexId};

type Insts = &'static [(
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
)];
type Ports = &'static [(&'static str, PortDir, &'static str)];

const REG: Insts = &[
    (
        "u_ff1",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
    ),
    ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
    (
        "u_ff2",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
    ),
];

const REG_PORTS: Ports = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_d"),
    ("dout", PortDir::Output, "n_o"),
];

/// A flop that launches the enable of a clock gate, whose gated clock feeds a flop.
const GATED: Insts = &[
    (
        "u_en",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_en")],
    ),
    (
        "u_g",
        "ICG",
        &[("CLK", "n_clk"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
    ),
    (
        "u_ff",
        "DFF",
        &[("CK", "n_gclk"), ("D", "n_en"), ("Q", "n_o")],
    ),
];

/// `value` ps for both edges and both kinds at pin `pin` of `inst`.
fn all4(inst: &str, pin: &str, clock: &str, value: f64) -> Vec<Entry> {
    let mut v = Vec::new();
    for rf in Rf::ALL {
        for el in El::ALL {
            v.push(Entry::absolute(
                ClockSinkKey::new(inst, pin),
                clock,
                rf,
                el,
                Writer::Estimate,
                value,
            ));
        }
    }
    v
}

fn table(entries: Vec<Entry>) -> Arc<LatencyAnnotations> {
    Arc::new(LatencyAnnotations::from_entries(entries).unwrap())
}

/// `db` with the table `entries` set.
fn set_table(db: &mut Db, entries: Vec<Entry>) {
    let mut x = db.begin();
    x.set_extension(table(entries)).unwrap();
    let _ = x.commit("annotations");
}

fn snap_with(insts: Insts, ports: Ports, entries: Vec<Entry>) -> craft_db::Snapshot {
    let mut db = design_db(insts, ports);
    set_table(&mut db, entries);
    db.snapshot()
}

/// The setup and hold slacks of both edges at `pin`.
fn slacks(t: &mut Timer, pin: &str) -> [[f64; 2]; 2] {
    let v = at(t, pin);
    El::ALL.map(|el| t.slack(v, SC, el).unwrap().unwrap())
}

fn bits(s: [[f64; 2]; 2]) -> [[u64; 2]; 2] {
    s.map(|x| x.map(f64::to_bits))
}

// The precedence at a pin.

fn res_with(rows: Vec<AnnotRow>, latency: Vec<crate::cons::Latency>) -> Resolved {
    let mut res = Resolved {
        latency,
        ..Resolved::default()
    };
    res.reindex_latency();
    res.lat_index.set_annotations(rows);
    res
}

fn row(v: u32, clock: u32, rf: Rf, el: El, value: f64) -> AnnotRow {
    AnnotRow {
        vertex: VertexId(v),
        clock: ClockId(clock),
        rf,
        el,
        value,
    }
}

fn lat(target: crate::cons::Target, clock: Option<ClockId>, value: f64) -> crate::cons::Latency {
    crate::cons::Latency {
        target,
        clock,
        source: false,
        rf: Rf::Rise,
        el: El::Late,
        value,
    }
}

fn net_lat(res: &Resolved, pin: Option<u32>, rf: Rf, el: El) -> f64 {
    crate::checks::network_latency(res, pin.map(VertexId), ClockId(0), rf, el)
}

#[test]
fn an_annotation_wins_over_the_latency_of_the_pin_and_of_the_clock() {
    use crate::cons::Target;
    let res = res_with(
        vec![row(4, 0, Rf::Rise, El::Late, 11.0)],
        vec![
            lat(Target::Clock(ClockId(0)), None, 3.0),
            lat(Target::Pin(VertexId(4)), None, 7.0),
        ],
    );
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Late), 11.0);
}

#[test]
fn the_latency_of_the_pin_wins_over_the_clock_without_an_annotation() {
    use crate::cons::Target;
    let res = res_with(
        vec![row(4, 0, Rf::Rise, El::Late, 11.0)],
        vec![
            lat(Target::Clock(ClockId(0)), None, 3.0),
            lat(Target::Pin(VertexId(5)), None, 7.0),
        ],
    );
    // Pin 5 has its own row, pin 6 only the clock's, pin 4 the annotation.
    assert_eq!(net_lat(&res, Some(5), Rf::Rise, El::Late), 7.0);
    assert_eq!(net_lat(&res, Some(6), Rf::Rise, El::Late), 3.0);
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Late), 11.0);
}

#[test]
fn the_latency_of_the_clock_and_then_zero_are_the_rest() {
    use crate::cons::Target;
    let res = res_with(vec![], vec![lat(Target::Clock(ClockId(0)), None, 3.0)]);
    assert_eq!(net_lat(&res, Some(9), Rf::Rise, El::Late), 3.0);
    assert_eq!(net_lat(&res, Some(9), Rf::Fall, El::Late), 0.0);
    assert_eq!(net_lat(&res, Some(9), Rf::Rise, El::Early), 0.0);
}

#[test]
fn an_annotation_is_for_its_clock_edge_and_kind_only() {
    let res = res_with(vec![row(4, 0, Rf::Rise, El::Late, 11.0)], vec![]);
    assert_eq!(net_lat(&res, Some(4), Rf::Fall, El::Late), 0.0);
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Early), 0.0);
    assert_eq!(
        crate::checks::network_latency(&res, Some(VertexId(4)), ClockId(1), Rf::Rise, El::Late),
        0.0
    );
    assert_eq!(net_lat(&res, Some(5), Rf::Rise, El::Late), 0.0);
}

#[test]
fn the_latency_of_the_constraints_leaves_the_annotation_out() {
    use crate::cons::Target;
    let res = res_with(
        vec![row(4, 0, Rf::Rise, El::Late, 11.0)],
        vec![
            lat(Target::Clock(ClockId(0)), None, 3.0),
            lat(Target::Pin(VertexId(5)), None, 7.0),
        ],
    );
    let c = |p: u32| res.constraint_latency(Some(VertexId(p)), ClockId(0), Rf::Rise, El::Late);
    assert_eq!((c(4), c(5), c(6)), (3.0, 7.0, 3.0));
    assert_eq!(
        res.constraint_latency(None, ClockId(0), Rf::Rise, El::Late),
        3.0
    );
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Late), 11.0);
}

#[test]
fn an_annotation_is_no_latency_at_ports() {
    let res = res_with(vec![row(4, 0, Rf::Rise, El::Late, 11.0)], vec![]);
    assert_eq!(net_lat(&res, None, Rf::Rise, El::Late), 0.0);
}

#[test]
fn a_negative_latency_is_kept() {
    let res = res_with(vec![row(4, 0, Rf::Rise, El::Late, -42.5)], vec![]);
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Late), -42.5);
}

#[test]
fn the_last_of_two_rows_of_one_key_wins() {
    let res = res_with(
        vec![
            row(4, 0, Rf::Rise, El::Late, 1.0),
            row(4, 0, Rf::Rise, El::Late, 2.0),
        ],
        vec![],
    );
    assert_eq!(net_lat(&res, Some(4), Rf::Rise, El::Late), 2.0);
    assert_eq!(res.lat_index.annotations().len(), 1);
}

/// A pin of a propagated clock has its propagated value, whatever the table says.
#[test]
fn a_propagated_value_wins_over_an_annotation() {
    let plain = design(REG, REG_PORTS);
    let sdc = format!("{HEAD}{IO}set_propagated_clock [get_clocks clk]\n");
    let (mut t0, _) = timer(&plain, &sdc);
    let base = slacks(&mut t0, "u_ff2/D");
    let snap = snap_with(REG, REG_PORTS, all4("u_ff1", "CK", "clk", 300.0));
    let (mut t, _) = timer(&snap, &sdc);
    assert_eq!(bits(slacks(&mut t, "u_ff2/D")), bits(base));
    // The same table moves an ideal clock.
    let ideal = format!("{HEAD}{IO}");
    let (mut t1, _) = timer(&snap, &ideal);
    assert_ne!(bits(slacks(&mut t1, "u_ff2/D")), bits(base));
}

/// The source latency stays and adds to the annotation.
#[test]
fn the_source_latency_adds_to_an_annotation() {
    let src = "set_clock_latency -source 10 [get_clocks clk]\n";
    let snap = snap_with(REG, REG_PORTS, all4("u_ff1", "CK", "clk", 20.0));
    let (mut a, _) = timer(&snap, &format!("{HEAD}{IO}{src}"));
    let (mut b, _) = timer(
        &design(REG, REG_PORTS),
        &format!("{HEAD}{IO}{src}set_clock_latency 20 [get_pins u_ff1/CK]\n"),
    );
    for pin in ["u_ff2/D", "u_ff1/D"] {
        assert_eq!(
            bits(slacks(&mut a, pin)),
            bits(slacks(&mut b, pin)),
            "{pin}"
        );
    }
}

// The same timing as `set_clock_latency`.

#[test]
fn an_annotated_flop_pin_gives_the_slack_of_set_clock_latency_on_the_pin() {
    for (pin, v) in [("u_ff1", 20.0), ("u_ff2", 30.0), ("u_ff2", -35.0)] {
        let snap = snap_with(REG, REG_PORTS, all4(pin, "CK", "clk", v));
        let (mut a, _) = timer(&snap, &format!("{HEAD}{IO}"));
        let (mut b, _) = timer(
            &design(REG, REG_PORTS),
            &format!("{HEAD}{IO}set_clock_latency {v} [get_pins {pin}/CK]\n"),
        );
        for p in ["u_ff2/D", "u_ff1/D", "dout"] {
            assert_eq!(
                bits(slacks(&mut a, p)),
                bits(slacks(&mut b, p)),
                "{pin} {v} {p}"
            );
        }
    }
}

#[test]
fn an_annotated_clock_gate_gives_the_slack_of_set_clock_latency_on_its_pin() {
    let sdc = format!("{HEAD}{IO}");
    let (mut base, _) = timer(&design(GATED, REG_PORTS), &sdc);
    let before = slacks(&mut base, "u_g/GATE");
    for v in [60.0, -80.0] {
        let snap = snap_with(GATED, REG_PORTS, all4("u_g", "CLK", "clk", v));
        let (mut a, _) = timer(&snap, &sdc);
        let (mut b, _) = timer(
            &design(GATED, REG_PORTS),
            &format!("{sdc}set_clock_latency {v} [get_pins u_g/CLK]\n"),
        );
        for p in ["u_g/GATE", "u_ff/D", "u_en/D"] {
            assert_eq!(bits(slacks(&mut a, p)), bits(slacks(&mut b, p)), "{v} {p}");
        }
        assert_ne!(bits(slacks(&mut a, "u_g/GATE")), bits(before), "{v}");
    }
}

// The local update.

struct Rig {
    db: Db,
    t: Timer,
    k: TimingKnobs,
}

impl Rig {
    fn new(insts: Insts, entries: Vec<Entry>) -> Rig {
        let k = TimingKnobs {
            check_full: true,
            ..knobs()
        };
        Rig::with(insts, entries, &format!("{HEAD}{IO}"), k)
    }

    /// A rig with the constraints `sdc` and the knobs `k`.
    fn with(insts: Insts, entries: Vec<Entry>, sdc: &str, k: TimingKnobs) -> Rig {
        let mut db = design_db(insts, REG_PORTS);
        if !entries.is_empty() {
            set_table(&mut db, entries);
        }
        let mut x = db.begin();
        x.add_constraints("t.sdc", "default", crate::timer::tests::parse(sdc).cmds)
            .unwrap();
        let _ = x.commit("sdc");
        let job = Job::new(None);
        let (mut t, _) = Timer::from_db_committed(&db, &k, &WireKnobs::default(), &job).unwrap();
        t.update(&job).unwrap();
        Rig { db, t, k }
    }

    fn sync(&mut self) -> Result<(), String> {
        self.t
            .sync_db(&self.db, &Job::new(None))
            .map_err(|e| format!("{} {}", e.code().as_str(), e.message))
    }

    fn fresh(&self) -> Timer {
        let job = Job::new(None);
        let (mut t, _) =
            Timer::from_db_committed(&self.db, &self.k, &WireKnobs::default(), &job).unwrap();
        t.update(&job).unwrap();
        t
    }

    fn slacks(&mut self, pin: &str) -> [[f64; 2]; 2] {
        slacks(&mut self.t, pin)
    }

    fn assert_fresh(&mut self) {
        let mut f = self.fresh();
        for p in ["u_g/GATE", "u_ff/D", "u_en/D", "dout"] {
            assert_eq!(bits(self.slacks(p)), bits(slacks(&mut f, p)), "{p}");
        }
    }

    fn set(&mut self, entries: Vec<Entry>) {
        set_table(&mut self.db, entries);
    }
}

#[test]
fn entries_added_changed_and_removed_are_a_local_update_equal_to_a_fresh_timer() {
    let mut r = Rig::new(GATED, vec![]);
    let none = bits(r.slacks("u_g/GATE"));
    // Added.
    r.set(all4("u_g", "CLK", "clk", 40.0));
    r.sync().unwrap();
    let added = bits(r.slacks("u_g/GATE"));
    assert_ne!(added, none);
    r.assert_fresh();
    // Changed.
    r.set(all4("u_g", "CLK", "clk", -15.0));
    r.sync().unwrap();
    assert_ne!(bits(r.slacks("u_g/GATE")), added);
    r.assert_fresh();
    // The launch side: the flop that launches the enable.
    let mut e = all4("u_g", "CLK", "clk", -15.0);
    e.extend(all4("u_en", "CK", "clk", 25.0));
    r.set(e);
    r.sync().unwrap();
    r.assert_fresh();
    // Removed.
    let mut x = r.db.begin();
    x.remove_extension(&LATENCY_ANNOTATIONS);
    let _ = x.commit("remove");
    r.sync().unwrap();
    assert_eq!(bits(r.slacks("u_g/GATE")), none);
    r.assert_fresh();
    let s = r.t.incr_stats();
    assert_eq!(s.rebuilds, 0, "{s:?}");
    assert_eq!(s.annot_updates, 4, "{s:?}");
    assert!(s.annot_marks > 0, "{s:?}");
}

/// The marks of the pins are needed: without them the timer differs from a fresh one.
#[test]
fn a_change_of_an_entry_that_marks_nothing_fails_the_check() {
    let mut r = Rig::new(GATED, vec![]);
    r.set(all4("u_g", "CLK", "clk", 40.0));
    let _on = set(Fault::AnnotNotMarked);
    let e = r.sync().expect_err("the hook left the sync as it was");
    assert!(e.starts_with("TIM0601"), "{e}");
}

// The notes.

#[test]
fn an_entry_without_a_pin_or_a_clock_is_a_note_with_the_count() {
    let mut e = all4("u_g", "CLK", "clk", 1.0);
    e.extend(all4("u_gone", "CLK", "clk", 1.0));
    e.extend(all4("u_g", "NOPIN", "clk", 1.0));
    e.extend(all4("u_g", "CLK", "other", 1.0));
    let snap = snap_with(GATED, REG_PORTS, e);
    let (mut t, notes) = timer(&snap, &format!("{HEAD}{IO}"));
    let pin = notes
        .iter()
        .find(|d| d.code().as_str() == "TIM0289")
        .unwrap();
    assert!(
        pin.message.starts_with("8 latency annotations"),
        "{}",
        pin.message
    );
    assert!(
        pin.message.contains("u_g/NOPIN, u_gone/CLK"),
        "{}",
        pin.message
    );
    let clock = notes
        .iter()
        .find(|d| d.code().as_str() == "TIM0290")
        .unwrap();
    assert!(
        clock.message.starts_with("4 latency annotations"),
        "{}",
        clock.message
    );
    assert!(
        clock.message.contains("other on u_g/CLK"),
        "{}",
        clock.message
    );
    // The entries that resolve still count.
    let (mut b, _) = timer(
        &design(GATED, REG_PORTS),
        &format!("{HEAD}{IO}set_clock_latency 1 [get_pins u_g/CLK]\n"),
    );
    assert_eq!(
        bits(slacks(&mut t, "u_g/GATE")),
        bits(slacks(&mut b, "u_g/GATE"))
    );
}

#[test]
fn the_notes_follow_the_table_after_a_sync() {
    let mut r = Rig::new(GATED, all4("u_gone", "CLK", "clk", 1.0));
    let count = |t: &Timer, code: &str| {
        t.build_notes()
            .iter()
            .filter(|d| d.code().as_str() == code)
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(count(&r.t, "TIM0289").len(), 1);
    r.set(all4("u_g", "CLK", "clk", 1.0));
    r.sync().unwrap();
    assert_eq!(count(&r.t, "TIM0289").len(), 0);
    assert_eq!(count(&r.t, "TIM0290").len(), 0);
    let mut e = all4("u_g", "CLK", "nope", 1.0);
    e.truncate(2);
    r.set(e);
    r.sync().unwrap();
    assert!(count(&r.t, "TIM0290")[0].starts_with("2 latency annotations"));
    r.assert_fresh();
}

// The stored form.

fn registry() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&LATENCY_ANNOTATIONS).unwrap();
    r
}

fn sample() -> Vec<Entry> {
    let mut e = all4("u_g", "CLK", "clk", -12.5);
    e.extend(all4("u_en", "CK", "clk", 25.0));
    e.push(Entry::absolute(
        ClockSinkKey::new("a/b/u_x", "CLK"),
        "clk2",
        Rf::Fall,
        El::Late,
        Writer::User,
        -0.0,
    ));
    e
}

/// The bytes of every section of the extension.
fn section_bytes(ext: &dyn Extension) -> Vec<(String, Vec<u8>)> {
    ext.sections()
        .unwrap()
        .iter()
        .map(|s| {
            let want = s.rows * s.kind.size() as u64;
            let mut out = Vec::new();
            let mut i = 0;
            while (out.len() as u64) < want {
                out.extend((s.chunk)(i));
                i += 1;
            }
            (s.name.to_owned(), out)
        })
        .collect()
}

fn roundtrip(db: &Db) -> Db {
    let dir = tempfile::tempdir().unwrap();
    let w = write(
        db,
        CheckpointHash::root(b"annot"),
        "t",
        craft_api::fact::FactSet::new(),
        &dir.path().join("a.sccp"),
    )
    .unwrap();
    read_owned(&w.file, &registry()).unwrap().0
}

fn stored(db: &Db) -> Arc<dyn Extension> {
    db.snapshot().design.extensions[LATENCY_ANNOTATIONS.name].clone()
}

#[test]
fn checkpoint_and_resume_are_bit_identical() {
    let mut db = design_db(GATED, REG_PORTS);
    set_table(&mut db, sample());
    // The checkpoint of the table alone: the cells of the tests have no library files.
    let mut alone = Db::new();
    set_table(&mut alone, sample());
    let back = roundtrip(&alone);
    let (a, b) = (stored(&db), stored(&back));
    assert!(a.content_eq(&*b));
    assert_eq!(section_bytes(&*a), section_bytes(&*b));
    // The value of `-0.0` is stored as `0.0`.
    let e = b.downcast_ref::<LatencyAnnotations>().unwrap().entries();
    assert!(e.iter().all(|e| e.value.to_bits() != (-0.0f64).to_bits()));
    assert_eq!(e.len(), 9);
    // The timer of the resumed design gives the same slacks.
    let sdc = format!("{HEAD}{IO}");
    let mut resumed = design_db(GATED, REG_PORTS);
    let mut x = resumed.begin();
    x.set_extension(b.clone())
        .unwrap_or_else(|_| unreachable!());
    let _ = x.commit("resume");
    let (mut t1, _) = timer_with(&db.snapshot(), &sdc, &knobs()).unwrap();
    let (mut t2, _) = timer_with(&resumed.snapshot(), &sdc, &knobs()).unwrap();
    for p in ["u_g/GATE", "u_ff/D"] {
        assert_eq!(bits(slacks(&mut t1, p)), bits(slacks(&mut t2, p)));
    }
}

#[test]
fn the_keys_survive_uniquify_and_compaction() {
    let mut db = design_db(GATED, REG_PORTS);
    set_table(&mut db, sample());
    let before = stored(&db);
    let mut x = db.begin();
    craft_db::uniquify::uniquify(&mut x).unwrap();
    let _ = x.commit("uniquify");
    db.compact().unwrap();
    let after = stored(&db);
    assert!(before.content_eq(&*after));
    assert_eq!(section_bytes(&*before), section_bytes(&*after));
}

/// What the write and the read of a table that `f` broke say: the error, or "loaded".
#[allow(
    clippy::many_single_char_names,
    reason = "t is the table, x a transaction, w the written file"
)]
fn broken(f: impl FnOnce(&mut LatencyAnnotations)) -> String {
    let mut t = LatencyAnnotations::from_entries(sample()).unwrap();
    f(&mut t);
    let mut db = Db::new();
    let mut x = db.begin();
    x.set_extension(Arc::new(t)).unwrap();
    let _ = x.commit("x");
    let dir = tempfile::tempdir().unwrap();
    let w = write(
        &db,
        CheckpointHash::root(b"annot"),
        "t",
        craft_api::fact::FactSet::new(),
        &dir.path().join("a.sccp"),
    );
    let w = match w {
        Ok(w) => w,
        Err(e) => return e.to_string(),
    };
    match read_owned(&w.file, &registry()) {
        Ok(_) => "loaded".to_owned(),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_malformed_section_is_an_error_and_never_a_panic() {
    assert_eq!(broken(|_| {}), "loaded");
    #[allow(clippy::type_complexity, reason = "a list of mutations of a table")]
    let cases: Vec<(&str, Box<dyn FnOnce(&mut LatencyAnnotations)>)> = vec![
        ("an index beyond the pool", Box::new(|t| t.inst.set(0, 999))),
        ("an edge that is no edge", Box::new(|t| t.rf.set(0, 2))),
        ("a kind that does not exist", Box::new(|t| t.kind.set(0, 1))),
        (
            "a writer that does not exist",
            Box::new(|t| t.writer.set(0, 3)),
        ),
        (
            "a value that is not finite",
            Box::new(|t| t.value.set(0, f64::NAN.to_bits())),
        ),
        (
            "a negative zero",
            Box::new(|t| t.value.set(0, (-0.0f64).to_bits())),
        ),
        (
            "a row twice",
            Box::new(|t| {
                t.inst.set(1, *t.inst.get(0));
                t.pin.set(1, *t.pin.get(0));
                t.clock.set(1, *t.clock.get(0));
                t.rf.set(1, *t.rf.get(0));
                t.el.set(1, *t.el.get(0));
            }),
        ),
        (
            "columns of other lengths",
            Box::new(|t| {
                t.writer.push(0);
            }),
        ),
        (
            "a pool that is not sorted",
            Box::new(|t| {
                let a = t.pool.get(0).clone();
                let b = t.pool.get(1).clone();
                t.pool.set(0, b);
                t.pool.set(1, a);
            }),
        ),
        (
            "an unused text",
            Box::new(|t| {
                t.pool.push(Arc::from("zzz"));
            }),
        ),
    ];
    for (what, f) in cases {
        let e = broken(f);
        assert_ne!(e, "loaded", "{what} was loaded");
        let want = match what {
            "an index beyond the pool" => "beyond the string pool",
            "an edge that is no edge" => "rf",
            "a kind that does not exist" => "kind",
            "a writer that does not exist" => "writer",
            "a value that is not finite" | "a negative zero" => "value",
            "a row twice" => "sorted by key",
            "columns of other lengths" => "same number of rows",
            "a pool that is not sorted" => "not sorted",
            "an unused text" => "no row uses",
            _ => unreachable!(),
        };
        assert!(e.contains(want), "{what}: {e} lacks {want}");
    }
}

#[test]
fn entries_that_do_not_fit_are_refused() {
    let k = ClockSinkKey::new("a", "b");
    let e = |v: f64| Entry::absolute(k.clone(), "clk", Rf::Rise, El::Late, Writer::User, v);
    assert!(LatencyAnnotations::from_entries(vec![e(f64::INFINITY)]).is_err());
    assert!(LatencyAnnotations::from_entries(vec![e(f64::NAN)]).is_err());
    let empty = Entry::absolute(
        ClockSinkKey::new("", "b"),
        "clk",
        Rf::Rise,
        El::Late,
        Writer::User,
        1.0,
    );
    assert!(LatencyAnnotations::from_entries(vec![empty]).is_err());
    // A key twice keeps the last.
    let t = LatencyAnnotations::from_entries(vec![e(1.0), e(2.0)]).unwrap();
    assert_eq!(t.entries().len(), 1);
    assert_eq!(t.entries()[0].value, 2.0);
    // `with` replaces by key and `without_writer` drops one writer.
    let t = t.with(vec![e(3.0)]).unwrap();
    assert_eq!(t.entries()[0].value, 3.0);
    assert!(t.without_writer(Writer::User).is_empty());
    assert_eq!(t.without_writer(Writer::Estimate).len(), 1);
}

// The thread count.

#[test]
fn the_timing_is_the_same_at_one_and_many_threads() {
    let snap = snap_with(GATED, REG_PORTS, {
        let mut e = all4("u_g", "CLK", "clk", 33.0);
        e.extend(all4("u_ff", "CK", "clk", -9.0));
        e
    });
    let run = |n: usize| {
        craft_kernel::run_at(n, || {
            let (mut t, notes) = timer(&snap, &format!("{HEAD}{IO}"));
            let s: Vec<_> = ["u_g/GATE", "u_ff/D", "u_en/D", "dout"]
                .iter()
                .map(|p| bits(slacks(&mut t, p)))
                .collect();
            (s, notes.len())
        })
        .unwrap()
    };
    assert_eq!(run(1), run(4));
}

// Edits of the topology with entries in the table.

/// A cell to add: instance name, master and pins with their nets.
type NewCell<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);

impl Rig {
    /// Deletes the instances `remove` and adds the cells `add` in one commit; a net no cell
    /// has yet is made.
    fn edit(&mut self, remove: &[&str], add: &[NewCell<'_>]) {
        let snap = self.db.snapshot();
        let d = &snap.design;
        let gone: Vec<craft_core::id::InstId> = (0..d.insts.len())
            .map(craft_core::id::InstId::new)
            .filter(|&i| d.insts.is_alive(i) && remove.contains(&&*d.inst_name(i)))
            .collect();
        assert_eq!(gone.len(), remove.len(), "{remove:?}");
        let libs = d.libs.as_deref().unwrap();
        let mut x = self.db.begin();
        let top = x.design().top.unwrap();
        for i in gone {
            x.delete_inst(i).unwrap();
        }
        for &(name, cell, pins) in add {
            let c = libs.cell(cell).unwrap();
            let i = x
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    name,
                    top,
                    craft_db::MasterRef::LibCell(c),
                )
                .unwrap();
            for &(p, n) in pins {
                let found = {
                    let d = x.design();
                    (0..d.nets.len())
                        .map(craft_core::id::NetId::new)
                        .find(|&k| d.nets.is_alive(k) && d.net_name(k) == n)
                };
                let net = found.unwrap_or_else(|| x.add_net(craft_db::ROOT_SCOPE, n, top).unwrap());
                let pin = x.add_pin(i, p).unwrap();
                x.connect(pin, Some(net)).unwrap();
            }
            x.place(
                i,
                craft_core::geom::Point { x: 500, y: 0 },
                craft_core::geom::Orient::N,
                craft_db::PlaceStatus::Placed,
            )
            .unwrap();
        }
        let _ = x.commit("edit");
    }

    /// The messages of the build notes with `code`.
    fn notes(&self, code: &str) -> Vec<String> {
        self.t
            .build_notes()
            .iter()
            .filter(|d| d.code().as_str() == code)
            .map(|d| d.message.clone())
            .collect()
    }

    /// The timer reads what a fresh one reads at `pins`; `timing.check_full` has compared
    /// every value and the resolved rows at the sync already.
    fn assert_fresh_at(&mut self, pins: &[&str]) {
        let mut f = self.fresh();
        for p in pins {
            assert_eq!(bits(self.slacks(p)), bits(slacks(&mut f, p)), "{p}");
        }
        assert_eq!(rows_of(&self.t), rows_of(&f));
    }
}

/// The annotation rows of the timer by pin name, edge, kind and value.
fn rows_of(t: &Timer) -> Vec<(String, u8, u8, u64)> {
    let mut v: Vec<_> = t
        .res
        .lat_index
        .annotations()
        .iter()
        .map(|r| (t.name(r.vertex), r.rf as u8, r.el as u8, r.value.to_bits()))
        .collect();
    v.sort();
    v
}

fn pins_of(rows: &[(String, u8, u8, u64)]) -> Vec<&str> {
    let mut p: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    p.dedup();
    p
}

const INV_A: &[(&str, &str)] = &[("A", "n_q1"), ("Y", "n_q1b")];
const FF2: &[(&str, &str)] = &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")];
const READ: [&str; 3] = ["u_ff1/D", "u_ff2/D", "dout"];

/// The table of the tests of removal: the clock pin of `u_ff2` and both pins of the inverter,
/// a plain cell a local update may delete.
fn removal_table() -> Vec<Entry> {
    let mut e = all4("u_ff2", "CK", "clk", 30.0);
    e.extend(all4("u_inv", "A", "clk", 11.0));
    e.extend(all4("u_inv", "Y", "clk", 12.0));
    e
}

/// A plain cell with entries at its pins is deleted and another takes its place in the same
/// edit, then the first comes back, as one edit and as two. The rows of the old numbering name
/// vertices that are dead or taken by the new cell: the note counts the entries without a pin,
/// no row is read at the new cell, and the value applies again when the name is back. Every
/// sync is a local update compared with a fresh timer by `timing.check_full`.
#[test]
fn a_removed_cell_with_entries_and_its_return_equal_a_fresh_timer() {
    let mut r = Rig::new(REG, removal_table());
    let first = rows_of(&r.t);
    assert_eq!(first.len(), 12);
    // Removed, and another inverter on the same nets in the same edit.
    r.edit(&["u_inv"], &[("u_inv2", "INV", INV_A)]);
    r.sync().unwrap();
    let n = r.notes("TIM0289");
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].starts_with("8 latency annotations"), "{}", n[0]);
    assert!(n[0].ends_with("first: u_inv/A, u_inv/Y"), "{}", n[0]);
    assert_eq!(pins_of(&rows_of(&r.t)), ["u_ff2/CK"]);
    r.assert_fresh_at(&READ);
    // The first one returns in place of the second.
    r.edit(&["u_inv2"], &[("u_inv", "INV", INV_A)]);
    r.sync().unwrap();
    assert_eq!(r.notes("TIM0289"), Vec::<String>::new());
    assert_eq!(rows_of(&r.t), first);
    r.assert_fresh_at(&READ);
    // Removed alone, then a cell on the freed slots in the next edit, then the name again.
    r.edit(&["u_inv"], &[]);
    r.sync().unwrap();
    assert!(r.notes("TIM0289")[0].starts_with("8 latency annotations"));
    r.assert_fresh_at(&["u_ff1/D"]);
    r.edit(&[], &[("u_inv3", "INV", INV_A)]);
    r.sync().unwrap();
    assert_eq!(pins_of(&rows_of(&r.t)), ["u_ff2/CK"]);
    r.assert_fresh_at(&READ);
    r.edit(&["u_inv3"], &[("u_inv", "INV", INV_A)]);
    r.sync().unwrap();
    assert_eq!(r.notes("TIM0289"), Vec::<String>::new());
    assert_eq!(rows_of(&r.t), first);
    r.assert_fresh_at(&READ);
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.topology), (0, 5), "{s:?}");
}

/// A cell with a clock pin is no plain cell: its removal and its return build the timer again,
/// and the entries of its pin are resolved again by the build.
#[test]
fn a_removed_flop_with_an_entry_and_its_return_rebuild_and_equal_a_fresh_timer() {
    let mut r = Rig::new(REG, removal_table());
    let first = rows_of(&r.t);
    r.edit(&["u_ff2"], &[]);
    r.sync().unwrap();
    let n = r.notes("TIM0289");
    assert!(n[0].starts_with("4 latency annotations"), "{n:?}");
    assert!(n[0].ends_with("first: u_ff2/CK"), "{n:?}");
    r.edit(&[], &[("u_ff2", "DFF", FF2)]);
    r.sync().unwrap();
    assert_eq!(r.notes("TIM0289"), Vec::<String>::new());
    assert_eq!(rows_of(&r.t), first);
    let mut f = r.fresh();
    assert_eq!(bits(r.slacks("u_ff2/D")), bits(slacks(&mut f, "u_ff2/D")));
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_topology), (2, 2), "{s:?}");
}

/// The knobs of a timer that renumbers in place at every topology edit: no spare slots and no
/// overflow.
fn renumbering() -> TimingKnobs {
    TimingKnobs {
        check_full: true,
        level_spare: 0.0,
        overflow_rebuild: 0.0,
        ..knobs()
    }
}

fn renumbering_rig(entries: Vec<Entry>) -> Rig {
    Rig::with(REG, entries, &format!("{HEAD}{IO}"), renumbering())
}

/// A chain of two inverters on the data input: new pins past the last
/// range of each level, so the sync renumbers in place.
const CHAIN: &[NewCell<'static>] = &[
    ("u_c1", "INV", &[("A", "n_d"), ("Y", "n_c1")]),
    ("u_c2", "INV", &[("A", "n_c1"), ("Y", "n_c2")]),
];

/// The vertices are renumbered in place while the table has rows and the table does not
/// change and no name moves: the rows alone follow their pins. Without the renumbering of the
/// rows the resolved names differ from those of a fresh timer.
#[test]
fn renumbered_vertices_keep_the_rows_with_their_pins() {
    let mut e = all4("u_ff1", "CK", "clk", -20.0);
    e.extend(all4("u_ff2", "CK", "clk", 30.0));
    e.extend(all4("u_inv", "A", "clk", 11.0));
    // The chain pushes pins behind it to later slots of the layout.
    e.extend(all4("u_ff2", "D", "clk", 3.0));
    let mut r = renumbering_rig(e);
    let before = rows_of(&r.t);
    let pins = ["u_ff1/CK", "u_ff2/CK", "u_inv/A", "u_ff2/D"];
    let slots = |r: &Rig| pins.map(|p| r.t.vertex(p).unwrap());
    let moved = slots(&r);
    r.edit(&[], CHAIN);
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.topology, s.renumbers), (0, 1, 1), "{s:?}");
    assert_eq!(s.annot_updates, 0, "{s:?}");
    assert_ne!(slots(&r), moved, "no pin changed its vertex");
    assert_eq!(rows_of(&r.t), before);
    r.assert_fresh_at(&["u_ff1/D", "u_ff2/D", "dout"]);
}

/// The table changes in the sync that renumbers, and a cell with an entry is added in it: the
/// rows of the new table are resolved on the new numbering, and the pins of the changed rows
/// are marked on it.
#[test]
fn a_changed_table_and_an_added_cell_in_a_renumbering_sync_equal_a_fresh_timer() {
    let mut r = renumbering_rig(all4("u_ff2", "CK", "clk", 30.0));
    let none = bits(r.slacks("u_ff2/D"));
    r.edit(&[], CHAIN);
    let mut e = all4("u_ff2", "CK", "clk", -50.0);
    e.extend(all4("u_ff1", "CK", "clk", 25.0));
    e.extend(all4("u_c2", "A", "clk", 5.0));
    r.set(e);
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (0, 1), "{s:?}");
    assert_eq!(s.annot_updates, 1, "{s:?}");
    assert_ne!(bits(r.slacks("u_ff2/D")), none);
    assert_eq!(pins_of(&rows_of(&r.t)), ["u_c2/A", "u_ff1/CK", "u_ff2/CK"]);
    r.assert_fresh_at(&READ);
}

/// A cell with entries is removed in the sync that renumbers: its rows name slots that are
/// gone in the new layout. They are left out with the note and no mark names them.
#[test]
fn a_removal_in_a_renumbering_sync_leaves_no_row_on_a_dead_slot() {
    let mut r = renumbering_rig(removal_table());
    r.edit(&["u_inv"], CHAIN);
    r.sync().unwrap();
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.renumbers), (0, 1), "{s:?}");
    assert!(r.notes("TIM0289")[0].starts_with("8 latency annotations"));
    assert_eq!(pins_of(&rows_of(&r.t)), ["u_ff2/CK"]);
    r.assert_fresh_at(&["u_ff1/D"]);
    // The cells come back on the same names.
    r.edit(&["u_c1", "u_c2"], &[("u_inv", "INV", INV_A)]);
    r.sync().unwrap();
    assert_eq!(r.notes("TIM0289"), Vec::<String>::new());
    assert_eq!(rows_of(&r.t).len(), 12);
    r.assert_fresh_at(&READ);
}

/// The renumbering waits for the end of a partial update: the sync resolves on the numbering
/// of the graph as it is, and the rows follow when the renumbering runs.
#[test]
fn the_rows_follow_a_renumbering_that_waits_for_the_end_of_a_partial_update() {
    let mut r = renumbering_rig(removal_table());
    let end = r.t.graph().vlevel[r.t.vertex("u_inv/A").unwrap().0 as usize] + 1;
    let job = Job::new(None);
    r.t.forward_partial_until(end, &job).unwrap();
    assert!(r.t.is_partial());
    r.edit(&[], CHAIN);
    let mut e = removal_table();
    e.extend(all4("u_c1", "Y", "clk", 7.0));
    r.set(e);
    r.sync().unwrap();
    assert_eq!(r.t.incr_stats().renumbers, 0, "deferred while partial");
    assert!(r.t.graph().overflow_len() > 0);
    r.edit(&["u_inv"], &[]);
    r.sync().unwrap();
    r.t.end_partial(&job).unwrap();
    assert_eq!(r.t.incr_stats().renumbers, 1);
    assert_eq!(r.t.graph().overflow_len(), 0);
    assert_eq!(pins_of(&rows_of(&r.t)), ["u_c1/Y", "u_ff2/CK"]);
    r.assert_fresh_at(&["u_ff1/D"]);
}

// The clocks and the propagated pins.

/// The clocks change their numbers: the constraints take a virtual clock away that came before
/// `clk`, so `clk` is clock 0 after being clock 1. The change of the constraints builds the
/// timer again, and the rows are resolved on the new numbers: the value still applies.
#[test]
fn rows_follow_their_clock_when_the_clock_changes_its_number() {
    let with_virtual = format!("create_clock -name vclk -period 500\n{HEAD}{IO}");
    let mut r = Rig::with(
        REG,
        all4("u_ff2", "CK", "clk", 30.0),
        &with_virtual,
        TimingKnobs {
            check_full: true,
            ..knobs()
        },
    );
    let name = |r: &Rig, i: usize| r.t.res.clocks[i].name.clone();
    assert_eq!(
        (name(&r, 0), name(&r, 1)),
        ("vclk".to_owned(), "clk".to_owned())
    );
    assert!(
        r.t.res
            .lat_index
            .annotations()
            .iter()
            .all(|a| a.clock == ClockId(1))
    );
    let with = bits(r.slacks("u_ff2/D"));
    let set = |r: &mut Rig, sdc: &str| {
        let mut x = r.db.begin();
        x.set_constraints("t.sdc", "default", crate::timer::tests::parse(sdc).cmds)
            .unwrap();
        let _ = x.commit("sdc");
        r.sync().unwrap();
    };
    set(&mut r, &format!("{HEAD}{IO}"));
    assert_eq!(name(&r, 0), "clk");
    assert!(
        r.t.res
            .lat_index
            .annotations()
            .iter()
            .all(|a| a.clock == ClockId(0))
    );
    assert_eq!(r.t.res.lat_index.annotations().len(), 4);
    let mut f = r.fresh();
    assert_eq!(bits(r.slacks("u_ff2/D")), bits(slacks(&mut f, "u_ff2/D")));
    assert_eq!(rows_of(&r.t), rows_of(&f));
    assert_eq!(bits(r.slacks("u_ff2/D")), with);
    // The virtual clock comes back in front of it.
    set(&mut r, &with_virtual);
    assert!(
        r.t.res
            .lat_index
            .annotations()
            .iter()
            .all(|a| a.clock == ClockId(1))
    );
    let mut f = r.fresh();
    assert_eq!(bits(r.slacks("u_ff2/D")), bits(slacks(&mut f, "u_ff2/D")));
    assert_eq!(bits(r.slacks("u_ff2/D")), with);
    let s = r.t.incr_stats();
    assert_eq!((s.rebuilds, s.rebuilds_constraints), (2, 2), "{s:?}");
}

/// `set_propagated_clock` on one pin: an annotation at that pin has no effect, one at another
/// pin of the same clock has, and gives the slack of `set_clock_latency` there.
#[test]
fn an_annotation_at_a_propagated_pin_has_no_effect_and_one_at_another_pin_has() {
    let sdc = format!("{HEAD}{IO}set_propagated_clock [get_pins u_ff1/CK]\n");
    let pins = ["u_ff1/D", "u_ff2/D", "dout"];
    let read = |snap: &craft_db::Snapshot, sdc: &str| {
        let (mut t, _) = timer(snap, sdc);
        pins.map(|p| bits(slacks(&mut t, p)))
    };
    let plain = design(REG, REG_PORTS);
    let base = read(&plain, &sdc);
    let at_propagated = snap_with(REG, REG_PORTS, all4("u_ff1", "CK", "clk", 300.0));
    assert_eq!(read(&at_propagated, &sdc), base);
    let at_other = snap_with(REG, REG_PORTS, all4("u_ff2", "CK", "clk", 300.0));
    let moved = read(&at_other, &sdc);
    assert_ne!(moved, base);
    let by_constraint = read(
        &plain,
        &format!("{sdc}set_clock_latency 300 [get_pins u_ff2/CK]\n"),
    );
    assert_eq!(moved, by_constraint);
    // Without the propagated pin the annotation at `u_ff1/CK` moves the timing.
    let ideal = format!("{HEAD}{IO}");
    assert_ne!(read(&at_propagated, &ideal), read(&plain, &ideal));
}
