//! The stored form: checkpoint round trip, crafted bytes, compaction.

use craft_api::fact::FactSet;
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Extension, SectionRegistry};
use sc_dft::{RuleOpts, SCAN, ScanEnd, ScanRecord, TestConstants, check};

use crate::common::{World, three};

fn registry() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&SCAN).unwrap();
    r
}

fn record_of(db: &craft_db::Db) -> ScanRecord {
    ScanRecord::of(&db.snapshot().design).unwrap().clone()
}

fn bytes(rec: &ScanRecord) -> Vec<u8> {
    rec.to_bytes().unwrap()
}

#[test]
fn the_record_survives_a_checkpoint_round_trip() {
    let mut w = World::new();
    three(&mut w);
    let mut rec = record_of(&w.db);
    rec.inserted = vec![
        craft_core::id::InstId::new(1),
        craft_core::id::InstId::new(2),
    ];
    rec.chains[0].scan_out = ScanEnd::SharedPort {
        port: w.port("d"),
        mux: Some(craft_core::id::InstId::new(2)),
    };
    rec.chains[0].cells[1].inverted = true;
    rec.chains[0].cells[2].fixed = true;
    // A design without a library: the record names rows by ID and the checkpoint does not
    // look at them.
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.set_extension(std::sync::Arc::new(rec.clone())).unwrap();
    let _ = t.commit("x");
    let dir = tempfile::tempdir().unwrap();
    let wr = write(
        &db,
        CheckpointHash::root(b"scan"),
        "t",
        FactSet::new(),
        &dir.path().join("a.sccp"),
    )
    .unwrap();
    let (loaded, _) = read_owned(&wr.file, &registry()).unwrap();
    let back = ScanRecord::of(&loaded.snapshot().design).unwrap().clone();
    assert!(back.content_eq(&rec));
    assert_eq!(back, rec);
    assert_eq!(bytes(&back), bytes(&rec));
    let sections = rec.sections().unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].name, "scan.record");
}

#[test]
fn crafted_records_are_rejected_with_a_reason() {
    let mut w = World::new();
    three(&mut w);
    let good = bytes(&record_of(&w.db));
    assert_eq!(good[0], sc_dft::record::FORMAT);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (Vec::new(), "the section is empty"),
        (
            {
                let mut b = good.clone();
                b[0] = 9;
                b
            },
            "the format byte is 9",
        ),
        (
            {
                let mut b = good.clone();
                b.push(0);
                b
            },
            "is not in canonical form",
        ),
        (good[..good.len() - 3].to_vec(), "does not decode"),
        // A count of 4294967295 held ports and no data after it: refused, not allocated.
        (
            vec![
                sc_dft::record::FORMAT,
                0,
                0,
                0,
                0xff,
                0xff,
                0xff,
                0xff,
                0x0f,
            ],
            "does not decode",
        ),
    ];
    for (b, want) in cases {
        let e = ScanRecord::from_bytes(&b).unwrap_err();
        assert!(e.contains(want), "{e} lacks {want}");
    }
    // Repeated chain names and an empty chain are refused by the check that names them.
    let mut rec = record_of(&w.db);
    let again = rec.chains[0].clone();
    rec.chains.push(again);
    let e = ScanRecord::from_bytes(&bytes(&rec)).unwrap_err();
    assert_eq!(e, "the chain name `chain0` is used twice");
    let mut rec = record_of(&w.db);
    rec.chains[0].cells.clear();
    let e = ScanRecord::from_bytes(&bytes(&rec)).unwrap_err();
    assert_eq!(e, "chain `chain0` has no cell");
    // A gated scan enable needs the test mode that gates it.
    let mut rec = record_of(&w.db);
    rec.ports.gated = true;
    rec.ports.test_mode = None;
    let e = ScanRecord::from_bytes(&bytes(&rec)).unwrap_err();
    assert_eq!(
        e,
        "the scan enable is gated by the test mode and there is no test mode port"
    );
    rec.ports.test_mode = Some(w.port("test_mode"));
    let back = ScanRecord::from_bytes(&bytes(&rec)).unwrap();
    assert!(back.ports.gated);
    let mut rec = record_of(&w.db);
    rec.inserted = vec![
        craft_core::id::InstId::new(5),
        craft_core::id::InstId::new(3),
    ];
    let e = ScanRecord::from_bytes(&bytes(&rec)).unwrap_err();
    assert_eq!(e, "the inserted instances are not sorted without repeats");
}

#[test]
fn changed_bytes_never_panic() {
    let mut w = World::new();
    three(&mut w);
    let good = bytes(&record_of(&w.db));
    for at in 0..good.len() {
        for val in [0u8, 1, 0x7f, 0x80, 0xff] {
            let mut b = good.clone();
            b[at] = val;
            if let Ok(r) = ScanRecord::from_bytes(&b) {
                assert_eq!(bytes(&r), b);
            }
        }
    }
}

#[test]
fn remap_after_compaction_keeps_the_chain_order() {
    let mut w = World::new();
    let cells = three(&mut w);
    // Dead rows before the chain: the first cell goes, and everything shifts down.
    {
        let mut t = w.db.begin();
        t.delete_inst(cells[0]).unwrap();
        let _ = t.commit("del");
    }
    let map = w.db.compact().unwrap();
    let rec = record_of(&w.db);
    let c = &rec.chains[0].cells;
    assert_eq!(c.len(), 3);
    assert_eq!(c[0].inst.raw(), sc_dft::record::GONE);
    assert!(c[0].is_gone());
    let f1 = map.insts[cells[1].index()].unwrap();
    let f2 = map.insts[cells[2].index()].unwrap();
    assert_eq!((c[1].inst, c[2].inst), (f1, f2));
    assert_ne!(f1, cells[1]);
    assert_eq!(c[1].si, crate::common::pin_of(&w.db, f1, "D"));
    assert_eq!(c[2].so, crate::common::pin_of(&w.db, f2, "Q"));
    // The hole is named by the next check.
    let snap = w.db.snapshot();
    let d = &snap.design;
    let consts = TestConstants::default();
    let r = check(
        d,
        d.libs.as_deref().unwrap(),
        &consts,
        &RuleOpts::default(),
        1,
    )
    .unwrap();
    assert_eq!(r.violations.len(), 1);
    assert_eq!(r.violations[0].code().as_str(), "DFT0001");
    assert_eq!(
        r.violations[0].message,
        "chain `chain0`: the cell was deleted at 1 position (counted from 0): 0"
    );
}
