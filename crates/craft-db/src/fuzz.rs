//! Fuzz entry point for the checkpoint reader.
//!
//! A checkpoint is hashed per chunk and per manifest, so random bytes stop at the first hash
//! check. The entry point therefore has three modes, chosen by the first input byte modulo 3.
//! 0: the rest is the file. 1: the rest is a list of edits to the sections of a valid
//! checkpoint with every table filled, and the file is written again, so the hashes are valid
//! and the edits reach the section loaders. 2: the rest is a list of edits to the header and
//! manifest bytes of that checkpoint, and the manifest hash is recomputed, so the edits reach
//! the count and layout checks. A file that loads must write and load again to the same
//! design. Every file is in a temporary directory that the call removes. The `fuzz/` crate
//! (cargo-fuzz) and the bounded proptest runs below both call it.

#![allow(
    clippy::unwrap_used,
    reason = "the seed is fixed and a file system failure must stop the fuzzer"
)]

use std::path::Path;
use std::sync::OnceLock;

use craft_api::fact::FactSet;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::LayerId;

use crate::checkpoint::sections::{RawSection, all_sections};
use crate::checkpoint::writer::write_sections;
use crate::checkpoint::{
    CHUNK_ROWS, CheckpointHash, Digest, ElemKind, HEADER_LEN, Header, read, read_owned, write,
};
use crate::db::{Db, HighWater};
use crate::ext::SectionRegistry;
use crate::tables::{BlockageKind, BusKind, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir};

/// A design with every core table in use: ports, buses, bit nets, constants, floorplan,
/// blockages, regions, groups, route segments, datapath regions, and deleted rows.
///
/// # Panics
/// Never, unless the database rejects the fixed setup.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one row per table")]
pub fn rich_db() -> Db {
    let pt = |x, y| Point { x, y };
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    let spare = t.add_module("spare");
    let a1 = t.add_net_bit(crate::ROOT_SCOPE, "a", Some(1), top).unwrap();
    let a0 = t.add_net_bit(crate::ROOT_SCOPE, "a", Some(0), top).unwrap();
    let y = t.add_net(crate::ROOT_SCOPE, "y", top).unwrap();
    let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
    let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
    t.add_net(crate::ROOT_SCOPE, "gone", spare).unwrap();
    let p1 = t.add_port(top, "a", Some(1), PortDir::Input).unwrap();
    let p0 = t.add_port(top, "a", Some(0), PortDir::Input).unwrap();
    let py = t.add_port(top, "y", None, PortDir::Output).unwrap();
    t.add_port(top, "z", None, PortDir::Inout).unwrap();
    t.connect_port(p1, Some(a1)).unwrap();
    t.connect_port(p0, Some(a0)).unwrap();
    t.connect_port(py, Some(y)).unwrap();
    t.add_bus(top, "a", 1, 0, BusKind::Port).unwrap();
    t.add_bus(top, "w", 0, 3, BusKind::Net).unwrap();
    let u0 = t
        .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(spare))
        .unwrap();
    let u1 = t
        .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(spare))
        .unwrap();
    let u2 = t
        .add_inst(crate::ROOT_SCOPE, "u2", top, MasterRef::Module(spare))
        .unwrap();
    t.add_pin_bit(u0, "a", Some(1)).unwrap();
    t.add_const_net(top, true).unwrap();
    t.set_net_constant(y, Some(false)).unwrap();
    t.set_top(Some(top)).unwrap();
    t.set_die(Some(Rect::new(pt(0, 0), pt(1000, 800)))).unwrap();
    t.add_row("row0", "core", pt(0, 0), Orient::N, 10, pt(100, 0));
    t.add_row("row1", "core", pt(0, 100), Orient::FS, 10, pt(100, 0));
    t.add_track(LayerId::new(1), TrackDir::X, 50, 20, 100)
        .unwrap();
    t.add_track(LayerId::new(2), TrackDir::Y, 40, 16, 100)
        .unwrap();
    let io = t.add_io_pin(py).unwrap();
    t.set_io_pin_shape(io, Some(LayerId::new(3)), Rect::new(pt(-5, -5), pt(5, 5)))
        .unwrap();
    t.place_io_pin(io, pt(0, 400), Orient::W, PlaceStatus::Fixed)
        .unwrap();
    let r = Rect::new(pt(0, 0), pt(40, 30));
    t.add_blockage(BlockageKind::Placement, r, 0.0, None)
        .unwrap();
    t.add_blockage(BlockageKind::PlacementPartial, r, 25.0, None)
        .unwrap();
    t.add_blockage(BlockageKind::Routing, r, 0.0, Some(LayerId::new(2)))
        .unwrap();
    let fence = t.add_region("fence", RegionKind::Fence);
    t.add_region_rect(fence, Rect::new(pt(0, 0), pt(10, 10)))
        .unwrap();
    let guide = t.add_region("guide", RegionKind::Guide);
    let g0 = t.add_group("g0", Some(fence)).unwrap();
    let g1 = t.add_group("g1", Some(guide)).unwrap();
    t.add_group("g2", None).unwrap();
    t.set_inst_group(u0, Some(g0)).unwrap();
    t.set_inst_group(u1, Some(g1)).unwrap();
    t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(0, 0), pt(0, 8), 2))
        .unwrap();
    t.add_seg(crate::Seg::wire(n1, LayerId::new(2), pt(3, 4), pt(9, 4), 5))
        .unwrap();
    let (l0, l1, l2) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
    t.add_seg(crate::Seg {
        form: crate::SegForm::Rect,
        width: 0,
        kind: crate::RouteKind::Special,
        status: crate::RouteStatus::Fixed,
        shape: crate::RouteShape::FollowPin,
        ..crate::Seg::wire(n0, l1, pt(0, 0), pt(4, 2), 0)
    })
    .unwrap();
    t.add_seg(crate::Seg {
        ext_a: Some(0),
        ext_b: Some(3),
        mask: std::num::NonZeroU8::new(2),
        ..crate::Seg::wire(n1, l2, pt(9, 4), pt(9, 9), 2)
    })
    .unwrap();
    let shape = |layer, rect, mask| crate::library::Shape { layer, rect, mask };
    let fixed = t
        .add_via_def(
            "via12_fixed",
            l0,
            l1,
            l2,
            // Two cuts with masks.
            vec![
                shape(l1, Rect::new(pt(-1, -1), pt(1, 1)), Some(1)),
                shape(l1, Rect::new(pt(3, -1), pt(5, 1)), Some(2)),
            ],
            None,
        )
        .unwrap();
    let generated = crate::library::ViaParams {
        rule: "rule12".into(),
        cut_size: pt(2, 2),
        cut_spacing: pt(2, 2),
        enc_bottom: pt(1, 0),
        enc_top: pt(0, 1),
        rows: 1,
        cols: 2,
        origin: pt(0, 0),
        offset_bottom: pt(0, 0),
        offset_top: pt(1, 1),
        pattern: Some("1_C".into()),
    };
    t.add_via_def("via12_gen", l0, l1, l2, Vec::new(), Some(&generated))
        .unwrap();
    let gone_def = t
        .add_via_def(
            "via_gone",
            l0,
            l1,
            l2,
            vec![crate::library::Shape::unmasked(
                l1,
                Rect::new(pt(0, 0), pt(1, 1)),
            )],
            None,
        )
        .unwrap();
    t.delete_via_def(gone_def).unwrap();
    let via = crate::Via {
        net: n0,
        via: crate::ViaRef::Design(fixed),
        at: pt(0, 8),
        orient: Orient::FN,
        kind: crate::RouteKind::Regular,
        status: crate::RouteStatus::Routed,
        shape: crate::RouteShape::None,
        mask: craft_core::mask::ViaMask::from_bits(0x210).unwrap(),
    };
    t.add_via(via).unwrap();
    let gone_via = t
        .add_via(crate::Via {
            at: pt(1, 1),
            ..via
        })
        .unwrap();
    t.delete_via(gone_via).unwrap();
    t.add_gcell_grid(TrackDir::X, 0, 5, 10).unwrap();
    let gone_grid = t.add_gcell_grid(TrackDir::Y, 0, 2, 7).unwrap();
    t.delete_gcell_grid(gone_grid).unwrap();
    let dp = t.add_dp_region("dp");
    let gone = t.add_dp_region("dp_gone");
    t.dissolve_dp_region(gone).unwrap();
    t.set_inst_dp_region(u2, Some(dp)).unwrap();
    let _ = t.commit("rich");
    db
}

/// One section of the seed checkpoint, owned.
struct Seed {
    name: &'static str,
    kind: ElemKind,
    rows: u64,
    chunks: Vec<Vec<u8>>,
}

/// The sections of [`rich_db`] and its high-water marks.
fn seed() -> &'static (Vec<Seed>, HighWater) {
    static SEED: OnceLock<(Vec<Seed>, HighWater)> = OnceLock::new();
    SEED.get_or_init(|| {
        let db = rich_db();
        let snap = db.snapshot();
        let secs = all_sections(&snap.design, db.names_column()).unwrap();
        let seeds = secs
            .iter()
            .map(|s| Seed {
                name: s.name,
                kind: s.kind,
                rows: s.rows,
                chunks: (0..s.rows.div_ceil(u64::from(CHUNK_ROWS)))
                    .map(|i| (s.chunk)(usize::try_from(i).unwrap()))
                    .collect(),
            })
            .collect();
        (seeds, db.high_water())
    })
}

/// A valid checkpoint of [`rich_db`], as bytes.
fn seed_file() -> &'static [u8] {
    static FILE: OnceLock<Vec<u8>> = OnceLock::new();
    FILE.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seed.sccp");
        write(
            &rich_db(),
            CheckpointHash::root(b"fuzz"),
            "fuzz",
            FactSet::new(),
            &path,
        )
        .unwrap();
        std::fs::read(path).unwrap()
    })
}

/// The seed sections with `edits` applied: groups of 8 bytes, section, kind, position (2),
/// value (4). Kind 0 overwrites 4 bytes of the first chunk, 1 cuts the row count, 2 adds
/// zero rows. Only sections of one chunk change their row count.
fn edited(edits: &[u8]) -> Vec<Seed> {
    let mut secs: Vec<Seed> = seed()
        .0
        .iter()
        .map(|s| Seed {
            name: s.name,
            kind: s.kind,
            rows: s.rows,
            chunks: s.chunks.clone(),
        })
        .collect();
    for e in edits.as_chunks::<8>().0 {
        let s = &mut secs[usize::from(e[0]) % seed().0.len()];
        let pos = usize::from(u16::from_le_bytes([e[2], e[3]]));
        let v = [e[4], e[5], e[6], e[7]];
        let width = s.kind.size();
        match e[1] % 3 {
            0 => {
                if let Some(c) = s.chunks.first_mut().filter(|c| !c.is_empty()) {
                    let at = pos % c.len();
                    let n = v.len().min(c.len() - at);
                    c[at..at + n].copy_from_slice(&v[..n]);
                }
            }
            1 if s.chunks.len() == 1 => {
                s.rows = u64::from(u32::from_le_bytes(v)) % (s.rows + 1);
                s.chunks[0].truncate(usize::try_from(s.rows).unwrap() * width);
            }
            2 if s.chunks.len() <= 1 => {
                let rows = s.rows + u64::from(v[0] % 8) + 1;
                if rows <= u64::from(CHUNK_ROWS) {
                    s.rows = rows;
                    if s.chunks.is_empty() {
                        s.chunks.push(Vec::new());
                    }
                    s.chunks[0].resize(usize::try_from(rows).unwrap() * width, 0);
                }
            }
            _ => {}
        }
    }
    secs
}

/// Opens the file at `path` and checks that a file that loads round-trips. `dir` holds the
/// scratch copy and the second file.
fn check_file(dir: &Path, path: &Path) {
    let scratch = dir.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let Ok((db, hash)) = read(path, &scratch, &SectionRegistry::core()) else {
        return;
    };
    let again = dir.join("again.sccp");
    let written = write(&db, hash, "fuzz", FactSet::new(), &again)
        .unwrap_or_else(|e| panic!("a loaded design does not write: {e}"));
    let (back, _) = read_owned(&written.file, &SectionRegistry::core())
        .unwrap_or_else(|e| panic!("a written file does not load: {e}"));
    assert!(
        db.snapshot().design.content_eq(&back.snapshot().design),
        "the round trip changed the design"
    );
    assert_eq!(db.high_water(), back.high_water());
}

/// The seed file with `edits` applied, groups of 11 bytes: a target, a position (2) and a
/// value (8). Target 0 overwrites the offset or the length of the manifest in the header
/// (position bit 0 picks which). Any other target overwrites up to 8 bytes of the manifest.
/// The manifest hash and length are made to match the edited manifest first.
fn edited_manifest(edits: &[u8]) -> Vec<u8> {
    let file = seed_file();
    let h = Header::decode(file).unwrap();
    let start = usize::try_from(h.manifest_offset).unwrap();
    let mut manifest = file[start..].to_vec();
    let mut header_edits = Vec::new();
    for e in edits.as_chunks::<11>().0 {
        let pos = usize::from(u16::from_le_bytes([e[1], e[2]]));
        let v: [u8; 8] = e[3..].try_into().unwrap();
        if e[0] == 0 {
            header_edits.push((pos % 2, u64::from_le_bytes(v)));
        } else {
            let at = pos % manifest.len();
            let n = v.len().min(manifest.len() - at);
            manifest[at..at + n].copy_from_slice(&v[..n]);
        }
    }
    let mut h = Header {
        manifest_len: manifest.len() as u64,
        manifest_hash: Digest(*blake3::hash(&manifest).as_bytes()),
        ..h
    };
    for (which, v) in header_edits {
        if which == 0 {
            h.manifest_offset = v;
        } else {
            h.manifest_len = v;
        }
    }
    let mut out = file[..start].to_vec();
    out[..HEADER_LEN].copy_from_slice(&h.encode());
    out.extend_from_slice(&manifest);
    out
}

/// Reads `data` as described in the module comment.
///
/// # Panics
/// Panics when the reader panics, or a design that loaded does not write and load again to
/// the same content.
pub fn checkpoint(data: &[u8]) {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("in.sccp");
    match mode % 3 {
        0 => std::fs::write(&path, rest).unwrap(),
        1 => {
            let secs = edited(rest);
            let raw: Vec<RawSection<'_>> = secs
                .iter()
                .map(|s| RawSection {
                    stored: None,
                    name: s.name,
                    kind: s.kind,
                    rows: s.rows,
                    chunk: Box::new(|i| s.chunks.get(i).cloned().unwrap_or_default()),
                })
                .collect();
            // An edit that breaks the writer's own length rule gives no file.
            if write_sections(
                &raw,
                CheckpointHash::root(b"fuzz"),
                "fuzz",
                FactSet::new(),
                seed().1,
                &path,
            )
            .is_err()
            {
                return;
            }
        }
        _ => std::fs::write(&path, edited_manifest(rest)).unwrap(),
    }
    check_file(dir.path(), &path);
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn unedited_seed_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.sccp");
        let secs = edited(&[]);
        let raw: Vec<RawSection<'_>> = secs
            .iter()
            .map(|s| RawSection {
                stored: None,
                name: s.name,
                kind: s.kind,
                rows: s.rows,
                chunk: Box::new(|i| s.chunks[i].clone()),
            })
            .collect();
        write_sections(
            &raw,
            CheckpointHash::root(b"fuzz"),
            "fuzz",
            FactSet::new(),
            seed().1,
            &path,
        )
        .unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let (db, _) = read(&path, &scratch, &SectionRegistry::core()).unwrap();
        assert!(
            db.snapshot()
                .design
                .content_eq(&rich_db().snapshot().design)
        );
        // The manifest mode with no edits gives the seed file back.
        assert_eq!(edited_manifest(&[]), seed_file());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn edited_checkpoints_never_panic(edits in proptest::collection::vec(any::<u8>(), 0..200)) {
            let mut d = vec![1];
            d.extend(edits);
            checkpoint(&d);
        }

        #[test]
        fn edited_manifests_never_panic(edits in proptest::collection::vec(any::<u8>(), 0..200)) {
            let mut d = vec![2];
            d.extend(edits);
            checkpoint(&d);
        }

        #[test]
        fn mutated_files_never_panic(
            edits in proptest::collection::vec((any::<u16>(), any::<u8>()), 0..8),
        ) {
            let mut file = seed_file().to_vec();
            for (at, v) in edits {
                let n = file.len();
                file[usize::from(at) % n] = v;
            }
            let mut d = vec![0];
            d.extend(file);
            checkpoint(&d);
        }
    }
}
