//! `timing.wire = table` reaches the timer of every command area that builds one on a placed
//! design (needs `SC_SKY130_HD`): the source of the tables that the job carries is asked once
//! by the command, and the command fails with the answer of the source. A command that leaves
//! the setting out (forces `steiner`, or builds its timer without the knobs) gets no request
//! and the test fails. The library of the test has no extraction tables, so the real source
//! is the error `APP1482`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_api::diag::Diagnostic;
use craft_api::knob::KnobValue;
use craft_kernel::{Ctx, Job};
use serde_json::json;

use super::opt_repair_timing::start;
use super::synth_check::call;

/// A source that counts the requests and refuses them with `APP1488`.
#[derive(Default)]
struct Refuse(AtomicUsize);

impl sc_timing::TableSource for Refuse {
    fn table(
        &self,
        _: &craft_db::Snapshot,
        _: &sc_timing::TimingKnobs,
        _: &Job,
    ) -> Result<Arc<sc_timing::para::TableWire>, Diagnostic> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(Diagnostic::new(
            sc_app::codes::WIRE_TABLE_BUILD,
            "refused by the test",
        ))
    }
}

fn give(c: &mut Ctx, source: Arc<dyn sc_timing::TableSource>) {
    c.env
        .job
        .set_source(Some(Arc::new(sc_timing::TableSources(source))));
}

fn table(c: &mut Ctx) {
    c.env
        .knobs
        .insert("timing.wire".to_owned(), KnobValue::Str("table".into()));
}

/// One command per area, with its parameters: the timing queries, the SPEF writer and the
/// repair of `optimize`.
fn commands(dir: &std::path::Path) -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("timing.summary", json!({})),
        ("timing.slack", json!({"pin": "d/A"})),
        ("timing.paths", json!({"check": "setup", "count": 1})),
        ("timing.drc", json!({})),
        (
            "io.write_spef",
            json!({"path": dir.join("t.spef").display().to_string()}),
        ),
        ("optimize", json!({"phases": ["setup"]})),
    ]
}

#[test]
fn every_command_that_builds_a_timer_asks_for_the_table() {
    let dir = tempfile::tempdir().unwrap();
    for (id, params) in commands(dir.path()) {
        let (reg, mut c) = start(dir.path(), 4, 1.0, "");
        table(&mut c);
        let refuse = Arc::new(Refuse::default());
        give(&mut c, refuse.clone());
        let e = call(&reg, &mut c, id, params).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1488", "{id}: {}", e.message);
        assert!(
            refuse.0.load(Ordering::Relaxed) >= 1,
            "{id} asked no source"
        );
    }
}

#[test]
fn steiner_asks_for_no_table() {
    let dir = tempfile::tempdir().unwrap();
    for (id, params) in commands(dir.path()) {
        let (reg, mut c) = start(dir.path(), 4, 1.0, "");
        let refuse = Arc::new(Refuse::default());
        give(&mut c, refuse.clone());
        call(&reg, &mut c, id, params).unwrap();
        assert_eq!(refuse.0.load(Ordering::Relaxed), 0, "{id}");
    }
}

/// The library of the test has no extraction tables: the real source says how to get them.
#[test]
fn a_library_without_tables_is_app1482() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 4, 1.0, "");
    table(&mut c);
    let tables = sc_app::wire_table::AppTables::new(&c.env.knobs).unwrap();
    give(&mut c, Arc::new(tables));
    let e = call(&reg, &mut c, "timing.summary", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1482", "{}", e.message);
    assert!(e.message.contains("rcx_rules"), "{}", e.message);
    assert!(e.message.contains("lib.build"), "{}", e.message);
}

/// The pattern routes of the table read `route.estimate`. A command that leaves the namespace
/// out refuses the knobs in its step (`APP0206`) and takes the default reserve when the flow
/// sets them for all steps.
#[test]
fn every_command_of_the_wire_knobs_reads_the_reserve_of_the_pattern_routes() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _) = start(dir.path(), 4, 1.0, "");
    let timers: Vec<_> = reg
        .commands()
        .map(craft_api::command::ErasedCommand::meta)
        .filter(|m| m.knobs.contains(&"timing") && m.knobs.contains(&"wire"))
        .collect();
    for id in ["cts.annotate", "optimize", "power.report", "timing.report"] {
        assert!(timers.iter().any(|m| m.id == id), "{id} is not covered");
    }
    let missing: Vec<&str> = timers
        .iter()
        .filter(|m| !m.knobs.contains(&"route.estimate"))
        .map(|m| m.id)
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}
