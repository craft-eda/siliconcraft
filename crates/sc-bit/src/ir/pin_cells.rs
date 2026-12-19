//! The boundary pin cells: the buffers that the inline puts on the port bits of the scopes that a
//! constraint names.
//!
//! The inline (`hier.mode = flat`) replaces every port of an instance by the literal of the
//! parent, so a pin of a scope (`top/u_div/clk_o`) has no object left. A constraint can name
//! such a pin (a generated clock on the output of a divider). The inline keeps that port bit as a
//! fixed library buffer, and this table names the buffers: for each, the scope it stands in,
//! the port and the bit, and the direction.
//!
//! The table is keyed by the module of the cell and its name (a string of the pool), which the
//! flat copy makes from the scope path and the port bit (`sc_core::hier_name::boundary_pin_local`)
//! and which no pass changes, so no pass has to follow the table: a replacement of a node, a
//! compaction or a removal of logic leaves it as it is. The module is in the key because two
//! contents that keep a scope of the same local path have a cell of the same name. A row whose
//! cell is gone is `BIT0129` in the verifier.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::BitIr;
use crate::ids::{BModuleId, BStrId, CellId};

/// What the table knows about one boundary pin cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PinCell {
    /// The scope (a row of the scope tree) whose port bit the cell holds.
    pub scope: u32,
    /// The string of the port name in the pool.
    pub port: u32,
    /// The bit of the port; 0 for a scalar port.
    pub bit: u32,
    /// The port is a scalar: the name of its cell has no bit (`port$pin`, not `port[bit]$pin`).
    pub scalar: bool,
    /// The port is an output of the scope; else it is an input.
    pub output: bool,
}

/// The rows by the module of the cell and the string of the cell name.
pub(crate) type PinCellMap = BTreeMap<(u32, u32), PinCell>;

impl BitIr {
    /// Records that the fixed cell `cell` is the buffer on the port bit `port[bit]` of `scope`
    /// (`bit` is 0 and `scalar` set for a scalar port).
    pub fn add_pin_cell(
        &mut self,
        cell: CellId,
        scope: u32,
        port: &str,
        bit: Option<u32>,
        output: bool,
    ) {
        let key = (
            *self.cells.module.get(cell.raw()),
            self.cell_name(cell).raw(),
        );
        let port = self.intern(port);
        Arc::make_mut(&mut self.pin_cells).insert(
            key,
            PinCell {
                scope,
                port,
                bit: bit.unwrap_or(0),
                scalar: bit.is_none(),
                output,
            },
        );
    }

    /// The rows of the table as (module, cell name, row), ascending by module and the string ID
    /// of the name.
    pub fn pin_cells(&self) -> impl Iterator<Item = (BModuleId, BStrId, &PinCell)> {
        self.pin_cells
            .iter()
            .map(|(&(m, n), p)| (BModuleId::new(m), BStrId::new(n), p))
    }

    /// The row of the fixed cell `cell`, when it is a boundary pin cell.
    #[must_use]
    pub fn pin_cell_of(&self, cell: CellId) -> Option<&PinCell> {
        self.pin_cells.get(&(
            *self.cells.module.get(cell.raw()),
            self.cell_name(cell).raw(),
        ))
    }

    /// The number of boundary pin cells.
    #[must_use]
    pub fn pin_cell_count(&self) -> usize {
        self.pin_cells.len()
    }

    /// The text of the port name of a row.
    #[must_use]
    pub fn pin_cell_port(&self, p: &PinCell) -> &str {
        self.strings.get(p.port)
    }

    /// Replaces the table by `rows` (the copy of a module that builds the cells itself).
    pub(crate) fn set_pin_cells(&mut self, rows: PinCellMap) {
        self.pin_cells = Arc::new(rows);
    }
}
