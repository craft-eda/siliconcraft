import Lean

/-- The simp set of the definitions of the ops: `simp only [sc_ops]` unfolds every op of the Word
IR to the `BitVec` term that it stands for, which is what `bv_decide` reads. -/
register_simp_attr sc_ops
