//! Selects: `mux` and `onehot_mux`.

use sc_bit::Lit;
use sc_word::{OpId, ValueId};

use super::logic::Gate;
use super::{Lowerer, ModState, R};

impl Lowerer<'_> {
    /// `mux`, per bit `(s & t) | (!s & f)`.
    pub(crate) fn lower_mux(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let s = self.operand(md, args[0])?[0];
        let t = self.operand(md, args[1])?;
        let f = self.operand(md, args[2])?;
        // A bit that one arm leaves open takes the other arm: the don't care may be either value.
        let (dt, df) = (md.dc.get(&args[1]), md.dc.get(&args[2]));
        let open = |m: Option<&Vec<bool>>, k: usize| m.is_some_and(|m| m[k]);
        let mut out = Vec::with_capacity(t.len());
        let mut both = vec![false; t.len()];
        for k in 0..t.len() {
            out.push(match (open(dt, k), open(df, k)) {
                (true, true) => {
                    both[k] = true;
                    Lit::FALSE
                }
                (true, false) => {
                    md.dc_arm_bits += 1;
                    f[k]
                }
                (false, true) => {
                    md.dc_arm_bits += 1;
                    t[k]
                }
                (false, false) => self.mux(md.b, s, t[k], f[k], dp)?,
            });
        }
        if both.iter().any(|b| *b) {
            let res = ValueId::new(self.word.op_results(op).start);
            md.dc.insert(res, both);
        }
        Ok(out)
    }

    /// `onehot_mux` in AND-OR form: bit `k` is the OR over `i` of `sel[i] & d_i[k]`, as a
    /// balanced tree. A select that is not one-hot is a don't-care, and this is the value it
    /// takes (`word-ir.mdx`).
    pub(crate) fn lower_onehot(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let sel = self.operand(md, args[0])?;
        let mut data = Vec::with_capacity(args.len() - 1);
        for d in &args[1..] {
            data.push(self.operand(md, *d)?);
        }
        let width = data[0].len();
        let mut out = Vec::with_capacity(width);
        let mut terms = Vec::with_capacity(data.len());
        for k in 0..width {
            terms.clear();
            for (i, d) in data.iter().enumerate() {
                terms.push(self.and(md.b, sel[i], d[k], dp)?);
            }
            out.push(self.tree(Gate::Or, md.b, &terms, dp)?);
        }
        Ok(out)
    }
}
