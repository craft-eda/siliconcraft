//! A count in a file must not make a reader allocate by it. A counting allocator records the
//! largest single allocation of a read, for the AIGER reader (header counts) and for the
//! checkpoint loader of the Bit IR (the output count of a cell, names).

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use std::sync::Arc;

use craft_alloc_probe::Counting;
use craft_api::fact::FactSet;
use craft_bit::aiger::read;
use craft_bit::{BIT, BitIr, DffSpec};
use craft_core::id::{DpRegionId, LibCellId};
use craft_db::checkpoint::{CheckpointHash, RawSection, read_owned, write};
use craft_db::{Db, Extension, SectionRegistry};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// The largest single allocation of `read(data)`.
fn largest(data: &[u8]) -> (usize, bool) {
    ALLOC.reset();
    let ok = read(data, "t").is_ok();
    (ALLOC.largest(), ok)
}

/// One test function for both readers, so that no other thread allocates while a read is
/// measured.
#[test]
fn huge_counts_no_allocation() {
    const MIB: usize = 1 << 20;
    // The largest M the reader accepts, with nothing defined.
    let (max, ok) = largest(b"aag 2147483647 0 0 0 0\n");
    assert!(ok);
    assert!(max < MIB, "largest allocation {max}");
    let a = read(b"aag 2147483647 0 0 0 0\n", "t").unwrap();
    assert_eq!(a.max_var, 2_147_483_647);
    assert!(a.inputs.is_empty() && a.latches.is_empty());
    assert!(a.outputs.is_empty() && a.ands.is_empty());
    // Huge counts in a tiny file, ASCII and binary: refused, without a large allocation.
    for data in [
        &b"aag 2147483647 2147483647 0 0 0\n"[..],
        b"aag 2147483647 0 2147483647 2147483647 0\n",
        b"aig 2147483647 2147483647 0 0 0\n",
        b"aig 2147483647 0 0 0 2147483647\n",
        b"aag 0 0 0 0 0 0 0 4294967295 0\n",
    ] {
        let (max, ok) = largest(data);
        assert!(!ok);
        assert!(max < MIB, "largest allocation {max} for {data:?}");
    }
    checkpoint_counts();
}

/// A bit extension that writes `ir` with the first chunk of one section replaced.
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

    fn dp_region_tag_end(&self) -> u32 {
        0
    }

    fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        None
    }
}

/// A fixed cell whose output count, or a name, says 2^32 - 1 must not make the loader
/// allocate by it: the file is refused, in small allocations.
fn checkpoint_counts() {
    const MIB: usize = 1 << 20;
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    ir.fixed_cell(m, LibCellId::new(1), "u", &[(0, a)], &[1], None)
        .unwrap();
    let spec = DffSpec {
        clk: a,
        d: a,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    ir.dff(m, spec, "r", None).unwrap();
    let big = u32::MAX.to_le_bytes().to_vec();
    let mut reg = SectionRegistry::core();
    reg.register(&BIT).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for name in ["bit.cells.n_out", "bit.seq.name", "bit.cells.name"] {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_extension(Arc::new(Tamper {
            ir: ir.clone(),
            name,
            bytes: big.clone(),
        }))
        .unwrap();
        let _ = t.commit("bit");
        let file = dir.path().join(name);
        let w = write(&db, CheckpointHash::root(b"t"), "t", FactSet::new(), &file).unwrap();
        ALLOC.reset();
        let read = read_owned(&w.file, &reg);
        let max = ALLOC.largest();
        assert!(read.is_err(), "{name}: a count of 2^32 - 1 is not valid");
        assert!(max < MIB, "{name}: largest allocation {max}");
    }
}
