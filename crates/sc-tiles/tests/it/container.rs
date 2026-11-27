use sc_tiles::{Archive, ArchiveError};

#[test]
fn rejects_short_and_bad_magic() {
    assert!(matches!(
        Archive::from_bytes(vec![0; 10]),
        Err(ArchiveError::Malformed(_))
    ));
    let e = Archive::from_bytes(vec![7; 4096]).err().unwrap();
    assert!(matches!(e, ArchiveError::Malformed(_)), "{e:?}");
}

#[test]
fn every_truncation_of_a_valid_archive_is_an_error() {
    let mut a = sc_tiles_test_archive();
    let full = std::mem::take(&mut a);
    for n in 0..full.len() {
        assert!(
            Archive::from_bytes(full[..n].to_vec()).is_err(),
            "prefix {n}"
        );
    }
    assert!(Archive::from_bytes(full).is_ok());
}

fn sc_tiles_test_archive() -> Vec<u8> {
    use sc_core::geom::{Point, Rect};
    let mut db = sc_db::Db::new();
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
    out
}

#[test]
fn open_refuses_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let e = Archive::open(dir.path()).err().unwrap();
    assert!(matches!(e, ArchiveError::Io(_)), "{e:?}");
}
