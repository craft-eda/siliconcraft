//! `floorplan.place_macros` with the placer `re2map` on the generated sky130 design of
//! `place_macros` (needs `SC_SKY130_HD`): the macros end fixed, legal and in corner packings,
//! the same at 1, 8 and 16 threads; the cells place around them; a macro that no corner takes
//! is `MAC0009` and changes nothing.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::Orient;
use craft_db::PlaceStatus;
use serde_json::json;

use crate::place_macros::{ctx_with_knobs, floorplanned, macros_of, place, under_two_labels};
use crate::timing_driven::{run, standard};

#[test]
fn the_re2map_placement_does_not_depend_on_the_label_of_the_step() {
    // Its search and the global placement of its prototypes both draw random numbers.
    let [a, b] = under_two_labels("re2map");
    assert_eq!(a.len(), 12);
    assert_eq!(a, b);
}

/// Twelve macros are placed fixed, upright, on the grid, inside the core, apart by at least two
/// halos, with no pin side facing a core edge closer than half the channel; macros sit on the
/// core corners; the result is the same at 1, 8 and 16 threads; the cells then place legally
/// around them.
#[test]
fn re2map_places_macros_legally_in_the_corners_at_any_thread_count() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = floorplanned(&reg, dir.path(), 12, 0.3);
    let params = json!({"placer": "re2map", "halo_um": 2.0, "channel_um": [10.0, 10.0]});
    let mut results = Vec::new();
    for threads in [1, 8, 16] {
        let mut ctx = ctx_with_knobs();
        ctx.db = base.db.fork();
        let out = craft_kernel::run_at(threads, || place(&reg, &mut ctx, params.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(out["placed"], json!(12), "{out}");
        assert_eq!(out["placer"], json!("re2map"));
        let notes = ctx.env.events.take_sorted();
        assert!(
            notes
                .0
                .iter()
                .any(|e| e.2.code().as_str() == "MAC0008"
                    && e.2.message.contains("macros per corner")),
            "{:?}",
            notes.0
        );
        results.push(macros_of(&ctx));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[0], results[2]);
    let ms = &results[0];
    assert_eq!(ms.len(), 12);
    let snap = base.db.snapshot();
    let core =
        sc_floorplan::pdn::build::core(&snap.design, snap.design.libs.as_deref().unwrap()).unwrap();
    let boxes: Vec<[i32; 4]> = ms
        .iter()
        .map(|(n, x, y, o, s)| {
            assert_eq!(*s, PlaceStatus::Fixed, "{n}");
            assert!(
                matches!(o, Orient::N | Orient::FN | Orient::FS | Orient::S),
                "{n} {o:?}"
            );
            assert_eq!((x % 5, y % 5), (0, 0), "{n} off the grid");
            [*x, *y, x + 40_000, y + 54_400]
        })
        .collect();
    for (k, b) in boxes.iter().enumerate() {
        assert!(
            b[0] >= core.lo.x && b[1] >= core.lo.y && b[2] <= core.hi.x && b[3] <= core.hi.y,
            "m{k} {b:?} outside {core:?}"
        );
        for c in &boxes[k + 1..] {
            let apart = b[2] + 4000 <= c[0]
                || c[2] + 4000 <= b[0]
                || b[3] + 4000 <= c[1]
                || c[3] + 4000 <= b[1];
            assert!(apart, "{b:?} and {c:?} closer than two halos");
        }
    }
    // The one pin of `tblk` is on its bottom edge in `N`: it never faces a core edge closer
    // than half the channel (5 um).
    for (n, _, y, o, _) in ms {
        if matches!(o, Orient::N | Orient::FN) {
            assert!(y - core.lo.y >= 5000, "{n} faces the bottom edge: {ms:?}");
        } else {
            assert!(
                core.hi.y - (y + 54_400) >= 5000,
                "{n} faces the top edge: {ms:?}"
            );
        }
    }
    // The root of a corner tree sits on its corner: within the grid of both core edges there.
    let near = |a: i32, b: i32| (a - b).abs() < 5;
    let on_corner = boxes.iter().any(|b| {
        (near(b[0], core.lo.x) || near(b[2], core.hi.x))
            && (near(b[1], core.lo.y) || near(b[3], core.hi.y))
    });
    assert!(on_corner, "no macro on a core corner: {boxes:?} {core:?}");

    let mut ctx = ctx_with_knobs();
    ctx.db = base.db.fork();
    place(&reg, &mut ctx, params).unwrap();
    run(
        &reg,
        "floorplan.macro_halos",
        &mut ctx,
        json!({"halo_um": 2.0}),
    )
    .unwrap();
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
    assert_eq!(macros_of(&ctx), *ms);
}

/// A channel wider than the core leaves no corner for any macro: `MAC0009` names the macro,
/// the core and the levers, and nothing changes.
#[test]
fn re2map_refuses_a_macro_without_a_corner_with_the_levers() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = floorplanned(&reg, dir.path(), 4, 0.3);
    let epoch = ctx.db.snapshot().epoch;
    let e = place(
        &reg,
        &mut ctx,
        json!({"placer": "re2map", "halo_um": 2.0, "channel_um": [5000.0, 5000.0]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "MAC0009", "{}", e.message);
    for word in [
        "macro `m",
        "with its keep-outs",
        "any corner of the core",
        "utilisation",
        "channel_um",
        "halo_um",
    ] {
        assert!(e.message.contains(word), "{word}: {}", e.message);
    }
    assert_eq!(ctx.db.snapshot().epoch, epoch);
    assert!(macros_of(&ctx).iter().all(|m| m.4 == PlaceStatus::Unplaced));
}
