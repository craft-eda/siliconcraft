//! A random-operation driver shared by the database tests.

use proptest::prelude::*;
use sc_core::geom::{Orient, Point};
use sc_core::id::{DpRegionId, InstId, ModuleId, NetId, PinId};

use crate::db::Db;
use crate::tables::{MasterRef, PlaceStatus};
use crate::txn::Txn;

/// One step of a random session. The `u32` arguments pick targets and names.
#[derive(Clone, Debug)]
pub(crate) enum Op {
    Module(u32),
    Inst(u32),
    Net(u32),
    Pin(u32),
    Connect(u32, Option<u32>),
    Place(u32, i32, i32),
    Delete(u32),
    DpRegion(u32),
    TagDpRegion(u32, Option<u32>),
    DissolveDpRegion(u32),
    MergeDpRegions(u32, u32),
    Commit,
    Drop,
    Undo,
    Redo,
    Compact,
}

pub(crate) fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        any::<u32>().prop_map(Op::Module),
        any::<u32>().prop_map(Op::Inst),
        any::<u32>().prop_map(Op::Net),
        any::<u32>().prop_map(Op::Pin),
        (any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(a, b)| Op::Connect(a, b)),
        (any::<u32>(), -50..50, -50..50).prop_map(|(a, x, y)| Op::Place(a, x, y)),
        any::<u32>().prop_map(Op::Delete),
        any::<u32>().prop_map(Op::DpRegion),
        (any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(a, b)| Op::TagDpRegion(a, b)),
        any::<u32>().prop_map(Op::DissolveDpRegion),
        (any::<u32>(), any::<u32>()).prop_map(|(a, b)| Op::MergeDpRegions(a, b)),
        Just(Op::Commit),
        Just(Op::Drop),
        Just(Op::Undo),
        Just(Op::Redo),
        Just(Op::Compact),
    ]
}

/// Up to `max` random operations.
pub(crate) fn arb_ops(max: usize) -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(arb_op(), 0..=max)
}

fn name(k: u32) -> String {
    format!("n{}", k % 4)
}

/// Picks `k % len` as a raw ID, or `None` for an empty table.
fn pick(k: u32, len: u32) -> Option<u32> {
    k.checked_rem(len)
}

fn line<T: std::fmt::Display, E: std::fmt::Display>(r: Result<T, E>) -> String {
    match r {
        Ok(id) => id.to_string(),
        Err(e) => format!("err {e}"),
    }
}

/// Applies one pending op to the transaction and logs the result.
fn apply(txn: &mut Txn<'_>, op: &Op, log: &mut Vec<String>) {
    let design = txn.design();
    let (modules, insts, nets, pins, dp_regions) = (
        design.modules.len(),
        design.insts.len(),
        design.nets.len(),
        design.pins.len(),
        design.dp_regions.len(),
    );
    match *op {
        Op::Module(k) => log.push(txn.add_module(&name(k)).to_string()),
        Op::Inst(k) => {
            if let Some(m) = pick(k, modules) {
                let module = ModuleId::new(m);
                log.push(line(txn.add_inst(
                    &name(k),
                    module,
                    MasterRef::Module(module),
                )));
            }
        }
        Op::Net(k) => {
            if let Some(m) = pick(k, modules) {
                log.push(line(txn.add_net(&name(k), ModuleId::new(m))));
            }
        }
        Op::Pin(k) => {
            if let Some(i) = pick(k, insts) {
                log.push(line(txn.add_pin(InstId::new(i), &name(k))));
            }
        }
        Op::Connect(pin, net) => {
            if let Some(p) = pick(pin, pins) {
                let net = net.and_then(|n| pick(n, nets)).map(NetId::new);
                let res = txn.connect(PinId::new(p), net);
                log.push(line(res.map(|()| "connect")));
            }
        }
        Op::Place(k, x, y) => {
            if let Some(i) = pick(k, insts) {
                let at = Point { x, y };
                let res = txn.place(InstId::new(i), at, Orient::N, PlaceStatus::Placed);
                log.push(line(res.map(|()| "place")));
            }
        }
        Op::Delete(k) => {
            if let Some(i) = pick(k, insts) {
                let res = txn.delete_inst(InstId::new(i));
                log.push(line(res.map(|()| "delete")));
            }
        }
        Op::DpRegion(k) => log.push(txn.add_dp_region(&name(k)).to_string()),
        Op::TagDpRegion(k, region) => {
            if let Some(i) = pick(k, insts) {
                let region = region
                    .and_then(|r| pick(r, dp_regions))
                    .map(DpRegionId::new);
                let res = txn.set_inst_dp_region(InstId::new(i), region);
                log.push(line(res.map(|()| "tag")));
            }
        }
        Op::DissolveDpRegion(k) => {
            if let Some(r) = pick(k, dp_regions) {
                let res = txn.dissolve_dp_region(DpRegionId::new(r));
                log.push(line(res.map(|note| note.message)));
            }
        }
        Op::MergeDpRegions(k, j) => {
            if let (Some(into), Some(from)) = (pick(k, dp_regions), pick(j, dp_regions)) {
                let res = txn.merge_dp_regions(DpRegionId::new(into), DpRegionId::new(from));
                log.push(line(res.map(|note| note.message)));
            }
        }
        _ => {}
    }
}

/// Applies `ops` to `db` and returns one log line per call.
///
/// Targets come from the design the call sees, so no memory of earlier ops is needed.
/// Pending ops run in one `Txn` at `Commit` or `Drop`. Ops still pending at the end are
/// dropped.
pub(crate) fn run(db: &mut Db, ops: &[Op]) -> Vec<String> {
    let mut log = Vec::new();
    let mut pending: Vec<Op> = Vec::new();
    for op in ops {
        match op {
            Op::Commit | Op::Drop => {
                let mut txn = db.begin();
                for pend in pending.drain(..) {
                    apply(&mut txn, &pend, &mut log);
                }
                if matches!(op, Op::Commit) {
                    let change = txn.commit("g");
                    log.push(format!("commit {:?}", db.step_epoch(change.epoch)));
                } else {
                    drop(txn);
                    log.push("drop".to_owned());
                }
            }
            Op::Undo | Op::Redo => {
                let r = if matches!(op, Op::Undo) {
                    db.undo()
                } else {
                    db.redo()
                };
                log.push(match r {
                    Ok(c) => format!("{op:?} {:?}", db.step_epoch(c.epoch)),
                    Err(e) => format!("err {e}"),
                });
            }
            Op::Compact => log.push(match db.compact() {
                Ok(remap) => format!("compact {remap:?} {:?}", db.step_epoch(db.snapshot().epoch)),
                Err(e) => format!("err {e}"),
            }),
            other => pending.push(other.clone()),
        }
    }
    log
}
