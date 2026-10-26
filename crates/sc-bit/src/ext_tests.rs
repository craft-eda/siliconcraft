//! Tests of the checkpoint sections.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::path::Path;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::fact::FactSet;
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::checkpoint::{CHUNK_ROWS, CheckpointHash, RawSection, Written, read_owned, write};
use sc_db::{Db, Extension, SectionRegistry};

use crate::*;

fn reg() -> SectionRegistry {
    let mut r = SectionRegistry::core();
    r.register(&BIT).unwrap();
    r
}

#[allow(clippy::unnecessary_wraps, reason = "reads as a tag column value")]
fn region(n: u32) -> Option<DpRegionId> {
    Some(DpRegionId::new(n))
}

/// A design with every node kind, a cell, an instance, a tri-state port and two regions.
fn sample() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, x.not()).unwrap();
    let top = ir.add_module("top\"\u{e9}\n");
    let [a, b, c, clk, rst] =
        ["a", "b", "c", "clk", "rst"].map(|n| ir.add_input(top, n, 1).unwrap());
    let and = ir.and(top, a, b.not(), region(0)).unwrap();
    let xor = ir.xor(top, and, c, region(1)).unwrap();
    let spec = DffSpec {
        clk,
        d: xor,
        en: Some(c),
        async_ctrl: Some((rst.not(), SetReset::Set)),
        sync_ctrl: Some((rst, SetReset::Reset)),
    };
    let (_, q) = ir.dff(top, spec, region(1)).unwrap();
    let (_, l) = ir.latch(top, clk, q, None).unwrap();
    let (_, g) = ir.clock_gate(top, clk, l, a, region(0)).unwrap();
    let (_, outs) = ir
        .cell(
            top,
            CellKind::FullAdder,
            LibCellId::new(3),
            &[a, b, g],
            region(1),
        )
        .unwrap();
    let (_, io) = ir.inst(top, leaf, "u0", &[outs[0]]).unwrap();
    ir.add_output(top, "o", 0, io[0]).unwrap();
    ir.add_output(top, "p", 0, outs[1].not()).unwrap();
    ir.add_tri_output(top, "pad", 0, a, b, LibCellId::new(4))
        .unwrap();
    ir
}

fn db_with(ir: &BitIr, regions: u32) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..regions {
        t.add_dp_region(&format!("r{i}"));
    }
    t.set_extension(Arc::new(ir.clone()));
    let _ = t.commit("bit");
    db
}

fn write_to(db: &Db, path: &Path) -> Written {
    write(db, CheckpointHash::root(b"bit"), "t", FactSet::new(), path).unwrap()
}

fn load_bit(db: &Db) -> BitIr {
    let snap = db.snapshot();
    snap.design.ext::<BitIr>(&BIT).unwrap().clone()
}

#[test]
fn bit_checkpoint_round_trip() {
    let ir = sample();
    let db = db_with(&ir, 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    assert!(got.content_eq(&ir));
    assert!(loaded.snapshot().design.content_eq(&db.snapshot().design));
    assert_eq!(got.module_name(BModuleId::new(1)), "top\"\u{e9}\n");
    let w2 = write_to(&loaded, &dir.path().join("b"));
    assert_eq!(w.manifest_hash, w2.manifest_hash);
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
    // A loaded value keeps working: the interner is rebuilt.
    let mut got = got;
    let m = got.modules()[1];
    let before = got.str_count();
    got.add_input(m, "a", 7).unwrap();
    assert_eq!(got.str_count(), before);
    assert!(!got.content_eq(&ir));
}

#[test]
fn bit_edit_shares_unchanged_chunks() {
    let mut old = BitIr::new();
    let m = old.add_module("top");
    let a = old.add_input(m, "a", 0).unwrap();
    let b = old.add_input(m, "b", 0).unwrap();
    let mut last = a;
    for _ in 0..70_000 {
        last = old.and(m, last, b, None).unwrap();
    }
    let mut new = old.clone();
    new.set_fanin(last.node(), 1, a).unwrap();
    assert!(new.nodes.fanin.shares_chunk_with(&old.nodes.fanin, 0));
    assert!(!new.nodes.fanin.shares_chunk_with(&old.nodes.fanin, 1));
    assert!(new.nodes.kind.shares_chunk_with(&old.nodes.kind, 1));
    assert!(old.node_count() > CHUNK_ROWS);
    assert!(!new.content_eq(&old));
}

/// An extension that writes the sections of `ir` with one section's first chunk replaced.
#[derive(Debug)]
struct Tamper {
    ir: BitIr,
    name: &'static str,
    bytes: Vec<u8>,
}

impl Extension for Tamper {
    fn def(&self) -> &'static sc_db::ExtensionDef {
        &BIT
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, sc_db::checkpoint::CheckpointError> {
        let mut out = self.ir.sections()?;
        for s in &mut out {
            if s.name == self.name {
                let bytes = &self.bytes;
                s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
            }
        }
        Ok(out)
    }

    fn content_eq(&self, _: &dyn Extension) -> bool {
        false
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }
}

/// The first chunk of section `name` of `ir`.
fn chunk_of(ir: &BitIr, name: &str) -> Vec<u8> {
    let secs = ir.sections().unwrap();
    let s = secs.iter().find(|s| s.name == name).unwrap();
    (s.chunk)(0)
}

fn section_names() -> Vec<&'static str> {
    BIT.sections.iter().map(|s| s.name).collect()
}

/// Loads `ir` with `name` replaced by `bytes` and returns the result.
fn load_tampered(
    ir: &BitIr,
    name: &'static str,
    bytes: Vec<u8>,
    regions: u32,
) -> Result<Db, Diagnostic> {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..regions {
        t.add_dp_region(&format!("r{i}"));
    }
    t.set_extension(Arc::new(Tamper {
        ir: ir.clone(),
        name,
        bytes,
    }));
    let _ = t.commit("bit");
    let dir = tempfile::tempdir().unwrap();
    let w = write(
        &db,
        CheckpointHash::root(b"t"),
        "t",
        FactSet::new(),
        &dir.path().join("a"),
    )
    .unwrap();
    read_owned(&w.file, &reg())
        .map(|(db, _)| db)
        .map_err(Diagnostic::from)
}

fn put_u32(bytes: &mut [u8], index: usize, v: u32) {
    bytes[index * 4..index * 4 + 4].copy_from_slice(&v.to_le_bytes());
}

#[test]
fn bit_load_rejects_bad_codes() {
    let ir = sample();
    let mut kinds = chunk_of(&ir, "bit.nodes.kind");
    kinds[1] = 9;
    let d = load_tampered(&ir, "bit.nodes.kind", kinds, 2).unwrap_err();
    assert_eq!(d.code.as_str(), "DB0106");
    assert!(d.message.contains("bit.nodes.kind"), "{}", d.message);

    let mut cells = chunk_of(&ir, "bit.cells.kind");
    cells[0] = 0;
    let d = load_tampered(&ir, "bit.cells.kind", cells, 2).unwrap_err();
    assert_eq!(d.code.as_str(), "DB0106");

    let mut dirs = chunk_of(&ir, "bit.ports.dir");
    dirs[0] = 3;
    let d = load_tampered(&ir, "bit.ports.dir", dirs, 2).unwrap_err();
    assert_eq!(d.code.as_str(), "DB0106");

    // The untouched value loads.
    let same = chunk_of(&ir, "bit.nodes.kind");
    assert!(load_tampered(&ir, "bit.nodes.kind", same, 2).is_ok());
}

#[test]
fn bit_load_rejects_dp_region_out_of_range() {
    let ir = sample();
    let mut tags = chunk_of(&ir, "bit.nodes.dp_region");
    put_u32(&mut tags, 1, 9);
    let d = load_tampered(&ir, "bit.nodes.dp_region", tags, 1).unwrap_err();
    assert_eq!(d.code.as_str(), "DB0106");
    assert!(d.message.contains("bit.nodes.dp_region"), "{}", d.message);
    let mut tags = chunk_of(&ir, "bit.cells.dp_region");
    put_u32(&mut tags, 0, 2);
    let d = load_tampered(&ir, "bit.cells.dp_region", tags, 2).unwrap_err();
    assert_eq!(d.code.as_str(), "DB0106");
}

#[test]
fn bit_load_rejects_bad_references() {
    let ir = sample();
    let n = ir.node_count();
    let cases: [(&str, usize, u32); 12] = [
        ("bit.nodes.module", 1, 99),
        ("bit.nodes.fanin", 2 * 6, NONE),
        ("bit.ports.module", 0, 99),
        ("bit.ports.name", 0, 9_999),
        ("bit.ports.driver", 2, n << 1),
        ("bit.seq.node", 0, n),
        ("bit.seq.data", 0, n << 1),
        ("bit.cells.module", 0, 99),
        ("bit.cells.pins", 0, 9_999),
        ("bit.insts.callee", 0, 99),
        ("bit.insts.name", 0, 9_999),
        ("bit.tri.module", 0, 99),
    ];
    for (name, at, v) in cases {
        let mut bytes = chunk_of(&ir, name);
        put_u32(&mut bytes, at, v);
        let d = load_tampered(&ir, name, bytes, 2).unwrap_err();
        assert_eq!(d.code.as_str(), "DB0106", "{name}");
        assert!(d.message.contains(name), "{name}: {}", d.message);
    }
}

#[test]
fn bit_load_rejects_node_zero_changes() {
    let ir = sample();
    let mut kinds = chunk_of(&ir, "bit.nodes.kind");
    kinds[0] = NodeKind::Input.code();
    assert!(load_tampered(&ir, "bit.nodes.kind", kinds, 2).is_err());
    let mut kinds = chunk_of(&ir, "bit.nodes.kind");
    kinds[3] = 0;
    assert!(load_tampered(&ir, "bit.nodes.kind", kinds, 2).is_err());
}

#[test]
fn node_count_limit_is_shared_with_the_builder() {
    assert!(crate::ext::node_count_ok(MAX_NODES));
    assert!(!crate::ext::node_count_ok(MAX_NODES + 1));
    assert!(!crate::ext::node_count_ok(0));
    assert!(!crate::ext::node_count_ok(u32::MAX));
}

#[test]
fn bit_load_never_panics_on_damage() {
    let ir = sample();
    for name in section_names() {
        let orig = chunk_of(&ir, name);
        // Eight spread positions and the last byte of each section keep the test fast.
        let step = orig.len() / 8 + 1;
        let at_list = (0..orig.len())
            .step_by(step)
            .chain(orig.len().checked_sub(1));
        for at in at_list {
            for v in [0xff_u8, 0x09] {
                let mut bytes = orig.clone();
                bytes[at] = v;
                // Ok or an error, never a panic; a loaded value stays usable.
                if let Ok(db) = load_tampered(&ir, name, bytes, 2) {
                    let got = load_bit(&db);
                    let _ = got.sections().unwrap();
                    for m in got.modules() {
                        let _ = got.nodes_of(m);
                        let _ = got.ports_of(m);
                    }
                }
            }
        }
    }
}

#[test]
fn bit_sections_match_def() {
    let ir = sample();
    let secs = ir.sections().unwrap();
    assert_eq!(secs.len(), BIT.sections.len());
    for (s, d) in secs.iter().zip(BIT.sections) {
        assert_eq!((s.name, s.kind), (d.name, d.kind));
        assert_ne!(d.doc, "");
    }
    assert!(BIT.sections.windows(2).all(|w| w[0].name < w[1].name));
    assert!(BIT.sections.iter().all(|s| s.name.starts_with("bit.")));
    assert_eq!(BIT.name, "bit");
    assert_eq!(BIT.sections.len(), 39);
    // The definition registers.
    let mut r = SectionRegistry::core();
    r.register(&BIT).unwrap();
}

#[test]
fn retag_clears_or_merges_tags() {
    let ir = sample();
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let cleared = ir.retag(r0, None).unwrap();
    let cleared = cleared.downcast_ref::<BitIr>().unwrap();
    assert!(!cleared.content_eq(&ir));
    assert!(cleared.retag(r0, None).is_none());
    let merged = ir.retag(r0, Some(r1)).unwrap();
    let merged = merged.downcast_ref::<BitIr>().unwrap();
    assert!(merged.retag(r0, None).is_none());
    assert_eq!(ir.node_dp_region(NodeId::new(7)), region(0));
    assert_eq!(merged.node_dp_region(NodeId::new(7)), region(1));
    // No node or cell carries region 5.
    assert!(ir.retag(DpRegionId::new(5), None).is_none());
    // A tag only on a cell counts.
    let mut only_cell = BitIr::new();
    let m = only_cell.add_module("m");
    let a = only_cell.add_input(m, "a", 0).unwrap();
    only_cell
        .cell(
            m,
            CellKind::HalfAdder,
            LibCellId::new(1),
            &[a, a],
            region(2),
        )
        .unwrap();
    assert!(only_cell.retag(DpRegionId::new(2), None).is_some());
}

#[test]
fn bit_checkpoint_without_extension_loads() {
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&Db::new(), &dir.path().join("a"));
    let (db, _) = read_owned(&w.file, &reg()).unwrap();
    assert!(db.snapshot().design.ext::<BitIr>(&BIT).is_none());
}

#[test]
fn bit_unregistered_section_is_db0108() {
    let db = db_with(&sample(), 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let e = read_owned(&w.file, &SectionRegistry::core()).unwrap_err();
    assert_eq!(Diagnostic::from(e).code.as_str(), "DB0108");
}
