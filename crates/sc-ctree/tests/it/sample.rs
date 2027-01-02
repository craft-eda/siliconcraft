//! A small clock network with every role, and its adoption.
#![allow(dead_code, reason = "shared by the test modules")]

use std::sync::Arc;

use craft_core::id::{InstId, NetId, PortId};
use craft_db::{Db, PortDir};
use sc_ctree::{ClockSource, ClockTreeRecord, Obj, UserData};

use crate::common::{World, cell};

/// The cells and nets of [`build`].
pub struct Sample {
    pub db: Db,
    pub clk_port: PortId,
    pub clk: NetId,
    pub n0: NetId,
    pub n1: NetId,
    pub gclk: NetId,
    pub d: NetId,
    pub spare: NetId,
    pub b0: InstId,
    pub i0: InstId,
    pub g0: InstId,
    pub r: [InstId; 4],
    pub clk_out: PortId,
}

/// `clk` drives buffer `b0` and the clock pin of `r3`; `b0` drives net `n0` with inverter
/// `i0`, clock gate `g0`, the data pin of `r3` and the output port `clk_out`; `i0` drives `n1`
/// with `r0` and `r1`; `g0` drives `gclk` with `r2`.
pub fn build() -> Sample {
    let mut w = World::new();
    let top = w.top;
    let mut t = w.db.begin();
    // A net before the clock nets, so a compaction that drops it renumbers them.
    let spare = t.add_net(craft_db::ROOT_SCOPE, "spare", top).unwrap();
    let n0 = t.add_net(craft_db::ROOT_SCOPE, "n0", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", top).unwrap();
    let gclk = t.add_net(craft_db::ROOT_SCOPE, "gclk", top).unwrap();
    let d = t.add_net(craft_db::ROOT_SCOPE, "d", top).unwrap();
    let en = t.add_net(craft_db::ROOT_SCOPE, "en", top).unwrap();
    let clk = w.clk;
    let b0 = cell(
        &mut t,
        top,
        "b0",
        "BUF",
        &[("A", Some(clk)), ("X", Some(n0))],
        (100, 0),
    );
    let i0 = cell(
        &mut t,
        top,
        "i0",
        "INV",
        &[("A", Some(n0)), ("X", Some(n1))],
        (200, 0),
    );
    let g0 = cell(
        &mut t,
        top,
        "g0",
        "ICG",
        &[("CLK", Some(n0)), ("GATE", Some(en)), ("GCLK", Some(gclk))],
        (200, 100),
    );
    let r0 = cell(
        &mut t,
        top,
        "r0",
        "DFF",
        &[("CLK", Some(n1)), ("D", Some(d)), ("Q", Some(d))],
        (300, 0),
    );
    let r1 = cell(
        &mut t,
        top,
        "r1",
        "DFF",
        &[("CLK", Some(n1)), ("D", Some(d)), ("Q", None)],
        (300, 50),
    );
    let r2 = cell(
        &mut t,
        top,
        "r2",
        "DFF",
        &[("CLK", Some(gclk)), ("D", Some(d)), ("Q", Some(en))],
        (300, 100),
    );
    let r3 = cell(
        &mut t,
        top,
        "r3",
        "DFF",
        &[("CLK", Some(clk)), ("D", Some(n0)), ("Q", None)],
        (50, 50),
    );
    let clk_out = t.add_port(top, "clk_out", None, PortDir::Output).unwrap();
    t.connect_port(clk_out, Some(n0)).unwrap();
    let _ = t.commit("sample");
    Sample {
        db: w.db,
        clk_port: w.clk_port,
        clk,
        n0,
        n1,
        gclk,
        d,
        spare,
        b0,
        i0,
        g0,
        r: [r0, r1, r2, r3],
        clk_out,
    }
}

/// The clock `clk` on port `clk`.
pub fn sources(s: &Sample) -> Vec<ClockSource> {
    vec![ClockSource {
        clock: "clk".into(),
        obj: Some(Obj::Port(s.clk_port)),
    }]
}

/// The record of the sample, committed.
pub fn adopted() -> (Sample, ClockTreeRecord) {
    let mut s = build();
    let d = s.db.snapshot().design;
    let a = sc_ctree::adopt(&d, &sources(&s), Arc::new(UserData::default())).unwrap();
    let mut t = s.db.begin();
    t.set_extension(Arc::new(a.record.clone())).unwrap();
    let _ = t.commit("adopt");
    (s, a.record)
}

/// The record of `db`.
pub fn record(db: &Db) -> ClockTreeRecord {
    ClockTreeRecord::of(&db.snapshot().design).unwrap().clone()
}
