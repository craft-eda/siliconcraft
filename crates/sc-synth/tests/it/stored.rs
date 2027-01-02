//! The literal table of the mapping stored in the design (`StoredLitNets`, extension
//! `lit_nets`): the columns give the table back, and a checkpoint keeps it.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::sync::Arc;

use craft_api::fact::FactSet;
use craft_bit::{BModuleId, Lit};
use craft_core::id::{InstId, ModuleId, NetId};
use craft_db::checkpoint::{CheckpointHash, read_owned, write};
use craft_db::{Db, SectionRegistry};
use sc_synth::{LIT_NETS, LitNets, ModuleNets, StoredLitNets};

fn table() -> LitNets {
    let m = |bit: u32, nets: &[(u32, u32)], gates: &[(u32, u32)]| ModuleNets {
        bit: BModuleId::new(bit),
        module: ModuleId::new(bit + 10),
        nets: nets
            .iter()
            .map(|&(l, n)| (Lit::from_raw(l), NetId::new(n)))
            .collect(),
        gates: gates
            .iter()
            .map(|&(l, i)| (Lit::from_raw(l), InstId::new(i)))
            .collect(),
    };
    LitNets {
        modules: vec![
            m(0, &[(4, 1), (7, 2), (9, 3)], &[(7, 5)]),
            m(2, &[], &[]),
            m(3, &[(2, 8)], &[(2, 9), (6, 9), (8, 4)]),
        ],
    }
}

#[test]
fn the_columns_give_the_table_back() {
    let t = table();
    assert_eq!(StoredLitNets::new(&t).lit_nets(), t);
    assert_eq!(
        StoredLitNets::new(&LitNets::default()).lit_nets(),
        LitNets::default()
    );
}

#[test]
fn a_checkpoint_keeps_the_table() {
    let t = table();
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_extension(Arc::new(StoredLitNets::new(&t))).unwrap();
    let _ = txn.commit("map");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.sckpt");
    let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &file).unwrap();
    let mut reg = SectionRegistry::core();
    reg.register(&LIT_NETS).unwrap();
    let (back, _) = read_owned(&w.file, &reg).unwrap();
    let design = back.snapshot().design;
    let got = design.ext::<StoredLitNets>(&LIT_NETS).unwrap().lit_nets();
    assert_eq!(got, t);
}

/// The table of [`table`] written with one section's values replaced (same row count).
#[derive(Debug)]
struct Tamper {
    inner: StoredLitNets,
    name: &'static str,
    values: Vec<u32>,
}

impl craft_db::Extension for Tamper {
    fn def(&self) -> &'static craft_db::ExtensionDef {
        &LIT_NETS
    }

    fn sections(
        &self,
    ) -> Result<Vec<craft_db::checkpoint::RawSection<'_>>, craft_db::checkpoint::CheckpointError>
    {
        let mut out = self.inner.sections()?;
        let bytes: Vec<u8> = self.values.iter().flat_map(|v| v.to_le_bytes()).collect();
        for s in &mut out {
            if s.name == self.name {
                let b = bytes.clone();
                s.chunk = Box::new(move |i| if i == 0 { b.clone() } else { Vec::new() });
            }
        }
        Ok(out)
    }

    fn content_eq(&self, _: &dyn craft_db::Extension) -> bool {
        false
    }

    fn retag(
        &self,
        _: craft_core::id::DpRegionId,
        _: Option<craft_core::id::DpRegionId>,
    ) -> Option<Arc<dyn craft_db::Extension>> {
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
fn a_damaged_table_is_refused_and_never_panics() {
    use craft_db::Extension as _;
    // The modules have the net rows [0, 3), [3, 3) and [3, 4) with the literals 4, 7, 9 and 2,
    // and the Bit IR modules 0, 2 and 3.
    let cases: [(&str, Vec<u32>, &str); 5] = [
        (
            "lit_nets.modules.nets",
            vec![0, 3, 3, 0, 3, 2],
            "past the rows",
        ),
        ("lit_nets.modules.nets", vec![0, 2, 3, 0, 3, 1], "a gap"),
        (
            "lit_nets.modules.nets",
            vec![0, 3, 3, 0, u32::MAX, 2],
            "past 2^32",
        ),
        (
            "lit_nets.nets.lit",
            vec![4, 9, 7, 2],
            "literals out of order",
        ),
        (
            "lit_nets.modules.bit",
            vec![0, 3, 2],
            "modules out of order",
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut reg = SectionRegistry::core();
    reg.register(&LIT_NETS).unwrap();
    let inner = StoredLitNets::new(&table());
    assert!(inner.sections().is_ok());
    for (k, (name, values, what)) in cases.into_iter().enumerate() {
        let mut db = Db::new();
        let mut txn = db.begin();
        txn.set_extension(Arc::new(Tamper {
            inner: inner.clone(),
            name,
            values,
        }))
        .unwrap();
        let _ = txn.commit("map");
        let file = dir.path().join(format!("{k}.sckpt"));
        let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &file).unwrap();
        let err = read_owned(&w.file, &reg)
            .err()
            .unwrap_or_else(|| panic!("{what}: loaded"));
        let text = format!("{err}");
        assert!(text.contains("lit_nets.modules"), "{what}: {text}");
    }
}

/// A table with copies of a gate: a literal on two rows of the nets and of the gates.
fn table_with_copies() -> LitNets {
    LitNets {
        modules: vec![ModuleNets {
            bit: BModuleId::new(0),
            module: ModuleId::new(10),
            nets: vec![
                (Lit::from_raw(4), NetId::new(1)),
                (Lit::from_raw(6), NetId::new(2)),
                (Lit::from_raw(6), NetId::new(3)),
            ],
            gates: vec![
                (Lit::from_raw(6), InstId::new(5)),
                (Lit::from_raw(6), InstId::new(6)),
            ],
        }],
    }
}

#[test]
fn a_checkpoint_keeps_a_table_with_copies() {
    let t = table_with_copies();
    assert_eq!(StoredLitNets::new(&t).lit_nets(), t);
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_extension(Arc::new(StoredLitNets::new(&t))).unwrap();
    let _ = txn.commit("map");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("t.sckpt");
    let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &file).unwrap();
    let mut reg = SectionRegistry::core();
    reg.register(&LIT_NETS).unwrap();
    let (back, _) = read_owned(&w.file, &reg).unwrap();
    let design = back.snapshot().design;
    let got = design.ext::<StoredLitNets>(&LIT_NETS).unwrap().lit_nets();
    assert_eq!(got, t);
    assert!(got.modules[0].has_copies());
}
