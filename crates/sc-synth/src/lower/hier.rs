//! Instances: of a module (`inst`) and of a library cell (a fixed cell).
//!
//! A module is lowered after the modules it instantiates, so an instance finds the ports of
//! its callee. An instance takes one literal per input bit of the callee, port by port, and
//! gives one literal per output bit. A library module is a cell of the loaded library: the
//! instance is a fixed cell whose pins are named by their index in the master. A library port
//! `p` of one bit is the pin `p`, or `p[0]` when the cell has no pin `p`; a port of `w` bits is
//! the pins `p[0]` to `p[w-1]`, bit `k` on `p[k]` (the rule of the black boxes of
//! `craft_frontend`).

use craft_api::diag::{Code, Diagnostic};
use craft_bit::Lit;
use craft_db::library::Master;
use craft_word::{OpId, OpKind, StrId, ValueId, WModuleId};

use crate::codes::{SYN0106, SYN0108, SYN0111};

use super::{Lowerer, ModState, R};

impl Lowerer<'_> {
    /// The literals of each result of an `inst` op.
    pub(crate) fn lower_inst(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Vec<Lit>>> {
        let [callee, name] = self.word.op_attr(op);
        let callee = WModuleId::new(callee);
        let name = self.word.str(StrId::new(name)).to_owned();
        if self.word.is_library(callee) {
            return self.lower_cell(md, op, callee, &name);
        }
        let widths: Vec<usize> = self
            .word
            .op_results(op)
            .map(|r| self.word.value_width(ValueId::new(r)) as usize)
            .collect();
        let callee_name = self.word.module_name(callee);
        if self.tri_modules.contains(&callee) {
            return Err(Diagnostic::new(
                SYN0106,
                format!(
                    "module {}: instance {name:?} instantiates {callee_name:?}, which has a tri-state port",
                    self.word.module_name(md.w)
                ),
            ));
        }
        let callee_bit = match self.bmods.get(&callee) {
            Some(b) if !self.bad_modules.contains(&callee) => *b,
            // The callee failed and has been reported; its instance gets zeros.
            _ => return Ok(widths.iter().map(|w| vec![Lit::FALSE; *w]).collect()),
        };
        let mut inputs = Vec::new();
        for a in self.word.op_args(op) {
            inputs.extend(self.operand(md, a)?);
        }
        let (inst, outs) = self.bit.inst(md.b, callee_bit, &name, &inputs)?;
        md.wires.insts.insert(op, inst);
        let mut at = 0;
        let mut results = Vec::with_capacity(widths.len());
        for w in widths {
            results.push(outs[at..at + w].to_vec());
            at += w;
        }
        Ok(results)
    }

    /// The pin indices in `master` of the bits of the library port `port`, bit 0 first, or
    /// why there are none.
    fn cell_pins(&self, master: &Master, port: OpId) -> Result<Vec<u16>, (Code, String)> {
        let pname = self.word.str(StrId::new(self.word.op_attr(port)[0]));
        let width = self
            .word
            .value_width(ValueId::new(self.word.op_results(port).start));
        let pin = |name: &str| {
            master
                .pins
                .iter()
                .position(|p| p.name == name)
                .and_then(|i| u16::try_from(i).ok())
        };
        if width == 1 {
            let bit = format!("{pname}[0]");
            return pin(pname)
                .or_else(|| pin(&bit))
                .map(|k| vec![k])
                .ok_or_else(|| (SYN0111, format!("the cell has no pin {pname:?} or {bit:?}")));
        }
        (0..width)
            .map(|k| {
                let name = craft_core::names::bus_bit_name(pname, k);
                pin(&name).ok_or_else(|| (SYN0111, format!("the cell has no pin {name:?}")))
            })
            .collect()
    }

    /// An instance of a library module: a fixed cell.
    fn lower_cell(
        &mut self,
        md: &mut ModState,
        op: OpId,
        callee: WModuleId,
        name: &str,
    ) -> R<Vec<Vec<Lit>>> {
        let dp = self.word.op_dp_region(op);
        let cell_name = self.word.module_name(callee).to_owned();
        let bad = |code, what: String| {
            Diagnostic::new(
                code,
                format!("instance {name:?} of library cell {cell_name:?}: {what}"),
            )
        };
        let Some(cell) = self.libs.cell(&cell_name) else {
            return Err(bad(
                SYN0108,
                "the loaded library set has no such cell".to_owned(),
            ));
        };
        let master = self.libs.master(cell);
        let mut in_pins = Vec::new();
        let mut out_pins = Vec::new();
        for port in &self.ops_by_module[callee.index()] {
            let list = match self.word.op_kind(*port) {
                OpKind::Input => &mut in_pins,
                OpKind::Output => &mut out_pins,
                _ => continue,
            };
            list.push(
                self.cell_pins(master, *port)
                    .map_err(|(code, what)| bad(code, what))?,
            );
        }
        let args = self.word.op_args(op);
        let mut inputs = Vec::with_capacity(in_pins.len());
        for (pins, arg) in in_pins.iter().zip(args) {
            let lits = self.operand(md, arg)?;
            inputs.extend(pins.iter().copied().zip(lits));
        }
        let flat: Vec<u16> = out_pins.iter().flatten().copied().collect();
        let (id, outs) = self.bit.fixed_cell(md.b, cell, name, &inputs, &flat, dp)?;
        md.wires.cells.insert(op, id);
        let mut at = 0;
        let mut results = Vec::with_capacity(out_pins.len());
        for pins in &out_pins {
            results.push(outs[at..at + pins.len()].to_vec());
            at += pins.len();
        }
        Ok(results)
    }
}
