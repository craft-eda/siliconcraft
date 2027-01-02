//! Tests of the checkpoint sections.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::path::Path;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_core::id::{DpRegionId, LibCellId};
use craft_db::checkpoint::{
    CHUNK_ROWS, CheckpointHash, ElemKind, RawSection, Written, read_owned, write,
};
use craft_db::{Column, Db, Extension, SectionRegistry};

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
    let py = ir.add_output(leaf, "y", 0, x.not()).unwrap();
    // `x` is a scalar and `y` a vector of one bit (`logic [0:0] y`).
    ir.set_port_vector(py).unwrap();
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
    ir.set_arith_ports(
        top,
        DpRegionId::new(1),
        vec![
            (craft_db::Role::Sum(0), xor),
            (craft_db::Role::A(0), a),
            (craft_db::Role::FuseA(3, 5), b.not()),
            (craft_db::Role::FuseB(3, 1), c),
        ],
    );
    let (_, q) = ir.dff(top, spec, "r", region(1)).unwrap();
    let (_, l) = ir.latch(top, clk, q, "l", None).unwrap();
    let (_, g) = ir.clock_gate(top, clk, l, a, "g", region(0)).unwrap();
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
    let (u_cg, fixed) = ir
        .fixed_cell(
            top,
            LibCellId::new(6),
            "u_cg",
            &[(3, clk), (1, a), (0, b)],
            &[2],
            region(1),
        )
        .unwrap();
    ir.add_output(top, "q", 0, fixed[0]).unwrap();
    // A wire: an inout port bit and an inout pin of the fixed cell.
    let iop = ir.add_inout(top, "io", 0).unwrap();
    ir.add_wire(
        top,
        "io",
        &[
            WireMember::Port(iop),
            WireMember::CellPin { cell: u_cg, pin: 9 },
        ],
    )
    .unwrap();
    // Origins: a scope count, a gate, a register, a cell and an instance.
    ir.set_module_scopes(top, 3).unwrap();
    ir.set_scope_tree(top, &[u32::MAX, 0, 1], &["", "a", "b"])
        .unwrap();
    ir.set_scope_modules(top, &[Some("top"), Some("leaf_a"), Some("leaf_b")])
        .unwrap();
    ir.set_node_origin(and.node(), 2).unwrap();
    ir.set_node_origin(q.node(), 1).unwrap();
    ir.set_node_origin(outs[0].node(), 2).unwrap();
    ir.set_node_origin(io[0].node(), 1).unwrap();
    // The fixed cell is the buffer of a boundary pin of scope 2.
    ir.set_cell_origin(u_cg, 2).unwrap();
    ir.add_pin_cell(u_cg, 2, "pin", Some(3), true);
    // Dead rows: a node, a cell with its outputs and an instance with its outputs.
    let dead = ir.and(top, a, b, region(0)).unwrap();
    ir.kill_node(dead.node()).unwrap();
    let (dead_cell, _) = ir
        .cell(
            top,
            CellKind::HalfAdder,
            LibCellId::new(5),
            &[a, b],
            region(1),
        )
        .unwrap();
    ir.kill_cell(dead_cell).unwrap();
    let (dead_inst, _) = ir.inst(top, leaf, "gone", &[c]).unwrap();
    ir.kill_inst(dead_inst).unwrap();
    ir
}

fn db_with(ir: &BitIr, regions: u32) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..regions {
        t.add_dp_region(&format!("r{i}"));
    }
    t.set_extension(Arc::new(ir.clone())).unwrap();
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
    // The table of the boundary pin cells is stored and read back.
    let cell = got
        .cells_of(BModuleId::new(1))
        .into_iter()
        .find(|&c| got.pin_cell_of(c).is_some())
        .unwrap();
    let row = got.pin_cell_of(cell).copied().unwrap();
    assert_eq!((row.scope, row.bit, row.output), (2, 3, true));
    assert_eq!(got.pin_cell_port(&row), "pin");
    assert!(loaded.snapshot().design.content_eq(&db.snapshot().design));
    assert_eq!(got.module_name(BModuleId::new(1)), "top\"\u{e9}\n");
    assert_eq!(got.node_count(), ir.node_count());
    assert!(!got.is_alive(NodeId::new(ir.node_count() - 1)));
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
    // The port rules are rebuilt: bits ascend, and a module with a live instance takes no
    // new port.
    assert_eq!(
        craft_api::diag::Diagnostic::clone(&got.add_input(m, "a", 7).unwrap_err())
            .code()
            .as_str(),
        "BIT0104"
    );
    let leaf = got.modules()[0];
    let x = got.nodes_of(leaf)[0];
    let err = got.add_input(leaf, "z", 0).unwrap_err();
    assert_eq!(err.code().as_str(), "BIT0107");
    let err = got
        .add_tri_output(
            leaf,
            "t",
            0,
            Lit::new(x, false),
            Lit::new(x, false),
            LibCellId::new(0),
        )
        .unwrap_err();
    assert_eq!(err.code().as_str(), "BIT0112");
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
    fn def(&self) -> &'static craft_db::ExtensionDef {
        &BIT
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, craft_db::checkpoint::CheckpointError> {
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

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    /// Always 0, on purpose: this wrapper writes files that a builder cannot make, including
    /// a bad tag for the loader test, so it must get past `Txn::set_extension`.
    fn dp_region_tag_end(&self) -> u32 {
        0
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

/// Loads `ir` with `name` replaced by `bytes` and returns the result.
fn load_tampered(
    ir: &BitIr,
    name: &'static str,
    bytes: Vec<u8>,
    regions: u32,
) -> Result<Db, Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    load_tampered_in(dir.path(), ir, name, bytes, regions)
}

/// As `load_tampered`, writing the checkpoint into `dir`.
fn load_tampered_in(
    dir: &Path,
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
    }))
    .unwrap();
    let _ = t.commit("bit");
    let w = write(
        &db,
        CheckpointHash::root(b"t"),
        "t",
        FactSet::new(),
        &dir.join("a"),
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
fn the_keep_flag_of_an_element_survives_a_checkpoint_and_a_bad_flag_is_rejected() {
    let mut ir = sample();
    let seq = (0..ir.node_count())
        .find_map(|i| ir.seq_of(NodeId::new(i)))
        .unwrap();
    assert!(!ir.seq_info(seq).keep);
    ir.set_seq_keep(seq, true);
    let db = db_with(&ir, 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    assert!(got.seq_info(seq).keep);
    assert!(got.content_eq(&ir));
    let mut flags = chunk_of(&ir, "bit.seq.flags");
    flags[0] = 8;
    let d = load_tampered(&ir, "bit.seq.flags", flags, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
}

#[test]
fn bit_load_rejects_bad_codes() {
    let ir = sample();
    let mut kinds = chunk_of(&ir, "bit.nodes.kind");
    kinds[1] = 9;
    let d = load_tampered(&ir, "bit.nodes.kind", kinds, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("bit.nodes.kind"), "{}", d.message);

    let mut cells = chunk_of(&ir, "bit.cells.kind");
    cells[0] = 0;
    let d = load_tampered(&ir, "bit.cells.kind", cells, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");

    let mut dirs = chunk_of(&ir, "bit.ports.dir");
    dirs[0] = 3;
    let d = load_tampered(&ir, "bit.ports.dir", dirs, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");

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
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("bit.nodes.dp_region"), "{}", d.message);
    let mut tags = chunk_of(&ir, "bit.cells.dp_region");
    put_u32(&mut tags, 0, 2);
    let d = load_tampered(&ir, "bit.cells.dp_region", tags, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
}

#[test]
fn bit_load_rejects_bad_references() {
    let ir = sample();
    let n = ir.node_count();
    let cases: [(&str, usize, u32); 14] = [
        ("bit.nodes.module", 1, 99),
        ("bit.nodes.fanin", 2 * 7, NONE),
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
        ("bit.seq.name", 0, 9_999),
        ("bit.cells.name", 0, 9_999),
    ];
    for (name, at, v) in cases {
        let mut bytes = chunk_of(&ir, name);
        put_u32(&mut bytes, at, v);
        let d = load_tampered(&ir, name, bytes, 2).unwrap_err();
        assert_eq!(d.code().as_str(), "DB0106", "{name}");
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

/// Runs every edit on a loaded value. None may panic, whatever the file held.
fn exercise(ir: &BitIr) {
    let mut ir = ir.clone();
    let _ = ir.sections().unwrap();
    let count = ir.node_count();
    for m in ir.modules() {
        let _ = (ir.nodes_of(m), ir.ports_of(m), ir.cells_of(m));
        let _ = (ir.insts_of(m), ir.tris_of(m));
        let _ = ir.and(m, Lit::TRUE, Lit::FALSE, None);
    }
    for i in 0..count {
        let n = NodeId::new(i);
        let l = Lit::new(n, false);
        let _ = (
            ir.node_kind(n),
            ir.fanins(n),
            ir.node_dp_region(n),
            ir.seq_of(n),
        );
        let _ = ir.set_fanin(n, 0, l);
        let _ = ir.replace_uses(l, Lit::new(NodeId::new((i + 1) % count), true));
        let _ = ir.kill_node(n);
    }
    // The queries and the keys never panic, whatever the rows hold.
    let mut points = Vec::new();
    for p in 0..ir.ports.dir.len() {
        points.push(CutPoint::Port {
            name: BStrId::new(*ir.ports.name.get(p)),
            bit: *ir.ports.bit.get(p),
        });
    }
    for s in 0..ir.seqs.node.len() {
        let seq = SeqId::new(s);
        let _ = ir.str(ir.seq_name(seq));
        for pin in [
            SeqPin::Q,
            SeqPin::D,
            SeqPin::Clk,
            SeqPin::En,
            SeqPin::Async,
            SeqPin::Sync,
            SeqPin::Gate,
            SeqPin::Test,
        ] {
            points.push(CutPoint::Seq { seq, pin });
        }
    }
    for c in 0..ir.cell_count() {
        let cell = CellId::new(c);
        let _ = (ir.cell_master_pins(cell), ir.cell_output_count(cell));
        let _ = ir.str(ir.cell_name(cell));
        for pin in 0..8 {
            points.push(CutPoint::Cell { cell, pin });
        }
    }
    for i in 0..ir.insts.alive.len() {
        for pin in 0..3 {
            points.push(CutPoint::Inst {
                inst: BInstId::new(i),
                pin,
            });
        }
    }
    for t in 0..ir.tris.alive.len() {
        for pin in [TriPin::En, TriPin::Data] {
            points.push(CutPoint::Tri {
                tri: TriId::new(t),
                pin,
            });
        }
    }
    for m in ir.modules() {
        let key = name_key(&ir, m);
        let deep = name_key_in(&ir, m, "u0/u1");
        for p in &points {
            let _ = (key(p), deep(p));
        }
    }
    for i in 0..ir.cell_count() {
        let _ = ir.kill_cell(CellId::new(i));
    }
    for i in 0..ir.insts.alive.len() {
        let _ = ir.kill_inst(BInstId::new(i));
    }
    for i in 0..ir.seqs.node.len() {
        let _ = ir.seq_info(SeqId::new(i));
        let _ = ir.set_seq_data(SeqId::new(i), Lit::TRUE);
    }
    let _ = ir.clear_dp_region(DpRegionId::new(0));
    let _ = ir.merge_dp_region(DpRegionId::new(1), DpRegionId::new(0));
    let _ = ir.sections().unwrap();
}

#[test]
fn bit_load_never_panics_on_damage() {
    let ir = sample();
    let dir = tempfile::tempdir().unwrap();
    for sec in BIT.sections {
        let orig = chunk_of(&ir, sec.name);
        let mut values = vec![0xff_u8];
        if sec.kind == ElemKind::U8 {
            values.push(0x09);
        }
        for at in [0, orig.len() / 2, orig.len() - 1] {
            for &v in &values {
                let mut bytes = orig.clone();
                bytes[at] = v;
                // Ok or an error, never a panic; a loaded value survives every edit.
                if let Ok(db) = load_tampered_in(dir.path(), &ir, sec.name, bytes, 2) {
                    exercise(&load_bit(&db));
                }
            }
        }
    }
}

#[test]
fn bit_load_rejects_input_port_mismatches() {
    let ir = sample();
    // Port 2 is the first input of `top`; node 2 is its node.
    let driver = |v: u32| {
        let mut b = chunk_of(&ir, "bit.ports.driver");
        put_u32(&mut b, 2, v);
        load_tampered(&ir, "bit.ports.driver", b, 2)
    };
    assert!(driver(2 << 1).is_ok());
    assert_eq!(driver((2 << 1) | 1).unwrap_err().code().as_str(), "DB0106");
    assert_eq!(driver(3 << 1).unwrap_err().code().as_str(), "DB0106");
    let first_and = (0..ir.node_count())
        .find(|&i| ir.node_kind(NodeId::new(i)) == NodeKind::And)
        .unwrap();
    assert_eq!(
        driver(first_and << 1).unwrap_err().code().as_str(),
        "DB0106"
    );
    // The port of an input node must be an input of the same module.
    let mut dirs = chunk_of(&ir, "bit.ports.dir");
    dirs[2] = 1;
    assert_eq!(
        load_tampered(&ir, "bit.ports.dir", dirs, 2)
            .unwrap_err()
            .code()
            .as_str(),
        "DB0106"
    );
    let mut modules = chunk_of(&ir, "bit.ports.module");
    put_u32(&mut modules, 2, 0);
    assert_eq!(
        load_tampered(&ir, "bit.ports.module", modules, 2)
            .unwrap_err()
            .code()
            .as_str(),
        "DB0106"
    );
}

#[test]
fn bit_load_rejects_bad_node_zero_and_inst_index() {
    let ir = sample();
    let mut alive = chunk_of(&ir, "bit.nodes.alive");
    alive[0] = 0;
    assert!(load_tampered(&ir, "bit.nodes.alive", alive, 2).is_err());
    let mut fanin = chunk_of(&ir, "bit.nodes.fanin");
    put_u32(&mut fanin, 0, 1);
    assert!(load_tampered(&ir, "bit.nodes.fanin", fanin, 2).is_err());
    let mut fanin = chunk_of(&ir, "bit.nodes.fanin");
    put_u32(&mut fanin, 1, 1);
    assert!(load_tampered(&ir, "bit.nodes.fanin", fanin, 2).is_err());
    let mut tags = chunk_of(&ir, "bit.nodes.dp_region");
    put_u32(&mut tags, 0, 0);
    assert!(load_tampered(&ir, "bit.nodes.dp_region", tags, 2).is_err());
    // The leaf module has one output, so instance output index 1 is out of range.
    let out = (0..ir.node_count())
        .find(|&i| ir.node_kind(NodeId::new(i)) == NodeKind::InstOut)
        .unwrap();
    let mut fanin = chunk_of(&ir, "bit.nodes.fanin");
    let at = out as usize * 2 + 1;
    assert_eq!(
        u32::from_le_bytes(fanin[at * 4..at * 4 + 4].try_into().unwrap()),
        0
    );
    put_u32(&mut fanin, at, 1);
    let d = load_tampered(&ir, "bit.nodes.fanin", fanin, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
}

fn first_gate(ir: &BitIr, m: BModuleId) -> NodeId {
    *ir.nodes_of(m)
        .iter()
        .find(|n| ir.node_kind(**n) == NodeKind::And)
        .unwrap()
}

fn problems(ir: &BitIr) -> Vec<String> {
    let t = craft_db::DpRegionTable::default();
    let mut regions = t;
    for _ in 0..2 {
        regions.name.push(craft_core::id::NameId::new(0));
        regions.alive.push(true);
    }
    verify(ir, &regions)
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn bit_origins_round_trip_through_the_checkpoint() {
    let ir = sample();
    let top = ir.modules()[1];
    let db = db_with(&ir, 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    assert_eq!(got.module_scopes(top), 3);
    assert_eq!(got.module_scopes(ir.modules()[0]), 1);
    assert_eq!(got.node_origin(first_gate(&got, top)), 2);
    let seq = got
        .nodes_of(top)
        .into_iter()
        .find(|n| got.node_kind(*n) == NodeKind::Dff)
        .unwrap();
    assert_eq!(got.node_origin(seq), 1);
    assert_eq!(got.cell_origin(got.cells_of(top)[0]), 2);
    assert_eq!(got.inst_origin(got.insts_of(top)[0]), 1);
    assert_eq!(problems(&got), Vec::<String>::new());
    // An origin that was written is part of the content.
    let mut other = ir.clone();
    other.set_node_origin(first_gate(&other, top), 0).unwrap();
    assert!(!other.content_eq(&ir));
}

#[test]
fn bit_load_takes_a_bad_origin_and_the_verifier_names_it() {
    let ir = sample();
    let top = ir.modules()[1];
    let gate = first_gate(&ir, top).raw() as usize;
    let mut o = chunk_of(&ir, "bit.nodes.origin");
    put_u32(&mut o, gate, 99);
    let db = load_tampered(&ir, "bit.nodes.origin", o, 2).unwrap();
    assert_eq!(problems(&load_bit(&db)), ["BIT0115"]);

    let mut o = chunk_of(&ir, "bit.modules.scopes");
    put_u32(&mut o, 1, 0);
    let db = load_tampered(&ir, "bit.modules.scopes", o, 2).unwrap();
    assert!(problems(&load_bit(&db)).contains(&"BIT0115".to_owned()));

    let mut o = chunk_of(&ir, "bit.cells.origin");
    put_u32(&mut o, 0, 3);
    let db = load_tampered(&ir, "bit.cells.origin", o, 2).unwrap();
    assert_eq!(problems(&load_bit(&db)), ["BIT0115"]);

    let mut o = chunk_of(&ir, "bit.insts.origin");
    put_u32(&mut o, 0, 3);
    let db = load_tampered(&ir, "bit.insts.origin", o, 2).unwrap();
    assert_eq!(problems(&load_bit(&db)), ["BIT0115"]);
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
    assert_eq!(BIT.sections.len(), 71);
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
    assert_eq!(Diagnostic::from(e).code().as_str(), "DB0108");
}

#[test]
fn merge_refuses_regions_in_different_bit_modules() {
    let (r0, r1) = (DpRegionId::new(0), DpRegionId::new(1));
    let mut ir = BitIr::new();
    for (name, region) in [("a", r0), ("b", r1)] {
        let m = ir.add_module(name);
        let x = ir.add_input(m, "x", 0).unwrap();
        let y = ir.add_input(m, "y", 0).unwrap();
        ir.and(m, x, y, Some(region)).unwrap();
    }
    // No netlist instance carries a tag, so only the Bit IR can refuse.
    let mut db = db_with(&ir, 2);
    let before = db.snapshot().design;
    let mut t = db.begin();
    let diag = Diagnostic::from(t.merge_dp_regions(r0, r1).unwrap_err());
    assert_eq!(diag.code().as_str(), "DB0019");
    assert_eq!(
        diag.message,
        "dp_region#1 cannot be merged into dp_region#0: their rows in the bit lie in different modules"
    );
    assert!(
        before.content_eq(t.design()),
        "a refused merge changes nothing"
    );
    drop(t);

    let mut one = BitIr::new();
    let m = one.add_module("a");
    let x = one.add_input(m, "x", 0).unwrap();
    let y = one.add_input(m, "y", 0).unwrap();
    one.and(m, x, y, Some(r0)).unwrap();
    one.and(m, x, y.not(), Some(r1)).unwrap();
    let mut db = db_with(&one, 2);
    let mut t = db.begin();
    t.merge_dp_regions(r0, r1).unwrap();
}

#[test]
fn set_extension_refuses_tags_outside_the_region_table() {
    let mut ir = BitIr::new();
    let m = ir.add_module("a");
    let x = ir.add_input(m, "x", 0).unwrap();
    let y = ir.add_input(m, "y", 0).unwrap();
    ir.and(m, x, y, region(2)).unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    let diag = Diagnostic::from(t.set_extension(Arc::new(ir)).unwrap_err());
    assert_eq!(diag.code().as_str(), "DB0020");
    assert_eq!(
        diag.message,
        "extension \"bit\" tags datapath regions below 3, but the region table has 0 rows"
    );
    assert!(!t.design().extensions.contains_key("bit"));
}

/// The IR written to a checkpoint and loaded again.
pub(crate) fn through_checkpoint(ir: &BitIr, regions: u32) -> Result<BitIr, Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db_with(ir, regions), &dir.path().join("a"));
    read_owned(&w.file, &reg())
        .map(|(db, _)| load_bit(&db))
        .map_err(Diagnostic::from)
}

/// Writes `ir` as it is, without the verifier, and reads it back.
fn load_ir(ir: &BitIr) -> Result<Db, Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db_with(ir, 0), &dir.path().join("a"));
    read_owned(&w.file, &reg())
        .map(|(db, _)| db)
        .map_err(Diagnostic::from)
}

/// A module with a clock gate cell given as a fixed cell, pins out of order, and named
/// elements.
fn fixed_sample() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let [clk, en, te] = ["clk", "en", "te"].map(|n| ir.add_input(m, n, 0).unwrap());
    let (_, g) = ir
        .fixed_cell(
            m,
            LibCellId::new(11),
            "u_cg",
            &[(3, clk), (1, en), (0, te)],
            &[2],
            None,
        )
        .unwrap();
    let spec = DffSpec {
        clk: g[0],
        d: en,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "cnt[0]", None).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir
}

#[test]
fn fixed_cell_round_trip() {
    let ir = fixed_sample();
    let db = db_with(&ir, 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    assert!(got.content_eq(&ir));
    let report = verify(&got, &craft_db::DpRegionTable::default());
    assert!(report.is_ok(), "{:?}", report.diags);
    let cell = got.cells_of(got.modules()[0])[0];
    assert_eq!(got.cell_kind(cell), CellKind::Fixed);
    assert_eq!(got.cell_master_pins(cell), (vec![3, 1, 0], vec![2]));
    assert_eq!(got.cell_output_count(cell), 1);
    assert_eq!(got.str(got.cell_name(cell)), "u_cg");
    // A loaded value keeps adding fixed cells after the rows of the old ones.
    let mut got = got;
    let m = got.modules()[0];
    let a = got.add_input(m, "x", 0).unwrap();
    let (c2, _) = got
        .fixed_cell(m, LibCellId::new(11), "u2", &[(7, a)], &[8, 9], None)
        .unwrap();
    assert_eq!(got.cell_master_pins(c2), (vec![7], vec![8, 9]));
    assert_eq!(got.cell_master_pins(cell), (vec![3, 1, 0], vec![2]));
    let report = verify(&got, &craft_db::DpRegionTable::default());
    assert!(report.is_ok(), "{:?}", report.diags);
    // The second write is byte-identical.
    let w2 = write_to(&loaded, &dir.path().join("b"));
    assert_eq!(
        std::fs::read(dir.path().join("a")).unwrap(),
        std::fs::read(dir.path().join("b")).unwrap()
    );
    assert_eq!(w.manifest_hash, w2.manifest_hash);
}

#[test]
fn fixed_cell_pin_rows_are_checked_by_the_loader() {
    let ir = fixed_sample();
    // A pool with a stray row after the 4 rows of the cell.
    let mut stray = ir.clone();
    stray.cells.master_pin.push(9);
    let d = load_ir(&stray).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(
        d.message.contains("bit.cell_pins.master_pin"),
        "{}",
        d.message
    );
    assert!(d.message.contains("master pin rows"), "{}", d.message);
    assert!(!d.message.contains("BIT0"), "{}", d.message);
    // A pool that is too short.
    let mut short = ir.clone();
    short.cells.master_pin = Column::new();
    let d = load_ir(&short).unwrap_err();
    assert!(d.message.contains("master pin rows"), "{}", d.message);
    assert!(!d.message.contains("BIT0"), "{}", d.message);
    // A master pin that does not fit in 16 bits.
    let mut pins = chunk_of(&ir, "bit.cell_pins.master_pin");
    put_u32(&mut pins, 0, 65_536);
    let d = load_tampered(&ir, "bit.cell_pins.master_pin", pins, 0).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(
        d.message.contains("bit.cell_pins.master_pin"),
        "{}",
        d.message
    );
    // The output count disagrees with the rows.
    let mut n_out = chunk_of(&ir, "bit.cells.n_out");
    put_u32(&mut n_out, 0, 2);
    let d = load_tampered(&ir, "bit.cells.n_out", n_out, 0).unwrap_err();
    assert!(d.message.contains("master pin rows"), "{}", d.message);
    assert!(!d.message.contains("BIT0"), "{}", d.message);
    // A huge output count is refused without allocating by it.
    let mut n_out = chunk_of(&ir, "bit.cells.n_out");
    put_u32(&mut n_out, 0, u32::MAX);
    let d = load_tampered(&ir, "bit.cells.n_out", n_out, 0).unwrap_err();
    assert!(d.message.contains("master pin rows"), "{}", d.message);
    assert!(!d.message.contains("BIT0"), "{}", d.message);
    // The pin counts of a cell that is not fixed are the verifier's: the value loads, and
    // the verifier reports it.
    let ir = sample();
    let mut n_out = chunk_of(&ir, "bit.cells.n_out");
    put_u32(&mut n_out, 0, 3);
    let db = load_tampered(&ir, "bit.cells.n_out", n_out, 2).unwrap();
    let report = verify(&load_bit(&db), &craft_db::DpRegionTable::default());
    assert!(
        report.diags.iter().any(|d| d.code().as_str() == "BIT0106"),
        "{:?}",
        report.diags
    );
    // The untouched value loads.
    let ir = fixed_sample();
    let same = chunk_of(&ir, "bit.cell_pins.master_pin");
    assert!(load_tampered(&ir, "bit.cell_pins.master_pin", same, 0).is_ok());
}

#[test]
fn seq_names_round_trip() {
    let ir = sample();
    let db = db_with(&ir, 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    assert!(got.content_eq(&ir));
    let names: Vec<&str> = (0..3)
        .map(|s| got.str(got.seq_name(SeqId::new(s))))
        .collect();
    assert_eq!(names, ["r", "l", "g"]);
    // The name is part of the content.
    let mut other = fixed_sample();
    let renamed = other.clone();
    let m = other.modules()[0];
    let a = other.add_input(m, "extra", 0).unwrap();
    other
        .dff(
            m,
            DffSpec {
                clk: a,
                d: a,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "other",
            None,
        )
        .unwrap();
    assert!(!other.content_eq(&renamed));
    let mut one = fixed_sample();
    let mut two = fixed_sample();
    let (m1, m2) = (one.modules()[0], two.modules()[0]);
    let (x1, x2) = (
        one.add_input(m1, "x", 0).unwrap(),
        two.add_input(m2, "x", 0).unwrap(),
    );
    let spec = |x| DffSpec {
        clk: x,
        d: x,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    one.dff(m1, spec(x1), "p", None).unwrap();
    two.dff(m2, spec(x2), "q", None).unwrap();
    assert!(!one.content_eq(&two));
    // A name outside the string pool is refused.
    let mut names = chunk_of(&ir, "bit.seq.name");
    put_u32(&mut names, 1, 9_999);
    let d = load_tampered(&ir, "bit.seq.name", names, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("bit.seq.name"), "{}", d.message);
}

#[test]
fn arith_ports_round_trip_and_follow_a_dissolved_region() {
    let ir = sample();
    let top = ir.modules()[1];
    let r1 = DpRegionId::new(1);
    let roles: Vec<craft_db::Role> = ir.arith_ports(top, r1).iter().map(|p| p.0).collect();
    assert_eq!(
        roles,
        vec![
            craft_db::Role::A(0),
            craft_db::Role::Sum(0),
            craft_db::Role::FuseA(3, 5),
            craft_db::Role::FuseB(3, 1)
        ]
    );
    let mut db = db_with(&ir, 2);
    let mut t = db.begin();
    let note = t.dissolve_dp_region(r1).unwrap();
    assert!(note.message.contains("bit"));
    let _ = t.commit("dissolve");
    let got = load_bit(&db);
    assert_eq!(got.arith_ports(top, r1).len(), 0);
}

#[test]
fn a_scope_with_no_module_reads_back_as_none_through_a_checkpoint() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 2).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0], &["", "u"]).unwrap();
    ir.set_scope_modules(m, &[Some("top"), None]).unwrap();
    let modules = ir.scope_modules(m);
    assert!(modules[0].is_some());
    assert_eq!(modules[1], None, "set then read");
    let db = db_with(&ir, 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db, &dir.path().join("a"));
    let (loaded, _) = read_owned(&w.file, &reg()).unwrap();
    let got = load_bit(&loaded);
    let modules = got.scope_modules(m);
    assert_eq!(modules[1], None, "after the checkpoint");
    assert_eq!(got.str(modules[0].unwrap()), "top");
    assert!(got.content_eq(&ir));
}

#[test]
fn clear_dp_regions_batch_matches_single_clear_and_skips_unmatched() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let rs: Vec<_> = (0..12).map(DpRegionId::new).collect();
    let mut keep_node = a;
    for (k, &r) in rs.iter().enumerate() {
        let g = ir.and(m, a, b, Some(r)).unwrap();
        if k == 10 {
            keep_node = g;
        }
    }
    ir.set_arith_ports(
        m,
        rs[3],
        vec![
            (craft_db::Role::A(0), a),
            (craft_db::Role::Sum(0), keep_node),
        ],
    );
    let (_cell, outs) = ir
        .cell(
            m,
            crate::kind::CellKind::HalfAdder,
            craft_core::id::LibCellId::new(0),
            &[a, b],
            Some(rs[4]),
        )
        .unwrap();
    ir.add_output(m, "o", 0, keep_node).unwrap();
    ir.add_output(m, "c", 0, outs[0]).unwrap();

    // Unmatched regions return None and leave the IR uncloned.
    let (none, hits) = ir.clear_dp_regions_batch(&[DpRegionId::new(99), DpRegionId::new(100)]);
    assert!(none.is_none());
    assert_eq!(hits, vec![false, false]);

    // Compare <=8 (linear lookup, including cells) against single-region clears.
    let small_batch = [rs[4], rs[6], DpRegionId::new(88)];
    let (small_cleared, small_hits) = ir.clear_dp_regions_batch(&small_batch);
    let small_cleared = small_cleared.expect("cell and node region matched");
    assert_eq!(small_hits, vec![true, true, false]);
    let mut small_expected = ir.clone();
    for &r in &small_batch {
        small_expected.clear_dp_region(r);
    }
    assert!(small_cleared.content_eq(&small_expected));
    assert_eq!(small_cleared.node_dp_region(outs[0].node()), None);

    // Compare >8 (HashMap lookup, nodes and arith ports) against single-region clears.
    let batch: Vec<_> = vec![
        rs[0],
        rs[3],
        DpRegionId::new(88),
        rs[5],
        rs[7],
        rs[8],
        rs[9],
        rs[11],
        rs[2],
    ];
    let (cleared, hits) = small_cleared.clear_dp_regions_batch(&batch);
    let cleared = cleared.expect("at least one region hit");
    assert_eq!(
        hits,
        vec![true, true, false, true, true, true, true, true, true]
    );
    let mut expected = small_expected;
    for &r in &batch {
        expected.clear_dp_region(r);
    }
    assert!(cleared.content_eq(&expected));
    assert_eq!(cleared.node_dp_region(keep_node.node()), Some(rs[10]));
}

/// `sample()` with a second row in the table of boundary pin cells: the same cell name in the
/// module `module` (the table is keyed by module and name, so it is another row).
fn with_second_pin_row(module: u32) -> BitIr {
    let mut ir = sample();
    let (&(m, name), &row) = ir.pin_cells.iter().next().unwrap();
    assert_ne!(m, module);
    std::sync::Arc::make_mut(&mut ir.pin_cells).insert((module, name), row);
    ir
}

#[test]
fn the_same_pin_cell_name_in_two_modules_is_two_rows_and_loads() {
    let ir = with_second_pin_row(0);
    assert_eq!(ir.pin_cell_count(), 2);
    let dir = tempfile::tempdir().unwrap();
    let w = write_to(&db_with(&ir, 2), &dir.path().join("a"));
    let (db, _) = read_owned(&w.file, &reg()).unwrap();
    assert_eq!(load_bit(&db).pin_cell_count(), 2);
}

#[test]
fn bit_load_rejects_bad_pin_cell_modules() {
    // A module that does not exist names the section of the module.
    let ir = sample();
    let mut module = chunk_of(&ir, "bit.pin_cells.module");
    put_u32(&mut module, 0, 99);
    let d = load_tampered(&ir, "bit.pin_cells.module", module, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("bit.pin_cells.module"), "{}", d.message);
    // Rows that go down by module (the same name) are not strictly ascending by the key.
    let ir = with_second_pin_row(0);
    let mut module = chunk_of(&ir, "bit.pin_cells.module");
    put_u32(&mut module, 0, 1);
    put_u32(&mut module, 1, 0);
    let d = load_tampered(&ir, "bit.pin_cells.module", module, 2).unwrap_err();
    assert_eq!(d.code().as_str(), "DB0106");
    assert!(d.message.contains("bit.pin_cells.name"), "{}", d.message);
    assert!(d.message.contains("ascend"), "{}", d.message);
}
