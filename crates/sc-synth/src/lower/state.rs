//! State: `reg`, `latch` and `clock_gate`.
//!
//! Each bit of a register, latch or clock gate is one named element. The name is the declared
//! name of the bit (`sc_word::bit_names`), so bit 1 of a register that holds `q[7:4]` is
//! `q[5]`. The data input of a register or latch is set last (`set_data`), after every other
//! op of the module is lowered, so a register can read its own output.

use sc_bit::{DffSpec, Lit, SeqId, SetReset};
use sc_word::codes::{WRD0109, WRD0121};
use sc_word::{OpId, ResetKind, StrId, ValueId, bit_names};

use sc_api::diag::Diagnostic;

use super::{Lowerer, ModState, R};

/// A data input that is set after the other ops of the module are lowered.
pub(crate) struct Late {
    /// The element.
    pub(crate) seq: SeqId,
    /// The Word value that feeds it.
    pub(crate) value: ValueId,
    /// The bit of that value.
    pub(crate) bit: usize,
    /// A synchronous reset to a value that is not constant: `(reset, value)`. The data input
    /// is then `reset ? value : d`.
    pub(crate) fold: Option<(Lit, Lit)>,
    /// The datapath region of the register.
    pub(crate) dp: Option<sc_core::id::DpRegionId>,
}

impl Lowerer<'_> {
    /// The name of each bit of the sequential op `op` of `width` bits.
    fn element_names(&self, op: OpId, width: u32) -> R<Vec<String>> {
        let name = self.word.str(StrId::new(self.word.op_attr(op)[1]));
        bit_names(name, width).ok_or_else(|| {
            Diagnostic::new(
                WRD0121,
                format!("{op}: the name {name:?} does not name the {width} bits of the element"),
            )
        })
    }

    /// A `reg`: one `dff` per bit.
    ///
    /// The Bit IR flop takes its controls in the order asynchronous control, synchronous
    /// control, enable, as the Word IR register does. A synchronous reset to a constant is the
    /// synchronous control of the flop. A synchronous reset to a value that is not constant
    /// becomes a multiplexer in front of `d`, and the enable becomes `en | rst`, because the
    /// reset wins over the enable. A reset under the enable (`rst sync_en`) acts only while the
    /// enable is 1: to a constant it is the synchronous control `rst & en`, which is exact
    /// because the flop takes the control first, and to a value that is not constant it is a
    /// multiplexer in front of `d` and the enable stays.
    pub(crate) fn lower_reg(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let Some(shape) = self.word.reg_shape(op) else {
            return Err(Diagnostic::new(
                WRD0109,
                format!("{op}: the register flags are not valid"),
            ));
        };
        let width = self
            .word
            .value_width(ValueId::new(self.word.op_results(op).start));
        let names = self.element_names(op, width)?;
        let clk = self.operand(md, args[0])?[0];
        let mut i = 2;
        let en = if shape.enable {
            i += 1;
            Some(self.operand(md, args[i - 1])?[0])
        } else {
            None
        };
        let reset = match shape.reset {
            Some(kind) => {
                let rst = self.operand(md, args[i])?[0];
                Some((kind, rst, self.operand(md, args[i + 1])?))
            }
            None => None,
        };
        // The control of a reset under the enable: the reset while the enable is 1.
        let gated = match (&reset, en) {
            (Some((ResetKind::SyncEn, rst, _)), Some(e)) => Some(self.and(md.b, *rst, e, dp)?),
            _ => None,
        };
        let mut out = Vec::with_capacity(width as usize);
        for (k, name) in names.iter().enumerate() {
            let mut spec = DffSpec {
                clk,
                d: Lit::FALSE,
                en,
                async_ctrl: None,
                sync_ctrl: None,
            };
            let mut fold = None;
            if let Some((kind, rst, val)) = &reset {
                let v = val[k];
                let sr = if v == Lit::TRUE {
                    Some(SetReset::Set)
                } else if v == Lit::FALSE {
                    Some(SetReset::Reset)
                } else {
                    None
                };
                match (sr, kind) {
                    (Some(sr), ResetKind::Async) => spec.async_ctrl = Some((*rst, sr)),
                    (Some(sr), ResetKind::Sync) => spec.sync_ctrl = Some((*rst, sr)),
                    (Some(sr), ResetKind::SyncEn) => {
                        spec.sync_ctrl = gated.map(|g| (g, sr));
                    }
                    (None, ResetKind::Async) => {
                        return Err(Diagnostic::new(
                            WRD0109,
                            format!("{op}: an asynchronous reset value must be constant"),
                        ));
                    }
                    (None, ResetKind::Sync) => {
                        spec.en = match en {
                            Some(e) => Some(self.or(md.b, e, *rst, dp)?),
                            None => None,
                        };
                        fold = Some((*rst, v));
                    }
                    (None, ResetKind::SyncEn) => fold = Some((*rst, v)),
                }
            }
            let (seq, q) = self.bit.dff(md.b, spec, name, dp)?;
            md.late.push(Late {
                seq,
                value: args[1],
                bit: k,
                fold,
                dp,
            });
            out.push(q);
        }
        Ok(out)
    }

    /// A `latch`: one `latch` per bit, transparent while the enable is 1.
    pub(crate) fn lower_latch(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let width = self
            .word
            .value_width(ValueId::new(self.word.op_results(op).start));
        let names = self.element_names(op, width)?;
        let en = self.operand(md, args[0])?[0];
        let mut out = Vec::with_capacity(width as usize);
        for (k, name) in names.iter().enumerate() {
            let (seq, q) = self.bit.latch(md.b, en, Lit::FALSE, name, dp)?;
            md.late.push(Late {
                seq,
                value: args[1],
                bit: k,
                fold: None,
                dp,
            });
            out.push(q);
        }
        Ok(out)
    }

    /// A `clock_gate`: one `clock_gate` element.
    pub(crate) fn lower_clock_gate(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let names = self.element_names(op, 1)?;
        let clk = self.operand(md, args[0])?[0];
        let en = self.operand(md, args[1])?[0];
        let te = self.operand(md, args[2])?[0];
        let (_, q) = self.bit.clock_gate(md.b, clk, en, te, &names[0], dp)?;
        Ok(vec![q])
    }

    /// Sets the data input of every register and latch of the module.
    pub(crate) fn set_data(&mut self, md: &mut ModState) {
        let late = std::mem::take(&mut md.late);
        for l in late {
            let step = (|| -> R<()> {
                let mut d = self.operand(md, l.value)?[l.bit];
                if let Some((rst, val)) = l.fold {
                    d = self.mux(md.b, rst, val, d, l.dp)?;
                }
                self.bit.set_seq_data(l.seq, d)
            })();
            if let Err(e) = step {
                self.diags.push(e);
                self.failed = true;
            }
        }
    }
}
