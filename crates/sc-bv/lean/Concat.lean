import Ite

/-!
# Rules of `build.rs`: `mk_concat`, `mk_extract`, `mk_sext`

Where the two sides have widths that are equal but written in another way, the theorem has a
`BitVec.cast`. A part of a term lies inside it: `extract lo n x` has `lo + n ≤ w`. This is a
hypothesis where the rule needs it, as for a complement, whose bits above the term are not 1.
-/

namespace ScBv

variable {w v m k n lo : Nat}

/-! ## `mk_concat` -/

/-- The code also asks that `l` and `y` are values. -/
theorem BV_CONCAT_CONST_LOW (h : BitVec v) (l : BitVec w) (y : BitVec k) :
    (h ++ l) ++ y = (h ++ (l ++ y)).cast (by omega) := BitVec.append_assoc
/-- The code also asks that `x` and `h` are values. -/
theorem BV_CONCAT_CONST_HIGH (x : BitVec v) (h : BitVec w) (l : BitVec k) :
    x ++ (h ++ l) = ((x ++ h) ++ l).cast (by omega) := by
  rw [BitVec.append_assoc]; simp

/-- Neighbouring parts of one term. -/
theorem BV_CONCAT_EXTRACT (x : BitVec w) :
    extract (lo + m) n x ++ extract lo m x = extract lo (n + m) x := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [BitVec.getLsbD_append]
  simp only [extract, BitVec.getLsbD_extractLsb']
  by_cases h : i < m
  · simp [h, hi]
  · simp [h, hi, show i - m < n by omega, show lo + m + (i - m) = lo + i by omega]
/-- The same for the complements of the parts. -/
theorem BV_CONCAT_EXTRACT_NOT (x : BitVec w) :
    ~~~extract (lo + m) n x ++ ~~~extract lo m x = ~~~extract lo (n + m) x := by
  rw [← BitVec.not_append, BV_CONCAT_EXTRACT]

/-- An and at the top or at the bottom, complemented when `inv`. The code also asks that `a` or
`b` is a value or a variable. -/
theorem BV_CONCAT_AND (inv : Bool) (a b : BitVec v) (y : BitVec w) :
    flip inv (a &&& b) ++ y = flip inv ((a ++ flip inv y) &&& (b ++ flip inv y)) ∧
    y ++ flip inv (a &&& b) = flip inv ((flip inv y ++ a) &&& (flip inv y ++ b)) := by
  cases inv <;> simp [BitVec.and_append, BitVec.not_append]

theorem NORM_BV_CONCAT_BV_NOT (p : BitVec v) (q : BitVec w) : ~~~p ++ ~~~q = ~~~(p ++ q) :=
  BitVec.not_append.symm

/-! ## `mk_extract` -/

theorem BV_EXTRACT_FULL (x : BitVec w) : extract 0 w x = x := BitVec.extractLsb'_eq_self

/-- The part of a complement is the complement of the part. -/
theorem extract_not (x : BitVec w) (h : lo + n ≤ w) :
    extract lo n (~~~x) = ~~~extract lo n x := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp [extract, hi, show lo + i < w by omega]

theorem extract_flip (inv : Bool) (x : BitVec w) (h : lo + n ≤ w) :
    extract lo n (flip inv x) = flip inv (extract lo n x) := by
  cases inv
  · rfl
  · exact extract_not x h

/-- `n` bits from `lo` of the `v` bits from `k` of `p`, complemented when `inv`. -/
theorem BV_EXTRACT_EXTRACT (inv : Bool) (p : BitVec w) (hp : k + v ≤ w) (h : lo + n ≤ v) :
    extract lo n (flip inv (extract k v p)) = extract (lo + k) n (flip inv p) := by
  rw [extract_flip _ _ h, extract_flip _ _ (by omega)]
  congr 1
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp [extract, hi, show lo + i < v by omega, show k + (lo + i) = lo + k + i by omega]

/-- A part of the upper operand of a concatenation. -/
theorem BV_EXTRACT_CONCAT_HIGH (inv : Bool) (p : BitVec v) (q : BitVec w) (h1 : w ≤ lo)
    (h : lo + n ≤ v + w) :
    extract lo n (flip inv (p ++ q)) = extract (lo - w) n (flip inv p) := by
  rw [extract_flip _ _ h, extract_flip _ _ (by omega)]
  congr 1
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp only [extract, BitVec.getLsbD_extractLsb', hi, BitVec.getLsbD_append,
    show ¬lo + i < w by omega, show lo + i - w = lo - w + i by omega]
  simp

/-- A part of the lower operand. -/
theorem BV_EXTRACT_CONCAT_LOW (inv : Bool) (p : BitVec v) (q : BitVec w) (h : lo + n ≤ w) :
    extract lo n (flip inv (p ++ q)) = extract lo n (flip inv q) := by
  rw [extract_flip _ _ (by omega), extract_flip _ _ h]
  congr 1
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp only [extract, BitVec.getLsbD_extractLsb', hi, BitVec.getLsbD_append,
    show lo + i < w by omega]
  simp

/-- A part from bit 0 that has all `k` bits of the lower operand and `m` bits of the upper one. -/
theorem BV_EXTRACT_CONCAT (inv : Bool) (p : BitVec v) (q : BitVec k) :
    extract 0 (m + k) (flip inv (p ++ q)) = extract 0 m (flip inv p) ++ flip inv q := by
  rw [flip_append]
  generalize flip inv p = p
  generalize flip inv q = q
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp only [extract, BitVec.getLsbD_extractLsb', hi, BitVec.getLsbD_append, Nat.zero_add]
  by_cases c : i < k
  · simp [c]
  · simp [c, show i - k < m by omega]

/-- The code also asks that one operand is a value, a variable or a part. -/
theorem BV_EXTRACT_AND (inv : Bool) (p q : BitVec w) (h : lo + n ≤ w) :
    extract lo n (flip inv (p &&& q)) = flip inv (extract lo n p &&& extract lo n q) := by
  rw [extract_flip _ _ h]; congr 1; exact BitVec.extractLsb'_and
/-- The code also asks that one branch is a value, a variable or a part. -/
theorem BV_EXTRACT_ITE (inv : Bool) (c : BitVec 1) (p q : BitVec w) (h : lo + n ≤ w) :
    extract lo n (flip inv (ite c p q)) = flip inv (ite c (extract lo n p) (extract lo n q)) := by
  rw [extract_flip _ _ h]; congr 1
  rcases bit1 c with rfl | rfl <;> rfl

theorem extract_low (x : BitVec w) : extract 0 n x = x.setWidth n := by
  apply BitVec.eq_of_toNat_eq
  rw [extract_eq, BitVec.toNat_setWidth, Nat.pow_zero, Nat.div_one]
theorem extract_add (x y : BitVec w) (h : n ≤ w) :
    extract 0 n (x + y) = extract 0 n x + extract 0 n y := by
  rw [extract_low, extract_low, extract_low, BitVec.setWidth_add x y h]
theorem extract_mul (x y : BitVec w) (h : n ≤ w) :
    extract 0 n (x * y) = extract 0 n x * extract 0 n y := by
  rw [extract_low, extract_low, extract_low, BitVec.setWidth_mul x y h]

/-- A tree of sums, products and complements over terms, as `extract_chain` walks it. -/
inductive Chain (w : Nat) where
  | leaf (x : BitVec w)
  | not (p : Chain w)
  | add (p q : Chain w)
  | mul (p q : Chain w)

/-- The value of the tree with each leaf mapped by `f`. -/
def Chain.val (f : BitVec w → BitVec n) : Chain w → BitVec n
  | leaf x => f x
  | not p => ~~~p.val f
  | add p q => p.val f + q.val f
  | mul p q => p.val f * q.val f

/-- `BV_EXTRACT_ADD_MUL`, by `extract_chain`: the low bits of the tree are the tree of the low
bits of its leaves. -/
theorem BV_EXTRACT_ADD_MUL (t : Chain w) (h : n ≤ w) :
    extract 0 n (t.val id) = t.val (extract 0 n) := by
  induction t with
  | leaf x => rfl
  | not p hp => rw [Chain.val, Chain.val, extract_not _ (by omega), hp]
  | add p q hp hq => rw [Chain.val, Chain.val, extract_add _ _ h, hp, hq]
  | mul p q hp hq => rw [Chain.val, Chain.val, extract_mul _ _ h, hp, hq]

/-! ## `mk_sext` -/

theorem BV_SIGN_EXTEND_SAME (x : BitVec w) : sext w x = x := by
  rw [sext_eq, BitVec.signExtend_eq]

/-- From `m + 1` bits to `k` more. -/
theorem BV_SIGN_EXTEND_ELIM (x : BitVec (m + 1)) :
    sext (k + (m + 1)) x = ite (extract m 1 x) (BitVec.allOnes k) 0#k ++ x := by
  rw [sign_bit, ite_ofBool]
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [BitVec.getLsbD_append, sext]
  by_cases h : i < m + 1
  · cases x.msb <;> simp [h, hi]
  · cases x.msb <;> simp [h, hi, show i - (m + 1) < k by omega, x.getLsbD_of_ge i (by omega)]

end ScBv
