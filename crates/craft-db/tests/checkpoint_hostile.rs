//! Hostile counts in a checkpoint header or manifest must fail cleanly and must not drive a
//! large allocation. The manifest hash is recomputed after each edit, so the edits reach the
//! manifest decoder and the layout checks instead of stopping at the hash check. Each case
//! names the rule that must reject it.

#![allow(clippy::unwrap_used, reason = "helpers outside test functions")]
#![allow(clippy::too_many_lines, reason = "one case per rule")]

use std::path::Path;

use craft_alloc_probe::Counting;
use craft_api::fact::FactSet;
use craft_db::MasterRef;
use craft_db::checkpoint::{CheckpointHash, Digest, HEADER_LEN, Header, Reader, write};
use craft_db::db::Db;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// No open of a hostile file may request more than this in one allocation.
const LIMIT: usize = 1 << 20;

/// A checkpoint file with a few rows, as bytes.
fn valid(dir: &Path) -> Vec<u8> {
    let mut db = Db::new();
    let mut t = db.begin();
    let m = t.add_module("top");
    t.add_inst(craft_db::ROOT_SCOPE, "u0", m, MasterRef::Module(m))
        .unwrap();
    t.add_inst(craft_db::ROOT_SCOPE, "u1", m, MasterRef::Module(m))
        .unwrap();
    let _ = t.commit("fill");
    let path = dir.join("valid.sccp");
    write(
        &db,
        CheckpointHash(Digest([7; 32])),
        "t",
        FactSet::new(),
        &path,
    )
    .unwrap();
    std::fs::read(path).unwrap()
}

/// `file` with the manifest edited by `f` and the header's length and hash made to match.
fn with_manifest(file: &[u8], f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let h = Header::decode(file).unwrap();
    let start = usize::try_from(h.manifest_offset).unwrap();
    let mut manifest = file[start..].to_vec();
    f(&mut manifest);
    let mut out = file[..start].to_vec();
    let hdr = Header {
        manifest_len: manifest.len() as u64,
        manifest_hash: Digest(*blake3::hash(&manifest).as_bytes()),
        ..h
    };
    out[..HEADER_LEN].copy_from_slice(&hdr.encode());
    out.extend_from_slice(&manifest);
    out
}

/// Opens `bytes` and returns the error message, if any, and the largest allocation seen.
fn open(dir: &Path, bytes: &[u8]) -> (Option<String>, usize) {
    let path = dir.join("hostile.sccp");
    std::fs::write(&path, bytes).unwrap();
    let scratch = dir.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    ALLOC.reset();
    let r = Reader::open_copy(&path, &scratch);
    let largest = ALLOC.largest();
    (r.err().map(|e| e.to_string()), largest)
}

/// Offset of the section count in the manifest: hash, tool version, high-water marks,
/// chunk size, facts.
fn count_offset(manifest: &[u8]) -> usize {
    let tv = usize::from(u16::from_le_bytes([manifest[32], manifest[33]]));
    32 + 2 + tv + std::mem::size_of::<craft_db::HighWater>() + 4 + 8
}

/// One test function, so that no other thread allocates while an open is measured.
#[test]
fn hostile_counts_are_rejected_without_large_allocations() {
    let tmp = tempfile::tempdir().unwrap();
    let file = valid(tmp.path());
    let (err, _) = open(tmp.path(), &file);
    assert_eq!(err, None, "the unedited file must open");

    // The bytes, and a fragment of the message that names the rule that rejects them.
    let mut cases: Vec<(&str, &str, Vec<u8>)> = Vec::new();
    let range = "manifest range does not match the file";
    let end = "unexpected end of data";

    // Header fields.
    let h = Header::decode(&file).unwrap();
    for (what, offset, len) in [
        ("manifest offset max", u64::MAX, h.manifest_len),
        ("manifest len max", h.manifest_offset, u64::MAX),
        ("manifest len huge", h.manifest_offset, 1 << 62),
        ("manifest offset zero", 0, h.manifest_len),
    ] {
        let mut b = file.clone();
        let hdr = Header {
            manifest_offset: offset,
            manifest_len: len,
            ..h
        };
        b[..HEADER_LEN].copy_from_slice(&hdr.encode());
        cases.push((what, range, b));
    }

    // Manifest section count.
    let start = usize::try_from(h.manifest_offset).unwrap();
    let at = count_offset(&file[start..]);
    for (what, n) in [("count max", u32::MAX), ("count large", 1 << 24)] {
        cases.push((
            what,
            "section count exceeds the manifest size",
            with_manifest(&file, |m| m[at..at + 4].copy_from_slice(&n.to_le_bytes())),
        ));
    }

    // The first section's row count, with no hashes to match it.
    let name_len = |m: &[u8]| usize::from(u16::from_le_bytes([m[at + 4], m[at + 5]]));
    for (what, why, rows) in [
        ("rows max", "has too many rows", u64::MAX),
        (
            "rows u32 max",
            "hashes exceed the manifest",
            u64::from(u32::MAX),
        ),
        ("rows 2^40", "has too many rows", 1 << 40),
    ] {
        cases.push((
            what,
            why,
            with_manifest(&file, |m| {
                let r = at + 4 + 2 + name_len(m) + 1;
                m[r..r + 8].copy_from_slice(&rows.to_le_bytes());
            }),
        ));
    }

    // An aligned offset that overflows with the byte count: 512 rows are at least 512
    // bytes for every element type, and `u64::MAX - 63` is a multiple of 64.
    cases.push((
        "offset max",
        "overflows the file",
        with_manifest(&file, |m| {
            let r = at + 4 + 2 + name_len(m) + 1;
            m[r..r + 8].copy_from_slice(&512u64.to_le_bytes());
            m[r + 8..r + 16].copy_from_slice(&(u64::MAX - 63).to_le_bytes());
        }),
    ));

    // An offset that is not a multiple of the alignment.
    cases.push((
        "offset misaligned",
        "is misaligned",
        with_manifest(&file, |m| {
            let o = at + 4 + 2 + name_len(m) + 1 + 8;
            m[o..o + 8].copy_from_slice(&(u64::MAX - 7).to_le_bytes());
        }),
    ));

    // A tool version length that runs past the manifest.
    cases.push((
        "tool version length max",
        end,
        with_manifest(&file, |m| {
            m[32..34].copy_from_slice(&u16::MAX.to_le_bytes());
        }),
    ));

    // The manifest cut short: inside the hash, the tool version, the marks, then past them,
    // where the section count no longer fits.
    let count = "section count exceeds the manifest size";
    for (cut, why) in [
        (0, end),
        (1, end),
        (31, end),
        (32, end),
        (33, end),
        (40, end),
        (at, end),
        (at + 4, count),
        (at + 20, count),
        (at + 200, count),
    ] {
        cases.push((
            "manifest cut",
            why,
            with_manifest(&file, |m| m.truncate(cut.min(m.len()))),
        ));
    }

    for (what, why, bytes) in &cases {
        let (err, largest) = open(tmp.path(), bytes);
        let err = err.unwrap_or_else(|| panic!("{what}: the file was accepted"));
        assert!(
            err.contains(why),
            "{what}: {err:?} does not mention {why:?}"
        );
        assert!(largest < LIMIT, "{what}: one allocation of {largest} bytes");
    }
}
