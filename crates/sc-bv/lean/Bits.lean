import Ops

/-!
# Rules of `build.rs`: `mk_not`, `mk_and`, `mk_or`, `mk_xor`

A theorem has the name of the rule in the code. The loop of the code over `(x, y)` and `(y, x)` is
the pair of conclusions `p &&& q = r ∧ q &&& p = r`, and a choice of the code between operands is a
disjunction in a hypothesis.
-/

namespace ScBv

variable {w v : Nat}

/-- Compares bit by bit, and decides the truth table of each bit. -/
macro "bits" : tactic => `(tactic| (
  ext i hi
  simp only [BitVec.getElem_and, BitVec.getElem_or, BitVec.getElem_xor, BitVec.getElem_not,
    BitVec.getElem_zero, BitVec.getElem_allOnes]
  grind))

/-! ## `ordered`: the operands of a commutative operator in one order -/

theorem ordered_and (x y : BitVec w) : x &&& y = y &&& x := BitVec.and_comm x y
theorem ordered_xor (x y : BitVec w) : x ^^^ y = y ^^^ x := BitVec.xor_comm x y
theorem ordered_add (x y : BitVec w) : x + y = y + x := BitVec.add_comm x y
theorem ordered_mul (x y : BitVec w) : x * y = y * x := BitVec.mul_comm x y
theorem ordered_eq (x y : BitVec w) : eq x y = eq y x :=
  bit_ext (by rw [eq_one, eq_one]; exact eq_comm)

/-! ## `mk`: operators written with the others -/

/-- The code writes the 1 first. -/
theorem BV_NEG_ELIM (x : BitVec w) : -x = 1#w + ~~~x := by
  rw [BitVec.neg_eq_not_add, BitVec.add_comm]
theorem BV_SUB_ELIM (x y : BitVec w) : x - y = x + -y := BitVec.sub_eq_add_neg x y
theorem BV_ULE_ELIM (x y : BitVec w) : ule x y = ~~~ult y x := by
  unfold ule ult; cases y.ult x <;> decide
theorem BV_SLE_ELIM (x y : BitVec w) : sle x y = ~~~slt y x := by
  unfold sle slt; cases sltB y x <;> decide
theorem BV_OR_ELIM (x y : BitVec w) : x ||| y = ~~~(~~~x &&& ~~~y) := by bits

/-! ## `mk_not` -/

theorem BV_NOT_BV_NOT (x : BitVec w) : ~~~(~~~x) = x := BitVec.not_not
/-- `c` has the value 1. -/
theorem BV_NOT_BV_NEG (c y : BitVec w) (h : c = 1#w) : ~~~(c + y) = -c + ~~~y := by
  subst h
  rw [BitVec.not_eq_neg_add, BitVec.not_eq_neg_add]
  grind

/-! ## `mk_and` -/

theorem BV_AND_IDEM1 (x : BitVec w) : x &&& x = x := BitVec.and_self
theorem BV_AND_SPECIAL_CONST_ZERO (y : BitVec w) : 0#w &&& y = 0#w := BitVec.zero_and
theorem BV_AND_SPECIAL_CONST_ONES (y : BitVec w) : BitVec.allOnes w &&& y = y :=
  BitVec.allOnes_and
theorem BV_AND_CONST (c d z : BitVec w) : c &&& (d &&& z) = (c &&& d) &&& z :=
  (BitVec.and_assoc c d z).symm

/-- `p = p0 & p1` and `q = q0 & q1`: an operand of `q` that is one of `p` is dropped. -/
theorem BV_AND_IDEM2 (p0 p1 q0 q1 : BitVec w) :
    (p0 = q0 ∨ p1 = q0 → (p0 &&& p1) &&& (q0 &&& q1) = (p0 &&& p1) &&& q1 ∧
      (q0 &&& q1) &&& (p0 &&& p1) = (p0 &&& p1) &&& q1) ∧
    (p0 = q1 ∨ p1 = q1 → (p0 &&& p1) &&& (q0 &&& q1) = (p0 &&& p1) &&& q0 ∧
      (q0 &&& q1) &&& (p0 &&& p1) = (p0 &&& p1) &&& q0) := by
  refine ⟨?_, ?_⟩ <;> rintro (rfl | rfl) <;> constructor <;> bits

theorem BV_AND_IDEM3 (p q0 q1 : BitVec w) (h : q0 = p ∨ q1 = p) :
    p &&& (q0 &&& q1) = q0 &&& q1 ∧ (q0 &&& q1) &&& p = q0 &&& q1 := by
  rcases h with rfl | rfl <;> constructor <;> bits

theorem BV_AND_CONTRA1 (x y : BitVec w) (h : Compl x y) : x &&& y = 0#w := by
  rw [h.eq]; bits

theorem BV_AND_CONTRA2 (x0 x1 y0 y1 : BitVec w)
    (h : Compl x0 y0 ∨ Compl x0 y1 ∨ Compl x1 y0 ∨ Compl x1 y1) :
    (x0 &&& x1) &&& (y0 &&& y1) = 0#w := by
  rcases h with h | h | h | h <;> rw [h.eq] <;> bits

theorem BV_AND_CONTRA3 (p q0 q1 : BitVec w) (h : Compl q0 p ∨ Compl q1 p) :
    p &&& (q0 &&& q1) = 0#w ∧ (q0 &&& q1) &&& p = 0#w := by
  rcases h with h | h <;> rw [h.eq] <;> constructor <;> bits

/-- `~(m0 & m1) & ~(n0 & n1)`, for each of the four ways of a common and a complemented operand. -/
theorem BV_AND_RESOL1 (m0 m1 n0 n1 : BitVec w) :
    (m0 = n0 ∧ Compl m1 n1 → ~~~(m0 &&& m1) &&& ~~~(n0 &&& n1) = ~~~m0) ∧
    (m0 = n1 ∧ Compl m1 n0 → ~~~(m0 &&& m1) &&& ~~~(n0 &&& n1) = ~~~m0) ∧
    (m1 = n0 ∧ Compl m0 n1 → ~~~(m0 &&& m1) &&& ~~~(n0 &&& n1) = ~~~m1) ∧
    (m1 = n1 ∧ Compl m0 n0 → ~~~(m0 &&& m1) &&& ~~~(n0 &&& n1) = ~~~m1) := by
  refine ⟨?_, ?_, ?_, ?_⟩ <;> rintro ⟨rfl, h⟩ <;> rw [h.eq] <;> bits

/-- `q = ~(u & v)` is the or of `~u` and `~v`. -/
theorem BV_AND_SUBSUM1 (p0 p1 u v : BitVec w)
    (h : Compl p0 u ∨ Compl p0 v ∨ Compl p1 u ∨ Compl p1 v) :
    (p0 &&& p1) &&& ~~~(u &&& v) = p0 &&& p1 ∧ ~~~(u &&& v) &&& (p0 &&& p1) = p0 &&& p1 := by
  rcases h with h | h | h | h <;> rw [h.eq] <;> constructor <;> bits

theorem BV_AND_SUBSUM2 (p u v : BitVec w) (h : Compl p u ∨ Compl p v) :
    p &&& ~~~(u &&& v) = p ∧ ~~~(u &&& v) &&& p = p := by
  rcases h with h | h <;> rw [h.eq] <;> constructor <;> bits

theorem BV_AND_NOT_AND1 (p0 p1 n0 n1 : BitVec w) :
    (p0 = n0 ∨ p1 = n0 → (p0 &&& p1) &&& ~~~(n0 &&& n1) = (p0 &&& p1) &&& ~~~n1 ∧
      ~~~(n0 &&& n1) &&& (p0 &&& p1) = (p0 &&& p1) &&& ~~~n1) ∧
    (p0 = n1 ∨ p1 = n1 → (p0 &&& p1) &&& ~~~(n0 &&& n1) = (p0 &&& p1) &&& ~~~n0 ∧
      ~~~(n0 &&& n1) &&& (p0 &&& p1) = (p0 &&& p1) &&& ~~~n0) := by
  refine ⟨?_, ?_⟩ <;> rintro (rfl | rfl) <;> constructor <;> bits

theorem BV_AND_NOT_AND2 (p n0 n1 : BitVec w) :
    (p = n0 → p &&& ~~~(n0 &&& n1) = p &&& ~~~n1 ∧ ~~~(n0 &&& n1) &&& p = p &&& ~~~n1) ∧
    (p = n1 → p &&& ~~~(n0 &&& n1) = p &&& ~~~n0 ∧ ~~~(n0 &&& n1) &&& p = p &&& ~~~n0) := by
  refine ⟨?_, ?_⟩ <;> rintro rfl <;> constructor <;> bits

/-- `p = ph ++ pl` with a value `ph`, and `q = qh ++ ql` with a value `ql`. -/
theorem BV_AND_CONCAT (ph qh : BitVec v) (pl ql : BitVec w) :
    (ph = 0#v ∧ ql = 0#w → (ph ++ pl) &&& (qh ++ ql) = 0#(v + w) ∧
      (qh ++ ql) &&& (ph ++ pl) = 0#(v + w)) ∧
    (ph = 0#v ∧ ql = BitVec.allOnes w → (ph ++ pl) &&& (qh ++ ql) = ph ++ pl ∧
      (qh ++ ql) &&& (ph ++ pl) = ph ++ pl) ∧
    (ph = BitVec.allOnes v ∧ ql = BitVec.allOnes w → (ph ++ pl) &&& (qh ++ ql) = qh ++ pl ∧
      (qh ++ ql) &&& (ph ++ pl) = qh ++ pl) := by
  refine ⟨?_, ?_, ?_⟩ <;> rintro ⟨rfl, rfl⟩ <;> simp [BitVec.and_append]

/-- The same for `p = ~(ph ++ pl)` and `q = ~(qh ++ ql)`. -/
theorem BV_AND_CONCAT_NOT (ph qh : BitVec v) (pl ql : BitVec w) :
    (ph = BitVec.allOnes v ∧ ql = BitVec.allOnes w →
      ~~~(ph ++ pl) &&& ~~~(qh ++ ql) = 0#(v + w) ∧
      ~~~(qh ++ ql) &&& ~~~(ph ++ pl) = 0#(v + w)) ∧
    (ph = BitVec.allOnes v ∧ ql = 0#w →
      ~~~(ph ++ pl) &&& ~~~(qh ++ ql) = ~~~(ph ++ pl) ∧
      ~~~(qh ++ ql) &&& ~~~(ph ++ pl) = ~~~(ph ++ pl)) ∧
    (ph = 0#v ∧ ql = 0#w →
      ~~~(ph ++ pl) &&& ~~~(qh ++ ql) = ~~~(qh ++ pl) ∧
      ~~~(qh ++ ql) &&& ~~~(ph ++ pl) = ~~~(qh ++ pl)) := by
  refine ⟨?_, ?_, ?_⟩ <;> rintro ⟨rfl, rfl⟩ <;> simp [BitVec.and_append, BitVec.not_append]

/-- `q = x0 ^ x1`, with `{u, v} = {x0, x1}`. -/
theorem BV_AND_XOR (p x0 x1 : BitVec w) :
    (p = x0 → p &&& (x0 ^^^ x1) = p &&& ~~~x1 ∧ (x0 ^^^ x1) &&& p = p &&& ~~~x1) ∧
    (p = x1 → p &&& (x0 ^^^ x1) = p &&& ~~~x0 ∧ (x0 ^^^ x1) &&& p = p &&& ~~~x0) ∧
    (Compl p x0 → p &&& (x0 ^^^ x1) = p &&& x1 ∧ (x0 ^^^ x1) &&& p = p &&& x1) ∧
    (Compl p x1 → p &&& (x0 ^^^ x1) = p &&& x0 ∧ (x0 ^^^ x1) &&& p = p &&& x0) := by
  refine ⟨?_, ?_, ?_, ?_⟩ <;> intro h <;> first | subst h | rw [h.eq]
  all_goals constructor <;> bits

/-- `q = ~(x0 ^ x1)`. -/
theorem BV_AND_XNOR (p x0 x1 : BitVec w) :
    (p = x0 → p &&& ~~~(x0 ^^^ x1) = p &&& x1 ∧ ~~~(x0 ^^^ x1) &&& p = p &&& x1) ∧
    (p = x1 → p &&& ~~~(x0 ^^^ x1) = p &&& x0 ∧ ~~~(x0 ^^^ x1) &&& p = p &&& x0) ∧
    (Compl p x0 → p &&& ~~~(x0 ^^^ x1) = p &&& ~~~x1 ∧ ~~~(x0 ^^^ x1) &&& p = p &&& ~~~x1) ∧
    (Compl p x1 → p &&& ~~~(x0 ^^^ x1) = p &&& ~~~x0 ∧ ~~~(x0 ^^^ x1) &&& p = p &&& ~~~x0) := by
  refine ⟨?_, ?_, ?_, ?_⟩ <;> intro h <;> first | subst h | rw [h.eq]
  all_goals constructor <;> bits

theorem AND_BV_LT_FALSE_ULT (a b : BitVec w) : ult a b &&& ult b a = 0#1 := by
  refine bit_ext ?_
  rw [and_one, ult_one, ult_one]
  constructor
  · omega
  · intro h; exact absurd h (by decide)

theorem AND_BV_LT_FALSE_SLT (a b : BitVec w) : slt a b &&& slt b a = 0#1 := by
  refine bit_ext ?_
  rw [and_one, slt_one, slt_one]
  constructor
  · omega
  · intro h; exact absurd h (by decide)

theorem AND_BV_LT_ULT (a b : BitVec w) : ~~~ult a b &&& ~~~ult b a = eq a b := by
  refine bit_ext ?_
  rw [and_one, not_one, not_one, ult_one, ult_one, eq_one, ← BitVec.toNat_inj]
  omega

theorem AND_BV_LT_SLT (a b : BitVec w) : ~~~slt a b &&& ~~~slt b a = eq a b := by
  refine bit_ext ?_
  rw [and_one, not_one, not_one, slt_one, slt_one, eq_one, ← BitVec.toInt_inj]
  omega

/-! ## `mk_xor` -/

theorem BV_XOR_SAME (x : BitVec w) : x ^^^ x = 0#w := BitVec.xor_self
theorem BV_XOR_SPECIAL_CONST_ZERO (y : BitVec w) : 0#w ^^^ y = y := BitVec.zero_xor
theorem BV_XOR_SPECIAL_CONST_ONES (y : BitVec w) : BitVec.allOnes w ^^^ y = ~~~y :=
  BitVec.allOnes_xor
theorem BV_XOR_NOT (x y : BitVec w) :
    ~~~x ^^^ ~~~y = x ^^^ y ∧ ~~~x ^^^ y = ~~~(x ^^^ y) ∧ x ^^^ ~~~y = ~~~(x ^^^ y) := by
  refine ⟨?_, ?_, ?_⟩ <;> bits

end ScBv
