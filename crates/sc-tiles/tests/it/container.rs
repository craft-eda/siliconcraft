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

#[test]
fn an_archive_of_another_format_version_is_refused_by_the_version_check() {
    let good = sc_tiles_test_archive();
    assert_eq!(good[8..12], 1u32.to_le_bytes());
    for version in [0u32, 2] {
        let mut other = good.clone();
        other[8..12].copy_from_slice(&version.to_le_bytes());
        let e = Archive::from_bytes(other).err().unwrap();
        assert!(
            matches!(e, ArchiveError::Malformed("unknown version")),
            "version {version}: {e:?}"
        );
    }
}

fn sc_tiles_test_archive() -> Vec<u8> {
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
    out
}

#[test]
fn open_refuses_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let e = Archive::open(dir.path()).err().unwrap();
    assert!(matches!(e, ArchiveError::Io(_)), "{e:?}");
}
