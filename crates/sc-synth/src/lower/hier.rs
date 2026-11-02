//! Instances: of a module (`inst`) and of a library cell (a fixed cell).
//!
//! A module is lowered after the modules it instantiates, so an instance finds the ports of
//! its callee. An instance takes one literal per input bit of the callee, port by port, and
//! gives one literal per output bit. A library module is a cell of the loaded library: the
//! instance is a fixed cell whose pins are named by their index in the master.

use sc_api::diag::{Code, Diagnostic};
use sc_bit::Lit;
use sc_db::library::Master;
use sc_word::{OpId, OpKind, StrId, ValueId, WModuleId};

use crate::codes::{SYN0106, SYN0108, SYN0111, SYN0112};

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
        let (_, outs) = self.bit.inst(md.b, callee_bit, &name, &inputs)?;
        let mut at = 0;
        let mut results = Vec::with_capacity(widths.len());
        for w in widths {
            results.push(outs[at..at + w].to_vec());
            at += w;
        }
        Ok(results)
    }

    /// The pin index in `master` of the library port `port`, or why there is none.
    fn cell_pin(&self, master: &Master, port: OpId) -> Result<u16, (Code, String)> {
        let pname = self.word.str(StrId::new(self.word.op_attr(port)[0]));
        let results = self.word.op_results(port);
        let one_bit = results.len() == 1 && self.word.value_width(ValueId::new(results.start)) == 1;
        if !one_bit {
            return Err((SYN0112, format!("the port {pname:?} is not one bit wide")));
        }
        master
            .pins
            .iter()
            .position(|p| p.name == pname)
            .and_then(|i| u16::try_from(i).ok())
            .ok_or_else(|| (SYN0111, format!("the cell has no pin {pname:?}")))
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
                self.cell_pin(master, *port)
                    .map_err(|(code, what)| bad(code, what))?,
            );
        }
        let args = self.word.op_args(op);
        let mut inputs = Vec::with_capacity(in_pins.len());
        for (pin, arg) in in_pins.iter().zip(args) {
            inputs.push((*pin, self.operand(md, arg)?[0]));
        }
        let (_, outs) = self
            .bit
            .fixed_cell(md.b, cell, name, &inputs, &out_pins, dp)?;
        Ok(outs.into_iter().map(|l| vec![l]).collect())
    }
}
