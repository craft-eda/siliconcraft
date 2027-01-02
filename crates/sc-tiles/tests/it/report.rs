use craft_core::geom::{Orient, Point};
use craft_db::{Db, PlaceStatus};
use sc_tiles::{Archive, BuildOptions, build};

use crate::build::libset_for_tests;

#[test]
fn missing_die_and_unplaced_are_reported_not_fatal() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_for_tests()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let cell = craft_db::MasterRef::LibCell(craft_core::id::LibCellId::new(0));
    let placed = t.add_inst(craft_db::ROOT_SCOPE, "p", top, cell).unwrap();
    t.place(
        placed,
        Point { x: 100, y: 100 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    for i in 0..3 {
        t.add_inst(craft_db::ROOT_SCOPE, &format!("u{i}"), top, cell)
            .unwrap();
    }
    // A row of a site the library does not have, and an empty row.
    t.add_row(
        "r0",
        "nosuchsite",
        Point { x: 0, y: 0 },
        Orient::N,
        10,
        Point { x: 100, y: 0 },
    );
    t.add_row(
        "r1",
        "unit",
        Point { x: 0, y: 0 },
        Orient::N,
        0,
        Point { x: 0, y: 0 },
    );
    let _ = t.commit("d");
    let design = db.snapshot().design;
    let mut out = Vec::new();
    let report = build(&design, &mut out, &BuildOptions::default()).unwrap();
    let a = Archive::from_bytes(out).unwrap();
    assert_eq!(a.meta().die, None);
    assert!(!crate::build::tile_ids(&a).is_empty());
    let diags = report.diagnostics();
    let find = |code: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == code)
            .unwrap_or_else(|| panic!("{code} missing in {diags:?}"))
    };
    assert_eq!(
        find("TIL0101").message,
        "the design has no die: the world covers the features only"
    );
    assert_eq!(
        find("TIL0102").message,
        "3 unplaced instances have no geometry"
    );
    assert_eq!(
        find("TIL0107").message,
        "1 row names a site the library does not have"
    );
    assert!(
        diags
            .iter()
            .all(|d| d.severity() == craft_api::diag::Severity::Note)
    );
}
