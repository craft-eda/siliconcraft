//! The latency annotations: the precedence at a pin, the same timing as `set_clock_latency`, the
//! local update, the notes, the stored form and the thread count. The designs have no library
//! files: the cells of `timer_tests`.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use sc_db::checkpoint::{CheckpointHash, read_owned, write};
use sc_db::{Db, Extension, PortDir, SectionRegistry};
use sc_kernel::Job;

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

fn snap_with(insts: Insts, ports: Ports, entries: Vec<Entry>) -> sc_db::Snapshot {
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
        let mut db = design_db(insts, REG_PORTS);
        if !entries.is_empty() {
            set_table(&mut db, entries);
        }
        let k = TimingKnobs {
            check_full: true,
            ..knobs()
        };
        let mut x = db.begin();
        x.add_constraints(
            "t.sdc",
            "default",
            crate::timer::tests::parse(&format!("{HEAD}{IO}")).cmds,
        )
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
        sc_api::fact::FactSet::new(),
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
    sc_db::uniquify::uniquify(&mut x).unwrap();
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
        sc_api::fact::FactSet::new(),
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
        sc_kernel::run_at(n, || {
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
