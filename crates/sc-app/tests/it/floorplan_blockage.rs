//! `floorplan.blockage` on the 20-cell sky130 DEF with a die of 100 um: the blockages in the
//! database, each diagnostic with its message, the second run and undo.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::{Point, Rect};
use craft_db::BlockageKind;
use serde_json::{Value, json};

use crate::floorplan_tracks::{def_text, read};
use crate::timing_driven::{run, standard};

fn blockage(ctx: &mut craft_kernel::Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
    run(&standard(), "floorplan.blockage", ctx, p)
}

fn placement_blockages(ctx: &craft_kernel::Ctx) -> Vec<Rect> {
    let snap = ctx.db.snapshot();
    let b = &snap.design.blockages;
    (0..b.len())
        .filter(|&i| *b.alive.get(i) && *b.kind.get(i) == BlockageKind::Placement)
        .map(|i| *b.rect.get(i))
        .collect()
}

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    }
}

fn code_and_message(e: &craft_api::diag::Diagnostic) -> (String, String) {
    (e.code().as_str().to_string(), e.message.clone())
}

#[test]
fn rectangles_become_placement_blockages_a_second_run_adds_nothing_and_undo_removes_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(100_000));
    assert_eq!(placement_blockages(&ctx).len(), 0);
    let p = json!({"rects_um": [[10.0, 20.0, 12.5, 30.0], [50.0, 50.0, 100.0, 100.0]]});
    let out = blockage(&mut ctx, p.clone()).unwrap();
    assert_eq!(out, json!({"blockages": 2}));
    assert_eq!(
        placement_blockages(&ctx),
        [
            r(10_000, 20_000, 12_500, 30_000),
            r(50_000, 50_000, 100_000, 100_000)
        ]
    );
    let snap = ctx.db.snapshot();
    let b = &snap.design.blockages;
    assert_eq!(*b.max_density.get(0), 0.0);
    let (_, metrics) = ctx.env.events.take_sorted();
    assert!(
        metrics
            .iter()
            .any(|m| m.name == "floorplan.blockage.blockages" && (m.value - 2.0).abs() < 1e-9)
    );
    let epoch = ctx.db.snapshot().epoch;
    let out = blockage(&mut ctx, p).unwrap();
    assert_eq!(out, json!({"blockages": 0}));
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert_eq!(placement_blockages(&ctx).len(), 2);
    ctx.db.undo().unwrap();
    assert_eq!(placement_blockages(&ctx).len(), 0);
}

#[test]
fn each_failure_has_its_code_and_leaves_the_design() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(100_000));
    let epoch = ctx.db.snapshot().epoch;
    let cases = [
        (
            json!({"rects_um": []}),
            (
                "FLP0161",
                "`rects_um` is empty; give at least one rectangle",
            ),
        ),
        (
            json!({"rects_um": [[1.0, 1.0, 2.0, 2.0], [5.0, 5.0, 5.0, 6.0]]}),
            (
                "FLP0162",
                "`rects_um[1]` is [5, 5, 5, 6] um, which is not a box: need xlo < xhi and ylo < yhi",
            ),
        ),
        (
            json!({"rects_um": [[1.0, 1.0, 2.0, 2.0], [90.0, 90.0, 100.5, 95.0]]}),
            (
                "FLP0163",
                "`rects_um[1]` is [90000, 90000, 100500, 95000] DBU, which is not inside the die [0, 0, 100000, 100000] DBU",
            ),
        ),
    ];
    for (p, (code, msg)) in cases {
        let e = blockage(&mut ctx, p).unwrap_err();
        assert_eq!(code_and_message(&e), (code.to_string(), msg.to_string()));
    }
    let e = blockage(&mut ctx, json!({"rects_um": [[1.0, 1.0, 1e12, 2.0]]})).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0164");
    assert!(e.message.starts_with("`rects_um[0]`: "), "{}", e.message);
    let e = blockage(
        &mut ctx,
        json!({"rects_um": [[1.0, 1.0, 1.000_000_1, 2.0]]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0164");
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert_eq!(placement_blockages(&ctx).len(), 0);
}
