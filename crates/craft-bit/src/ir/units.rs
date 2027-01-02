//! The units of the Bit IR: which row chunks an edit changed.
//!
//! Every table is a set of copy-on-write columns ([`craft_db::Column`]). A unit is one chunk of
//! one column (`craft_db::unit`: the column in the upper 16 bits, the chunk in the lower 16),
//! so the rows of a node chunk are one unit for each of the `fanin`, `kind`, `alive` ...
//! columns. [`BitIr::changed_units`] lists the units whose chunk is not the same allocation as
//! in an older value: by construction, because a write to a chunk that the older value still
//! shares copies it. The older value must be a clone taken before the edits.
//!
//! The column numbers are the order of [`COLUMNS`]. The arithmetic mark (`arith`) is not a
//! column: its one unit is [`ARITH_UNIT`], listed when the two values differ. The per-module
//! row lists, the interner and the port counters are derived from the columns and have no
//! unit.

use craft_db::Column;

use super::BitIr;
use crate::ids::BModuleId;
use crate::mem::{Bytes, ColumnBytes};

/// The unit of the arithmetic mark (`BitIr::arith`): column `0xFFFF`, chunk 0.
pub const ARITH_UNIT: u32 = 0xFFFF << 16;

/// The columns, as `table.column`, in the order of their numbers.
pub const COLUMNS: [&str; 58] = [
    "modules.alive",
    "modules.name",
    "modules.scopes",
    "scopes.module",
    "scopes.parent",
    "scopes.name",
    "scopes.inst_module",
    "nodes.alive",
    "nodes.fanin",
    "nodes.kind",
    "nodes.module",
    "nodes.dp_region",
    "nodes.origin",
    "ports.bit",
    "ports.dir",
    "ports.driver",
    "ports.module",
    "ports.name",
    "ports.vector",
    "seqs.async",
    "seqs.ctrl",
    "seqs.data",
    "seqs.flags",
    "seqs.kind",
    "seqs.name",
    "seqs.node",
    "seqs.sync",
    "cells.alive",
    "cells.kind",
    "cells.libcell",
    "cells.module",
    "cells.n_out",
    "cells.name",
    "cells.pins",
    "cells.dp_region",
    "cells.origin",
    "cells.pin_lit",
    "cells.master_pin",
    "cells.master_start",
    "insts.alive",
    "insts.callee",
    "insts.module",
    "insts.name",
    "insts.pins",
    "insts.pin_lit",
    "insts.origin",
    "tris.alive",
    "tris.cell",
    "tris.data",
    "tris.en",
    "tris.module",
    "wires.module",
    "wires.name",
    "wires.members",
    "wires.kind",
    "wires.a",
    "wires.b",
    "strings",
];

/// The name of the column of `unit`: `table.column`, `strings` or `arith`.
#[must_use]
pub fn column_name(unit: u32) -> &'static str {
    let c = usize::from(craft_db::unit_parts(unit).0);
    if c == 0xFFFF {
        "arith"
    } else {
        COLUMNS.get(c).copied().unwrap_or("?")
    }
}

/// What a walk over the columns of two values does with each pair of columns.
trait Visit {
    fn col<T: Clone>(&mut self, now: &Column<T>, since: &Column<T>);
}

struct Acc {
    out: Vec<u32>,
    next: u16,
}

impl Visit for Acc {
    fn col<T: Clone>(&mut self, now: &Column<T>, since: &Column<T>) {
        now.push_changed_units(since, self.next, &mut self.out);
        self.next += 1;
    }
}

/// The bytes of every column, and of the chunks that differ from the clone.
struct Sizes {
    out: Vec<ColumnBytes>,
}

impl Visit for Sizes {
    fn col<T: Clone>(&mut self, now: &Column<T>, since: &Column<T>) {
        let size = std::mem::size_of::<T>() as u64;
        let bytes = (0..now.chunk_count())
            .map(|i| now.chunk(i).len() as u64 * size)
            .sum();
        let copied = now
            .changed_chunks(since)
            .into_iter()
            .filter(|&i| i < now.chunk_count())
            .map(|i| now.chunk(i).len() as u64 * size)
            .sum();
        let name = COLUMNS.get(self.out.len()).copied().unwrap_or("?");
        self.out.push(ColumnBytes {
            name,
            bytes,
            copied,
        });
    }
}

impl BitIr {
    /// Calls `v.col` for each column of `self` with the column of `s` (the same table and
    /// column), in the order of [`COLUMNS`].
    fn walk<V: Visit>(&self, s: &BitIr, a: &mut V) {
        let n = self;
        a.col(&n.modules.alive, &s.modules.alive);
        a.col(&n.modules.name, &s.modules.name);
        a.col(&n.modules.scopes, &s.modules.scopes);
        a.col(&n.scope_rows.module, &s.scope_rows.module);
        a.col(&n.scope_rows.parent, &s.scope_rows.parent);
        a.col(&n.scope_rows.name, &s.scope_rows.name);
        a.col(&n.scope_rows.inst_module, &s.scope_rows.inst_module);
        a.col(&n.nodes.alive, &s.nodes.alive);
        a.col(&n.nodes.fanin, &s.nodes.fanin);
        a.col(&n.nodes.kind, &s.nodes.kind);
        a.col(&n.nodes.module, &s.nodes.module);
        a.col(&n.nodes.dp_region, &s.nodes.dp_region);
        a.col(&n.nodes.origin, &s.nodes.origin);
        a.col(&n.ports.bit, &s.ports.bit);
        a.col(&n.ports.dir, &s.ports.dir);
        a.col(&n.ports.driver, &s.ports.driver);
        a.col(&n.ports.module, &s.ports.module);
        a.col(&n.ports.name, &s.ports.name);
        a.col(&n.ports.vector, &s.ports.vector);
        a.col(&n.seqs.async_, &s.seqs.async_);
        a.col(&n.seqs.ctrl, &s.seqs.ctrl);
        a.col(&n.seqs.data, &s.seqs.data);
        a.col(&n.seqs.flags, &s.seqs.flags);
        a.col(&n.seqs.kind, &s.seqs.kind);
        a.col(&n.seqs.name, &s.seqs.name);
        a.col(&n.seqs.node, &s.seqs.node);
        a.col(&n.seqs.sync, &s.seqs.sync);
        a.col(&n.cells.alive, &s.cells.alive);
        a.col(&n.cells.kind, &s.cells.kind);
        a.col(&n.cells.libcell, &s.cells.libcell);
        a.col(&n.cells.module, &s.cells.module);
        a.col(&n.cells.n_out, &s.cells.n_out);
        a.col(&n.cells.name, &s.cells.name);
        a.col(&n.cells.pins, &s.cells.pins);
        a.col(&n.cells.dp_region, &s.cells.dp_region);
        a.col(&n.cells.origin, &s.cells.origin);
        a.col(&n.cells.pin_lit, &s.cells.pin_lit);
        a.col(&n.cells.master_pin, &s.cells.master_pin);
        a.col(&n.cells.master_start, &s.cells.master_start);
        a.col(&n.insts.alive, &s.insts.alive);
        a.col(&n.insts.callee, &s.insts.callee);
        a.col(&n.insts.module, &s.insts.module);
        a.col(&n.insts.name, &s.insts.name);
        a.col(&n.insts.pins, &s.insts.pins);
        a.col(&n.insts.pin_lit, &s.insts.pin_lit);
        a.col(&n.insts.origin, &s.insts.origin);
        a.col(&n.tris.alive, &s.tris.alive);
        a.col(&n.tris.cell, &s.tris.cell);
        a.col(&n.tris.data, &s.tris.data);
        a.col(&n.tris.en, &s.tris.en);
        a.col(&n.tris.module, &s.tris.module);
        a.col(&n.wires.module, &s.wires.module);
        a.col(&n.wires.name, &s.wires.name);
        a.col(&n.wires.members, &s.wires.members);
        a.col(&n.wires.kind, &s.wires.kind);
        a.col(&n.wires.a, &s.wires.a);
        a.col(&n.wires.b, &s.wires.b);
        a.col(&n.strings, &s.strings);
    }

    /// The bytes of every column, in the order of [`COLUMNS`]. With `since`, an older clone of
    /// this value, `copied` is the bytes of the chunks that are not the same allocation: what
    /// the writes since the clone copied. Chunks are counted by their rows; the spare room of an
    /// allocation is not.
    #[must_use]
    pub fn column_bytes(&self, since: Option<&BitIr>) -> Vec<ColumnBytes> {
        let mut v = Sizes { out: Vec::new() };
        self.walk(since.unwrap_or(self), &mut v);
        v.out
    }

    /// The units that differ from `since`, an older clone of this value, sorted and without
    /// repeats: the chunks of the columns that are not the same allocation, and
    /// [`ARITH_UNIT`] when the arithmetic mark differs. A unit that is not listed holds the
    /// same rows in both values.
    #[must_use]
    pub fn changed_units(&self, since: &BitIr) -> Vec<u32> {
        let mut a = Acc {
            out: Vec::new(),
            next: 0,
        };
        self.walk(since, &mut a);
        debug_assert_eq!(usize::from(a.next), COLUMNS.len());
        let (n, s) = (self, since);
        let mut out = a.out;
        if n.arith != s.arith || n.pin_cells != s.pin_cells {
            out.push(ARITH_UNIT);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The bytes of the row list of module `m` (the rows of its nodes).
    #[must_use]
    pub fn module_rows_bytes(&self, m: BModuleId) -> Bytes {
        Bytes::of_vec(&self.rows_of(m).nodes)
    }
}
