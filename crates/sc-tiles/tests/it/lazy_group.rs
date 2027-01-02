//! A group built on request is served by the route of the layout tiles: same content id check,
//! same cache headers, the blob hash as `ETag`, 304 for a fresh one, 204 for an empty tile.

use hyper::StatusCode;
use hyper::header::{CACHE_CONTROL, ETAG};
use sc_tiles::serve::{Lazy, batch_reply, tile_reply, tile_reply_with};
use sc_tiles::{Archive, TileId, hex};

fn archive() -> Archive {
    use craft_core::geom::{Point, Rect};
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.set_die(Some(Rect::new(
        Point { x: 0, y: 0 },
        Point { x: 1000, y: 1000 },
    )))
    .unwrap();
    let _ = t.commit("d");
    let mut out = Vec::new();
    sc_tiles::build(
        &db.snapshot().design,
        &mut out,
        &sc_tiles::BuildOptions::default(),
    )
    .unwrap();
    Archive::from_bytes(out).unwrap()
}

#[test]
fn a_lazy_group_has_the_headers_of_a_layout_tile() {
    let a = archive();
    let cid = hex(&a.meta().content_id);
    let lazy = |g: &str, id: TileId| match (g, id.x) {
        ("ctree-7", 0) => Lazy::Blob(b"tile bytes".to_vec()),
        ("ctree-7", 1) => Lazy::Empty,
        _ => Lazy::Unknown,
    };
    let ask = |rest: &[&str], inm: Option<&str>| tile_reply_with(&a, &cid, rest, inm, &lazy);
    let ok = ask(&["ctree-7", "0", "0", "0"], None);
    assert_eq!(ok.status(), StatusCode::OK);
    let etag = ok.headers()[ETAG].to_str().unwrap().to_owned();
    assert!(etag.starts_with('"') && etag.len() == 34, "{etag}");
    assert_eq!(
        ok.headers()[CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    // The same bytes have the same tag; a fresh tag is 304 with the headers.
    let again = ask(&["ctree-7", "0", "0", "0"], None);
    assert_eq!(again.headers()[ETAG].to_str().unwrap(), etag);
    let fresh = ask(&["ctree-7", "0", "0", "0"], Some(&etag));
    assert_eq!(fresh.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(fresh.headers()[ETAG].to_str().unwrap(), etag);
    // An empty tile is 204 and cacheable; an unknown group and a bad address are 404.
    let empty = ask(&["ctree-7", "1", "1", "0"], None);
    assert_eq!(empty.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        empty.headers()[CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(
        ask(&["ctree-8", "0", "0", "0"], None).status(),
        StatusCode::NOT_FOUND
    );
    // An address outside the pyramid (a column past the grid of its level) is a 404 before the
    // group is asked, as on the archive path.
    assert_eq!(
        ask(&["ctree-7", "0", "1", "0"], None).status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ask(&["ctree-7", "0", "x", "0"], None).status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ask(&["ctree-7", "0", "0"], None).status(),
        StatusCode::NOT_FOUND
    );
    // Another content id is 404 before the group is looked at.
    let other = tile_reply_with(
        &a,
        &"0".repeat(64),
        &["ctree-7", "0", "0", "0"],
        None,
        &lazy,
    );
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
    // The layout groups are as they were: the placement group, and `tile_reply` that has no
    // lazy group.
    let p = tile_reply(&a, &cid, &["p", "0", "0", "0"], None);
    assert!(matches!(
        p.status(),
        StatusCode::OK | StatusCode::NO_CONTENT
    ));
    assert_eq!(
        tile_reply(&a, &cid, &["ctree-7", "0", "0", "0"], None).status(),
        StatusCode::NOT_FOUND
    );
}

#[test]
fn a_layout_tile_outside_the_pyramid_is_a_bad_address() {
    let a = archive();
    let cid = hex(&a.meta().content_id);
    let past = (a.meta().world.zmax + 1).to_string();
    let last = (1_u32 << a.meta().world.zmax).to_string();
    let deepest = a.meta().world.zmax.to_string();
    let single = |z: &str, x: &str, y: &str| tile_reply(&a, &cid, &["p", z, x, y], None).status();
    // The design is empty, so no group is known: a good address gets as far as the group list.
    let batch =
        |z: &str, x: &str, y: &str| batch_reply(&a, &cid, &[z, x, y], Some("p"), None).status();
    // The one tile of level 0 is an address; a level, a column or a row past the grid is none.
    assert_ne!(single("0", "0", "0"), StatusCode::NOT_FOUND);
    assert_eq!(batch("0", "0", "0"), StatusCode::BAD_REQUEST);
    for [z, x, y] in [
        [past.as_str(), "0", "0"],
        ["0", "1", "0"],
        ["0", "0", "1"],
        [deepest.as_str(), last.as_str(), "0"],
        [deepest.as_str(), "0", last.as_str()],
        ["255", "0", "0"],
    ] {
        assert_eq!(single(z, x, y), StatusCode::NOT_FOUND, "{z}/{x}/{y}");
        assert_eq!(batch(z, x, y), StatusCode::NOT_FOUND, "{z}/{x}/{y}");
    }
}
