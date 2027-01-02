//! The stored form: checkpoint round trip, crafted bytes.

use std::sync::Arc;

use craft_api::fact::FactSet;
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Extension, SectionRegistry};
use sc_power_intent::{FORMAT, POWER_INTENT, PowerIntent, read_upf};

use crate::common::{upf, world};

const TEXT: &str = "
upf_version 3.1
create_power_domain PD_TOP -elements {.} -exclude_elements {m0}
create_power_domain PD_M -elements {m0}
create_supply_port VDD -domain PD_TOP -direction in
create_supply_net VDD
connect_supply_net VDD -ports VDD
set_design_attributes -models leaf_m -attribute {X 1}
set_port_attributes -model leaf_m -ports {i} -attribute {Y 2}
";

fn record() -> PowerIntent {
    let db = world();
    let (_dir, f) = upf(TEXT);
    read_upf(&db.snapshot().design, &[f]).unwrap().0
}

fn registry() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&POWER_INTENT).unwrap();
    r.register(&craft_db::HIER).unwrap();
    r
}

#[test]
fn the_record_survives_a_checkpoint_round_trip() {
    let rec = record();
    assert_eq!(rec.intent.domains.len(), 2);
    // A design without a library: the record names objects by path and the checkpoint does not
    // look at the design.
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.set_extension(Arc::new(rec.clone())).unwrap();
    let _ = t.commit("x");
    let dir = tempfile::tempdir().unwrap();
    let wr = write(
        &db,
        CheckpointHash::root(b"pi"),
        "t",
        FactSet::new(),
        &dir.path().join("a.sccp"),
    )
    .unwrap();
    let (loaded, _) = read_owned(&wr.file, &registry()).unwrap();
    let back = PowerIntent::of(&loaded.snapshot().design).unwrap().clone();
    assert!(back.content_eq(&rec));
    assert_eq!(back, rec);
    assert_eq!(back.to_bytes().unwrap(), rec.to_bytes().unwrap());
    let sections = rec.sections().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].name, "power_intent.record");
    // A build that does not know the extension refuses the checkpoint.
    assert!(read_owned(&wr.file, &SectionRegistry::core()).is_err());
}

#[test]
fn crafted_records_are_rejected_with_a_reason() {
    let good = record().to_bytes().unwrap();
    assert_eq!(good[0], FORMAT);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (Vec::new(), "the section is empty"),
        (
            {
                let mut b = good.clone();
                b[0] = 9;
                b
            },
            "format byte 9",
        ),
        (
            {
                let mut b = good.clone();
                b.push(0);
                b
            },
            "1 bytes follow the record",
        ),
        (good[..good.len() - 3].to_vec(), "does not decode"),
        // A count of 4294967295 and no data after it: refused, not allocated.
        (
            vec![FORMAT, 0xff, 0xff, 0xff, 0xff, 0x0f],
            "does not decode",
        ),
    ];
    for (b, want) in cases {
        let e = PowerIntent::from_bytes(&b).unwrap_err();
        assert!(e.contains(want), "{e} lacks {want}");
    }
}

#[test]
fn changed_bytes_never_panic() {
    let good = record().to_bytes().unwrap();
    for at in 0..good.len() {
        for val in [0u8, 1, 0x7f, 0x80, 0xff] {
            let mut b = good.clone();
            b[at] = val;
            // Either a record that encodes to the same bytes, or an error.
            if let Ok(r) = PowerIntent::from_bytes(&b) {
                assert_eq!(r.to_bytes().unwrap(), b);
            }
        }
    }
    for n in 0..good.len() {
        let _ = PowerIntent::from_bytes(&good[..n]);
    }
}

/// A value of the extension whose section holds the bytes it is given.
#[derive(Debug)]
struct Bad(Vec<u8>);

impl Extension for Bad {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        &POWER_INTENT
    }
    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        let mut col: craft_db::Column<u8> = craft_db::Column::new();
        for b in &self.0 {
            col.push(*b);
        }
        Ok(vec![craft_db::checkpoint::RawSection {
            stored: None,
            name: "power_intent.record",
            kind: craft_db::checkpoint::ElemKind::U8,
            rows: u64::from(col.len()),
            chunk: Box::new(move |i| col.chunk(i).to_vec()),
        }])
    }
    fn content_eq(&self, _: &dyn Extension) -> bool {
        false
    }
    fn retag(
        &self,
        _: craft_core::id::DpRegionId,
        _: Option<craft_core::id::DpRegionId>,
    ) -> Option<Arc<dyn Extension>> {
        None
    }
    fn dp_region_modules(&self, _: craft_core::id::DpRegionId) -> Vec<u32> {
        Vec::new()
    }
    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[test]
fn a_malformed_section_is_db0106_naming_it() {
    let mut good = record().to_bytes().unwrap();
    good.push(7);
    for bytes in [vec![9, 1, 2], good] {
        let mut db = craft_db::Db::new();
        let mut t = db.begin();
        t.set_extension(Arc::new(Bad(bytes))).unwrap();
        let _ = t.commit("x");
        let dir = tempfile::tempdir().unwrap();
        let wr = write(
            &db,
            CheckpointHash::root(b"pi"),
            "t",
            FactSet::new(),
            &dir.path().join("a.sccp"),
        )
        .unwrap();
        let d = craft_api::diag::Diagnostic::from(read_owned(&wr.file, &registry()).unwrap_err());
        assert_eq!(d.code().as_str(), "DB0106");
        assert!(d.message.contains("power_intent.record"), "{}", d.message);
    }
}
