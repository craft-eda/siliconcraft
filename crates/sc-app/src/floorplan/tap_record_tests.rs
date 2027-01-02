//! The `tap` extension through a checkpoint: the load path and its positive-value rule.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_db::Db;

/// An extension of the name `tap` whose section holds the values it is given.
#[derive(Debug)]
struct RawTap(craft_db::Column<u32>, craft_db::Column<std::sync::Arc<str>>);

impl craft_db::Extension for RawTap {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        &sc_floorplan::TAP
    }

    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        let (offsets, bytes) = craft_db::checkpoint::RawSection::strings(
            "tap.master.offsets",
            "tap.master.bytes",
            &self.1,
        )?;
        Ok(vec![
            craft_db::checkpoint::RawSection::pod(
                "tap.distance",
                craft_db::checkpoint::ElemKind::U32,
                &self.0,
            ),
            bytes,
            offsets,
        ])
    }

    fn content_eq(&self, _: &dyn craft_db::Extension) -> bool {
        false
    }

    fn retag(
        &self,
        _: craft_core::id::DpRegionId,
        _: Option<craft_core::id::DpRegionId>,
    ) -> Option<std::sync::Arc<dyn craft_db::Extension>> {
        None
    }

    fn dp_region_modules(&self, _: craft_core::id::DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

/// The checkpoint of a design whose `tap` extension is `ext`, read back.
fn round_trip(ext: std::sync::Arc<dyn craft_db::Extension>) -> Result<Db, Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_extension(ext).unwrap();
    let _ = t.commit("tap");
    let cp = dir.path().join("tap.sccp");
    craft_db::checkpoint::write(
        &db,
        craft_db::checkpoint::CheckpointHash::root(b"t"),
        "test",
        craft_api::fact::FactSet::new(),
        &cp,
    )
    .unwrap();
    craft_db::checkpoint::read(&cp, dir.path(), &crate::sections::section_registry())
        .map(|(db, _)| db)
        .map_err(Diagnostic::from)
}

#[test]
fn the_tap_distance_survives_a_checkpoint() {
    let rec = sc_floorplan::TapRecord::new(14_000, "TAPX1").unwrap();
    let db = round_trip(std::sync::Arc::new(rec)).unwrap();
    let back = db
        .snapshot()
        .design
        .ext::<sc_floorplan::TapRecord>(&sc_floorplan::TAP)
        .map(sc_floorplan::TapRecord::distance);
    assert_eq!(back, Some(14_000));
    let master = db
        .snapshot()
        .design
        .ext::<sc_floorplan::TapRecord>(&sc_floorplan::TAP)
        .map(|r| r.master().to_owned());
    assert_eq!(master.as_deref(), Some("TAPX1"));
}

#[test]
fn a_tap_record_without_one_master_name_is_a_checkpoint_error() {
    for names in [vec![], vec!["a", "b"], vec![""]] {
        let mut dist = craft_db::Column::new();
        dist.push(1000u32);
        let mut col = craft_db::Column::new();
        for n in &names {
            col.push(std::sync::Arc::<str>::from(*n));
        }
        let e = round_trip(std::sync::Arc::new(RawTap(dist, col)))
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "DB0106", "{names:?}");
        assert!(e.message.contains("not one master name"), "{}", e.message);
    }
}

#[test]
fn a_tap_record_that_is_not_one_positive_distance_is_a_checkpoint_error() {
    for values in [vec![0u32], vec![], vec![5, 6], vec![u32::MAX]] {
        let mut col = craft_db::Column::new();
        for v in &values {
            col.push(*v);
        }
        let mut name = craft_db::Column::new();
        name.push(std::sync::Arc::<str>::from("t"));
        let e = round_trip(std::sync::Arc::new(RawTap(col, name)))
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), "DB0106", "{values:?}");
        assert!(e.message.contains("tap.distance"), "{}", e.message);
        assert!(
            e.message.contains("not one positive distance"),
            "{}",
            e.message
        );
    }
}
