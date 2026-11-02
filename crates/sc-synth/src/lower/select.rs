//! Selects: `mux` and `onehot_mux`.

use sc_bit::Lit;
use sc_word::OpId;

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
        let mut out = Vec::with_capacity(t.len());
        for k in 0..t.len() {
            out.push(self.mux(md.b, s, t[k], f[k], dp)?);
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
