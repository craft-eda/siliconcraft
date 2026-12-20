//! Tri-state drivers and output ports.
//!
//! A `tristate` has the Bit IR value of its data. Its enable is kept next to each bit
//! (`ModState::tri`), through `concat`, until an output port takes the bit: that bit becomes a
//! tri-state port node bound to the smallest usable cell with a three-state output. A
//! `tristate` that feeds any other op, or nothing, is `SYN0105`. An output port with no
//! tri-state bit is an ordinary port.

use sc_api::diag::Diagnostic;
use sc_bit::Lit;
use sc_word::{OpId, StrId, ValueId};

use crate::codes::{SYN0103, SYN0105};

use super::{Lowerer, ModState, R, TriBit};

impl Lowerer<'_> {
    /// A `tristate`: the data, with the enable noted on every bit.
    pub(crate) fn lower_tristate(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let args = self.word.op_args(op);
        let en = self.operand(md, args[0])?[0];
        let data = self.operand(md, args[1])?;
        let result = ValueId::new(self.word.op_results(op).start);
        md.tri.insert(
            result,
            data.iter()
                .map(|_| Some(TriBit { en, src: result }))
                .collect(),
        );
        md.tri_ops.push((op, result));
        Ok(data)
    }

    /// The tri-state bits of a `concat`: those of its operands, in the order of its bits.
    pub(crate) fn concat_tri(&mut self, md: &mut ModState, op: OpId) {
        let args = self.word.op_args(op);
        if !args.iter().any(|a| md.tri.contains_key(a)) {
            return;
        }
        let mut bits = Vec::new();
        for a in args.iter().rev() {
            match md.tri.get(a) {
                Some(t) => bits.extend(t.iter().copied()),
                None => bits.extend(std::iter::repeat_n(
                    None,
                    self.word.value_width(*a) as usize,
                )),
            }
        }
        md.tri
            .insert(ValueId::new(self.word.op_results(op).start), bits);
    }

    /// Reports each tri-state value that an op other than `concat` or an output reads.
    pub(crate) fn check_tri_operands(&mut self, md: &mut ModState, op: OpId) {
        for a in self.word.op_args(op) {
            let Some(bits) = md.tri.get(&a) else {
                continue;
            };
            let srcs: Vec<ValueId> = bits.iter().flatten().map(|t| t.src).collect();
            for src in srcs {
                if md.tri_reported.insert(src) {
                    let d = Diagnostic::new(
                        SYN0105,
                        format!(
                            "module {}: the tri-state driver {} feeds {} {op}, not an output port",
                            self.word.module_name(md.w),
                            self.word.value_op(src),
                            self.word.op_kind(op).name(),
                        ),
                    );
                    self.error(d);
                }
            }
        }
    }

    /// An `output` op: one port bit per bit of its value.
    pub(crate) fn lower_output(&mut self, md: &mut ModState, op: OpId) {
        let name = self
            .word
            .str(StrId::new(self.word.op_attr(op)[0]))
            .to_owned();
        let value = self.word.op_args(op)[0];
        let result: R<()> = (|| {
            let lits = self.operand(md, value)?;
            let tri = md.tri.get(&value).cloned();
            for (k, lit) in lits.iter().enumerate() {
                let bit = u32::try_from(k).unwrap_or(u32::MAX);
                match tri.as_ref().and_then(|t| t[k]) {
                    Some(t) => {
                        md.tri_used.insert(t.src);
                        md.has_tri = true;
                        let Some(cell) =
                            self.lib.and_then(|l| l.tristates().first()).map(|c| c.cell)
                        else {
                            return Err(Diagnostic::new(
                                SYN0103,
                                format!(
                                    "module {}: port {name:?} is driven by a tri-state driver, and no usable cell has a three-state output",
                                    self.word.module_name(md.w)
                                ),
                            ));
                        };
                        self.bit
                            .add_tri_output(md.b, &name, bit, t.en, *lit, cell)?;
                    }
                    None => {
                        self.bit.add_output(md.b, &name, bit, *lit)?;
                    }
                }
            }
            if self.word.port_is_vector(op) && lits.len() == 1 {
                self.mark_last_port();
            }
            Ok(())
        })();
        if let Err(d) = result {
            self.error(d);
        }
    }

    /// Reports each tri-state driver that reaches no port and no op.
    pub(crate) fn check_tri_unused(&mut self, md: &mut ModState) {
        let ops = std::mem::take(&mut md.tri_ops);
        for (op, value) in ops {
            if !md.tri_used.contains(&value) && md.tri_reported.insert(value) {
                let d = Diagnostic::new(
                    SYN0105,
                    format!(
                        "module {}: the tri-state driver {op} does not drive an output port",
                        self.word.module_name(md.w)
                    ),
                );
                self.error(d);
            }
        }
    }
}
