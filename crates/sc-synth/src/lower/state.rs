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

/// A control of a register that the lowering puts into the data of its flop.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fold {
    /// `rst ? value : d`.
    Reset(Lit, Lit),
    /// `en ? d : q`.
    Hold(Lit),
}

/// A data input that is set after the other ops of the module are lowered.
pub(crate) struct Late {
    /// The element.
    pub(crate) seq: SeqId,
    /// The Word value that feeds it.
    pub(crate) value: ValueId,
    /// The bit of that value.
    pub(crate) bit: usize,
    /// The controls that go into the data, innermost first.
    pub(crate) folds: Vec<Fold>,
    /// The output of the element, for a hold.
    pub(crate) q: Lit,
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
    /// control, enable, as the Word IR register does. A control stays a control of the flop
    /// when a usable flop of the library can carry it (`Carriers`, from `map::seq::carriers`):
    /// the enable of a bit when a flop has an enable pin and the asynchronous control of that bit
    /// (a clear for a 0 bit, a preset for a 1 bit),
    /// a synchronous reset bit to a constant when a flop has a synchronous control of its kind
    /// (reset for a 0 bit, set for a 1 bit, so the bits of one register may use different flops).
    /// Any other control goes into the data, exactly: an enable is `en ? d : q`; a synchronous
    /// reset that wins over the enable is `rst ? rv : d` outside the enable, with `en | rst` as
    /// the enable when the enable stays; a reset under the enable (`rst sync_en`) is `rst ? rv
    /// : d` inside it. A reset under the enable that stays is the synchronous control
    /// `rst & en`, which is exact because the flop takes the control first; that AND is built
    /// only when a bit needs it.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per kind of reset and whether a flop carries it"
    )]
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
        // The asynchronous controls a flop needs, and whether one with an enable pin has them.
        // `en | rst` and `rst & en`, built when a bit needs them.
        let mut opened: Option<Lit> = None;
        let mut gated: Option<Lit> = None;
        let mut out = Vec::with_capacity(width as usize);
        for (k, name) in names.iter().enumerate() {
            // The asynchronous control of this bit, and whether a flop with an enable pin has
            // it: a clear for a 0 bit, a preset for a 1 bit.
            let (clear, preset) = match &reset {
                Some((ResetKind::Async, _, val)) => (val[k] == Lit::FALSE, val[k] == Lit::TRUE),
                _ => (false, false),
            };
            let keep_en = en.filter(|_| self.carriers.enable(clear, preset));
            let hold = en.filter(|_| keep_en.is_none()).map(Fold::Hold);
            let mut spec = DffSpec {
                clk,
                d: Lit::FALSE,
                en: keep_en,
                async_ctrl: None,
                sync_ctrl: None,
            };
            let mut folds: Vec<Fold> = Vec::new();
            match &reset {
                None => folds.extend(hold),
                Some((kind, rst, val)) => {
                    let v = val[k];
                    let sr = if v == Lit::TRUE {
                        Some(SetReset::Set)
                    } else if v == Lit::FALSE {
                        Some(SetReset::Reset)
                    } else {
                        None
                    };
                    let carried = sr.filter(|s| self.carriers.sync(*s == SetReset::Set));
                    match (kind, sr, carried) {
                        (ResetKind::Async, Some(sr), _) => {
                            spec.async_ctrl = Some((*rst, sr));
                            folds.extend(hold);
                        }
                        (ResetKind::Async, None, _) => {
                            return Err(Diagnostic::new(
                                WRD0109,
                                format!("{op}: an asynchronous reset value must be constant"),
                            ));
                        }
                        (ResetKind::Sync, _, Some(sr)) => {
                            spec.sync_ctrl = Some((*rst, sr));
                            folds.extend(hold);
                        }
                        (ResetKind::Sync, _, None) => {
                            if let Some(e) = keep_en {
                                let o = match opened {
                                    Some(o) => o,
                                    None => self.or(md.b, e, *rst, dp)?,
                                };
                                opened = Some(o);
                                spec.en = Some(o);
                            }
                            folds.extend(hold);
                            folds.push(Fold::Reset(*rst, v));
                        }
                        (ResetKind::SyncEn, _, Some(sr)) => {
                            let g = match (gated, en) {
                                (Some(g), _) => g,
                                (None, Some(e)) => self.and(md.b, *rst, e, dp)?,
                                (None, None) => *rst,
                            };
                            gated = Some(g);
                            spec.sync_ctrl = Some((g, sr));
                            folds.extend(hold);
                        }
                        (ResetKind::SyncEn, _, None) => {
                            folds.push(Fold::Reset(*rst, v));
                            folds.extend(hold);
                        }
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
                folds,
                q,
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
                folds: Vec::new(),
                q,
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
                for f in &l.folds {
                    d = match *f {
                        Fold::Reset(rst, val) => self.mux(md.b, rst, val, d, l.dp)?,
                        Fold::Hold(en) => self.mux(md.b, en, d, l.q, l.dp)?,
                    };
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
