//! State: `reg`, `latch` and `clock_gate`.
//!
//! Each bit of a register, latch or clock gate is one named element. The name is the declared
//! name of the bit (`craft_word::bit_names`), so bit 1 of a register that holds `q[7:4]` is
//! `q[5]`. The data input of a register or latch is set last (`set_data`), after every other
//! op of the module is lowered, so a register can read its own output.

use craft_bit::{DffSpec, Lit, SeqId, SetReset};
use craft_word::codes::{WRD0109, WRD0121};
use craft_word::{OpId, ResetKind, StrId, ValueId, bit_names};

use craft_api::diag::Diagnostic;

use super::{Lowerer, ModState, R};

/// A control of a register that the lowering puts into the data of its flop: `rst ? value : d`,
/// the synchronous reset to a value that is not a constant (no flop carries a value).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fold {
    /// The reset.
    pub(crate) rst: Lit,
    /// The value the register takes while it is active.
    pub(crate) value: Lit,
}

/// A data input that is set after the other ops of the module are lowered.
pub(crate) struct Late {
    /// The element.
    pub(crate) seq: SeqId,
    /// The Word value that feeds it.
    pub(crate) value: ValueId,
    /// The bit of that value.
    pub(crate) bit: usize,
    /// The reset that goes into the data, if any.
    pub(crate) fold: Option<Fold>,
    /// The datapath region of the register.
    pub(crate) dp: Option<craft_core::id::DpRegionId>,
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
    /// control, enable, as the Word IR register does. The lowering keeps every control on the
    /// flop, whatever the library: the enable, the asynchronous control of a constant reset value
    /// (a clear for a 0 bit, a preset for a 1 bit) and a synchronous reset to a constant (a reset
    /// for a 0 bit, a set for a 1 bit, so the bits of one register may differ). A synchronous
    /// reset under the enable (`rst sync_en`) is the synchronous control `rst & en`, which is
    /// exact because the flop takes the control first; that AND is built only when a bit needs
    /// it. The choice of which controls stay on the flop belongs to the pass `legalize_dff`.
    ///
    /// A synchronous reset to a value that is not a constant goes into the data, as no flop
    /// carries a value: `rst ? rv : d`. When it wins over the enable (`rst sync`) the enable of the
    /// flop is `en | rst`, built once for the register.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of reset")]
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
        let keep = self.word.op_keep(op);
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
        // `en | rst` and `rst & en`, built when a bit needs them.
        let mut opened: Option<Lit> = None;
        let mut gated: Option<Lit> = None;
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
                match (kind, sr) {
                    (ResetKind::Async, Some(sr)) => spec.async_ctrl = Some((*rst, sr)),
                    (ResetKind::Async, None) => {
                        return Err(Diagnostic::new(
                            WRD0109,
                            format!("{op}: an asynchronous reset value must be constant"),
                        ));
                    }
                    (ResetKind::Sync, Some(sr)) => spec.sync_ctrl = Some((*rst, sr)),
                    (ResetKind::Sync, None) => {
                        if let Some(e) = en {
                            let o = match opened {
                                Some(o) => o,
                                None => self.or(md.b, e, *rst, dp)?,
                            };
                            opened = Some(o);
                            spec.en = Some(o);
                        }
                        fold = Some(Fold {
                            rst: *rst,
                            value: v,
                        });
                    }
                    (ResetKind::SyncEn, Some(sr)) => {
                        let g = match (gated, en) {
                            (Some(g), _) => g,
                            (None, Some(e)) => self.and(md.b, *rst, e, dp)?,
                            (None, None) => *rst,
                        };
                        gated = Some(g);
                        spec.sync_ctrl = Some((g, sr));
                    }
                    (ResetKind::SyncEn, None) => {
                        fold = Some(Fold {
                            rst: *rst,
                            value: v,
                        });
                    }
                }
            }
            let (seq, q) = self.bit.dff(md.b, spec, name, dp)?;
            if keep {
                self.bit.set_seq_keep(seq, true);
            }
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
        let keep = self.word.op_keep(op);
        let en = self.operand(md, args[0])?[0];
        let mut out = Vec::with_capacity(width as usize);
        for (k, name) in names.iter().enumerate() {
            let (seq, q) = self.bit.latch(md.b, en, Lit::FALSE, name, dp)?;
            if keep {
                self.bit.set_seq_keep(seq, true);
            }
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
                if let Some(f) = l.fold {
                    d = self.mux(md.b, f.rst, f.value, d, l.dp)?;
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
