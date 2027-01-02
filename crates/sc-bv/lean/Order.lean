import Arith

/-!
# Rules of `build.rs`: `mk_shift`, `mk_ult`, `mk_slt`

The order of the signs is that of `BitVec.toInt`, by `slt_one`. The if-then-else rules of the two
orders are `BV_ULT_ITE` and `BV_SLT_ITE` of `Arith.lean`.
-/

namespace ScBv

variable {w v m k n : Nat}

/-! ## `mk_shift` -/

/-- The test `far` and the number `k` of `mk_shift` for an amount `c` of `w` bits, where `limb` is
the lowest limb of `c`, and a width fits in 32 bits. -/
theorem shift_amount (w c : Nat) (hw : w < 2 ^ 32) (hc : c < 2 ^ w) :
    let limb := c % 2 ^ 64
    let far := ¬c < w % 2 ^ max w 64 % 2 ^ w ∧ (32 ≤ w ∨ w ≤ limb)
    (far ↔ w ≤ c) ∧ (¬far → limb % 2 ^ 32 = c) := by
  have h1 : w < 2 ^ w := Nat.lt_two_pow_self
  have h2 : w < 2 ^ max w 64 := Nat.lt_of_lt_of_le h1 (Nat.pow_le_pow_right (by decide) (by omega))
  simp only [Nat.mod_eq_of_lt h2, Nat.mod_eq_of_lt h1]
  have small : w < 32 → c < 2 ^ 32 := fun h =>
    Nat.lt_of_lt_of_le hc (Nat.pow_le_pow_right (by decide) (by omega))
  constructor <;> omega

theorem BV_SHL_SPECIAL_CONST (y : BitVec w) : shl 0#w y = 0#w := by simp [shl]
theorem BV_SHR_SPECIAL_CONST (y : BitVec w) : lshr 0#w y = 0#w := by simp [lshr]
theorem BV_ASHR_SPECIAL_CONST (y : BitVec w) : ashr 0#w y = 0#w := by simp [ashr, lshr]

theorem BV_SHL_CONST_ZERO (x y : BitVec w) (h : y.toNat = 0) : shl x y = x := by
  rw [shl_eq, BitVec.shiftLeft_eq', h, BitVec.shiftLeft_zero]
theorem BV_SHR_CONST_ZERO (x y : BitVec w) (h : y.toNat = 0) : lshr x y = x := by
  rw [lshr_eq, BitVec.ushiftRight_eq', h, BitVec.ushiftRight_zero]
theorem BV_ASHR_CONST_ZERO (x y : BitVec w) (h : y.toNat = 0) : ashr x y = x := by
  rw [ashr, BV_SHR_CONST_ZERO _ y h, BV_SHR_CONST_ZERO _ y h, BitVec.not_not, ite_self]

theorem BV_SHL_CONST_FAR (x y : BitVec w) (h : w ≤ y.toNat) : shl x y = 0#w := by
  rw [shl, ite_eq_right (by omega)]
theorem BV_SHR_CONST_FAR (x y : BitVec w) (h : w ≤ y.toNat) : lshr x y = 0#w := by
  rw [lshr, ite_eq_right (by omega)]

theorem BV_SHL_CONST (x y : BitVec (m + k)) (h : y.toNat = k) :
    shl x y = extract 0 m x ++ 0#k := by
  rw [shl_eq, BitVec.shiftLeft_eq', h, BitVec.shiftLeft_eq_mul_twoPow, BitVec.mul_comm, twoPow_mul]
theorem BV_SHR_CONST (x y : BitVec (k + m)) (h : y.toNat = k) :
    lshr x y = 0#k ++ extract k m x := by
  rw [lshr_eq, BitVec.ushiftRight_eq', h, shift_right_by]

theorem BV_SHR_SAME (x : BitVec w) : lshr x x = 0#w := by
  rw [lshr_eq]; exact BitVec.ushiftRight_self x

/-- `~y >> y` and `x >> ~x`. -/
theorem BV_SHR_NOT (x y : BitVec w) (h : Compl x y) :
    lshr x y = lshr (BitVec.allOnes w) y := by
  have hx : x = ~~~y := by rw [h.eq, BitVec.not_not]
  subst hx
  rw [lshr_eq, lshr_eq]
  ext i hi
  simp
  intro hlt
  have := Nat.testBit_lt_two_pow (x := y.toNat) (i := y.toNat + i)
    (Nat.lt_of_lt_of_le Nat.lt_two_pow_self (Nat.pow_le_pow_right (by decide) (by omega)))
  simpa [BitVec.getLsbD] using this

/-! ## `mk_ult` -/

theorem BV_ULT_SAME (x : BitVec w) : ult x x = 0#1 :=
  bit_ext (by rw [ult_one]; simp)
theorem BV_ULT_BV1 (x y : BitVec 1) : ult x y = ~~~x &&& y := by revert x y; decide

theorem toNat_ne {x y : BitVec w} : x ≠ y ↔ x.toNat ≠ y.toNat := by
  rw [Ne, ← BitVec.toNat_inj]

/-- `urem(a, b) < b` (`UREM_REF1` and `UREM_REF3` of the abstraction of Bitwuzla). -/
theorem ult_urem (a b : BitVec w) : ult (urem a b) b = ~~~eq b 0#w := by
  refine bit_ext ?_
  rw [ult_one, not_one, eq_one, ← BitVec.toNat_inj, urem_eq, BitVec.toNat_umod, BitVec.toNat_ofNat,
    Nat.zero_mod]
  constructor
  · omega
  · intro h; exact Nat.mod_lt _ (by omega)

theorem BV_ULT_SPECIAL_CONST_LEFT_ONES (y : BitVec w) : ult (BitVec.allOnes w) y = 0#1 := by
  refine bit_ext ?_
  have := y.isLt
  rw [ult_one, BitVec.toNat_allOnes]
  constructor
  · omega
  · intro h; exact absurd h (by decide)
theorem BV_ULT_SPECIAL_CONST_LEFT_ZERO (y : BitVec w) : ult 0#w y = ~~~eq 0#w y := by
  refine bit_ext ?_
  rw [ult_one, not_one, eq_one, ← BitVec.toNat_inj, BitVec.toNat_ofNat, Nat.zero_mod]; omega
theorem BV_ULT_SPECIAL_CONST_RIGHT_ZERO (x : BitVec w) : ult x 0#w = 0#1 := by
  refine bit_ext ?_
  rw [ult_one, BitVec.toNat_ofNat, Nat.zero_mod]
  exact ⟨fun h => absurd h (by omega), fun h => absurd h (by decide)⟩
/-- At width 0 the value 1 is 0; a term has at least one bit. -/
theorem BV_ULT_SPECIAL_CONST_RIGHT_ONE (x : BitVec w) (hw : 0 < w) : ult x 1#w = eq 0#w x := by
  refine bit_ext ?_
  have : 1 < 2 ^ w := Nat.one_lt_two_pow (by omega)
  rw [ult_one, eq_one, ← BitVec.toNat_inj, BitVec.toNat_ofNat, BitVec.toNat_ofNat, Nat.zero_mod,
    Nat.mod_eq_of_lt this]; omega
theorem BV_ULT_SPECIAL_CONST_RIGHT_ONES (x : BitVec w) :
    ult x (BitVec.allOnes w) = ~~~eq x (BitVec.allOnes w) := by
  refine bit_ext ?_
  have := x.isLt
  rw [ult_one, not_one, eq_one, ← BitVec.toNat_inj, BitVec.toNat_allOnes]; omega

/-- Equal upper parts, or equal lower parts. -/
theorem BV_ULT_CONCAT (xh yh : BitVec v) (xl yl : BitVec w) :
    (xh = yh → ult (xh ++ xl) (yh ++ yl) = ult xl yl) ∧
    (xl = yl → ult (xh ++ xl) (yh ++ yl) = ult xh yh) := by
  constructor <;> rintro rfl <;> refine bit_ext ?_ <;>
    rw [ult_one, ult_one, concat_eq, concat_eq]
  · omega
  · rw [Nat.add_lt_add_iff_right, Nat.mul_lt_mul_right (Nat.two_pow_pos w)]

/-! ## `mk_slt`

The smallest signed value is `BitVec.twoPow (n + 1) n`, the largest its complement. -/

theorem toInt_cases (x : BitVec (n + 1)) :
    x.toInt = if x.toNat < 2 ^ n then (x.toNat : Int) else x.toNat - 2 * (2 ^ n : Nat) := by
  rw [BitVec.toInt_eq_toNat_cond, Nat.pow_succ]
  split <;> split <;> omega

theorem toNat_min : (BitVec.twoPow (n + 1) n).toNat = 2 ^ n := by
  rw [BitVec.toNat_twoPow, Nat.mod_eq_of_lt (Nat.pow_lt_pow_right (by decide) (by omega))]
theorem toNat_max : (~~~BitVec.twoPow (n + 1) n).toNat = 2 ^ n - 1 := by
  rw [BitVec.toNat_not, toNat_min, Nat.pow_succ]; omega

theorem BV_SLT_SPECIAL_CONST_LEFT_MAX (y : BitVec (n + 1)) :
    slt (~~~BitVec.twoPow (n + 1) n) y = 0#1 := by
  refine bit_ext ?_
  have h := y.isLt
  have p := Nat.two_pow_pos n
  rw [Nat.pow_succ] at h
  rw [slt_one, toInt_cases, toInt_cases, toNat_max]
  refine ⟨fun h => ?_, fun h => absurd h (by decide)⟩
  split at h <;> split at h <;> omega
theorem BV_SLT_SPECIAL_CONST_LEFT_MIN (y : BitVec (n + 1)) :
    slt (BitVec.twoPow (n + 1) n) y = ~~~eq (BitVec.twoPow (n + 1) n) y := by
  refine bit_ext ?_
  have h := y.isLt
  rw [Nat.pow_succ] at h
  rw [slt_one, toInt_cases, toInt_cases, not_one, eq_one, ← BitVec.toNat_inj, toNat_min]
  split <;> split <;> omega
theorem BV_SLT_SPECIAL_CONST_RIGHT_MAX (x : BitVec (n + 1)) :
    slt x (~~~BitVec.twoPow (n + 1) n) = ~~~eq x (~~~BitVec.twoPow (n + 1) n) := by
  refine bit_ext ?_
  have h := x.isLt
  have p := Nat.two_pow_pos n
  rw [Nat.pow_succ] at h
  rw [slt_one, toInt_cases, toInt_cases, not_one, eq_one, ← BitVec.toNat_inj, toNat_max]
  split <;> split <;> omega
theorem BV_SLT_SPECIAL_CONST_RIGHT_MIN (x : BitVec (n + 1)) :
    slt x (BitVec.twoPow (n + 1) n) = 0#1 := by
  refine bit_ext ?_
  have h := x.isLt
  rw [Nat.pow_succ] at h
  rw [slt_one, toInt_cases, toInt_cases, toNat_min]
  refine ⟨fun h => ?_, fun h => absurd h (by decide)⟩
  split at h <;> split at h <;> omega

theorem BV_SLT_SAME (x : BitVec w) : slt x x = 0#1 :=
  bit_ext (by rw [slt_one]; simp)
theorem BV_SLT_BV1 (x y : BitVec 1) : slt x y = x &&& ~~~y := by revert x y; decide

/-- Equal lower parts, and upper parts with at least one bit. -/
theorem BV_SLT_CONCAT (xh yh : BitVec v) (l : BitVec w) (hv : 0 < v) :
    slt (xh ++ l) (yh ++ l) = slt xh yh := by
  have e : (xh ++ l).ult (yh ++ l) = xh.ult yh := by
    have := (BV_ULT_CONCAT xh yh l l).2 rfl
    unfold ult at this
    revert this
    cases (xh ++ l).ult (yh ++ l) <;> cases xh.ult yh <;> decide
  have hx : (xh ++ l).msb = xh.msb := by rw [BitVec.msb_append]; simp; omega
  have hy : (yh ++ l).msb = yh.msb := by rw [BitVec.msb_append]; simp; omega
  simp only [slt, sltB, e, hx, hy]

/-- `0 < c / t` for a value `c` that is not negative, a divisor of 0 included. -/
theorem BV_SLT_BV_UDIV1 (c t : BitVec w) (h : c.msb = false) :
    slt 0#w (udiv c t) = ~~~ult c t &&& ult 0#w t := by
  refine bit_ext ?_
  rw [slt_one, and_one, not_one, ult_one, ult_one, BitVec.toInt_zero, BitVec.toNat_ofNat,
    Nat.zero_mod, BitVec.toInt_eq_toNat_cond]
  have hc := BitVec.msb_eq_false_iff_two_mul_lt.1 h
  by_cases ht : t = 0#w
  · have e : udiv c t = BitVec.allOnes w := by rw [ht, BV_UDIV_SPECIAL_CONST_DIVISOR]
    have : t.toNat = 0 := by rw [ht]; simp
    have p := Nat.two_pow_pos w
    rw [e, BitVec.toNat_allOnes]
    split <;> omega
  · have h0 : 0 < t.toNat := by
      have : t.toNat ≠ 0 := fun e => ht (BitVec.eq_of_toNat_eq (by simpa using e))
      omega
    have e : (udiv c t).toNat = c.toNat / t.toNat := by
      rw [udiv, ite_eq_right ht, BitVec.toNat_udiv]
    have l := Nat.div_le_self c.toNat t.toNat
    have d := Nat.div_pos_iff (a := c.toNat) (b := t.toNat)
    rw [e, ite_eq_left (by omega)]
    omega

end ScBv
