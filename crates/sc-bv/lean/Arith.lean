import Bits

/-!
# Rules of `build.rs`: `mk_add`, `mk_mul`, `mk_udiv`, `mk_urem`, `mk_signed_div`

`lift_ite` is stated once for any operator (`lift_ite`), and then for each operator that the code
calls it with. A width that the code splits as `w - k` and `k` is written as a sum `m + k`.
-/

namespace ScBv

variable {w v m k : Nat}

/-! ## `lift_ite` and `op_of_zero_ite` -/

/-- Two if-then-elses with one condition under an operator `f`; `inverted` when both are
complemented. The code also asks for a common branch, which the equality does not need. -/
theorem lift_ite (f : BitVec w → BitVec w → BitVec v) (inverted : Bool) (c : BitVec 1)
    (t0 e0 t1 e1 : BitVec w) :
    f (flip inverted (ite c t0 e0)) (flip inverted (ite c t1 e1)) =
      ite c (f (flip inverted t0) (flip inverted t1))
        (f (flip inverted e0) (flip inverted e1)) := by
  rcases bit1 c with rfl | rfl <;> rfl

theorem BV_ADD_ITE1 (i : Bool) (c : BitVec 1) (t0 e0 t1 e1 : BitVec w) :
    flip i (ite c t0 e0) + flip i (ite c t1 e1) =
      ite c (flip i t0 + flip i t1) (flip i e0 + flip i e1) := lift_ite (· + ·) i c t0 e0 t1 e1
theorem BV_UDIV_ITE (i : Bool) (c : BitVec 1) (t0 e0 t1 e1 : BitVec w) :
    udiv (flip i (ite c t0 e0)) (flip i (ite c t1 e1)) =
      ite c (udiv (flip i t0) (flip i t1)) (udiv (flip i e0) (flip i e1)) :=
  lift_ite udiv i c t0 e0 t1 e1
theorem BV_ULT_ITE (i : Bool) (c : BitVec 1) (t0 e0 t1 e1 : BitVec w) :
    ult (flip i (ite c t0 e0)) (flip i (ite c t1 e1)) =
      ite c (ult (flip i t0) (flip i t1)) (ult (flip i e0) (flip i e1)) :=
  lift_ite ult i c t0 e0 t1 e1
theorem BV_SLT_ITE (i : Bool) (c : BitVec 1) (t0 e0 t1 e1 : BitVec w) :
    slt (flip i (ite c t0 e0)) (flip i (ite c t1 e1)) =
      ite c (slt (flip i t0) (flip i t1)) (slt (flip i e0) (flip i e1)) :=
  lift_ite slt i c t0 e0 t1 e1

/-- The code also asks that `t` or `e` is the value 0. -/
theorem BV_ADD_ITE2 (c : BitVec 1) (t e q : BitVec w) :
    ite c t e + q = ite c (t + q) (e + q) ∧ q + ite c t e = ite c (t + q) (e + q) := by
  rcases bit1 c with rfl | rfl <;> exact ⟨rfl, BitVec.add_comm _ _⟩
/-- The code also asks that `t` or `e` is the value 0. -/
theorem BV_MUL_ITE (c : BitVec 1) (t e q : BitVec w) :
    ite c t e * q = ite c (t * q) (e * q) ∧ q * ite c t e = ite c (t * q) (e * q) := by
  rcases bit1 c with rfl | rfl <;> exact ⟨rfl, BitVec.mul_comm _ _⟩

/-! ## `neg_operand` and `negated`: a negation is written as `1 + r` -/

/-- `1 + r` is the negation of `~r`. -/
theorem negated (o r : BitVec w) (h : o = 1#w) : o + r = -~~~r := by
  subst h; rw [BitVec.neg_eq_not_add, BitVec.not_not, BitVec.add_comm]

/-! ## `mk_add` -/

theorem BV_ADD_SPECIAL_CONST (y : BitVec w) : 0#w + y = y := BitVec.zero_add y
theorem BV_ADD_CONST (c d z : BitVec w) : c + (d + z) = (c + d) + z :=
  (BitVec.add_assoc c d z).symm
theorem BV_ADD_BV1 (x y : BitVec 1) : x + y = x ^^^ y := BitVec.add_eq_xor

/-- A value with one bit set (`Bv::log2`) is the power of two of its position. -/
theorem log2 (c : BitVec w) (h : ∀ i, i < w → (c.getLsbD i = true ↔ i = k)) :
    c = BitVec.twoPow w k := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [BitVec.getLsbD_twoPow, Bool.eq_iff_iff, h i hi]
  simp; omega

/-- A product with `2^k` is a shift: the low bits above `k` zeros. -/
theorem twoPow_mul (y : BitVec (m + k)) :
    BitVec.twoPow (m + k) k * y = extract 0 m y ++ 0#k := by
  apply BitVec.eq_of_toNat_eq
  rw [BitVec.toNat_mul, concat_eq, extract_eq, BitVec.toNat_twoPow, Nat.mod_mul_mod,
    Nat.pow_add, Nat.mul_comm (2 ^ m), Nat.mul_mod_mul_left, Nat.mul_comm]
  simp

/-- The width is `m + 1`. -/
theorem BV_ADD_SAME (x : BitVec (m + 1)) : x + x = extract 0 m x ++ 0#1 := by
  rw [← twoPow_mul, ← BitVec.two_mul]
  congr 1
  apply BitVec.eq_of_toNat_eq
  simp [BitVec.toNat_twoPow]

theorem BV_ADD_NOT (x y : BitVec w) (h : Compl x y) : x + y = BitVec.allOnes w := by
  rw [h.eq]; exact BitVec.add_not_self x

/-- `q = o + r` with the value 1 for `o`. -/
theorem BV_ADD_NEG (p o r : BitVec w) (ho : o = 1#w) (h : Compl p r) :
    p + (o + r) = 0#w ∧ (o + r) + p = 0#w := by
  rw [negated o r ho, h.eq, BitVec.not_not, BitVec.add_comm (-p) p]
  have := BitVec.add_right_neg p
  exact ⟨this, this⟩

/-- A dividend is the quotient times the divisor plus the remainder, a divisor of 0 included. -/
theorem urem_eq_sub (a b : BitVec w) : urem a b = a - b * udiv a b := by
  rw [urem_eq, udiv_eq]
  by_cases h : b = 0#w
  · subst h; simp
  · rw [BitVec.smtUDiv_eq, ite_eq_right h, BitVec.eq_sub_iff_add_eq]
    apply BitVec.eq_of_toNat_eq
    rw [BitVec.toNat_add, BitVec.toNat_mul, BitVec.toNat_umod, BitVec.toNat_udiv, Nat.add_mod_mod,
      Nat.mod_add_div, Nat.mod_eq_of_lt a.isLt]

/-- `q = o + ~(m0 * m1)`, where `m0` and `m1` are `p / b` and `b` in one of the two orders. -/
theorem BV_ADD_UREM (p o m0 m1 b : BitVec w) (ho : o = 1#w)
    (h : m0 = udiv p b ∧ m1 = b ∨ m1 = udiv p b ∧ m0 = b) :
    p + (o + ~~~(m0 * m1)) = urem p b ∧ (o + ~~~(m0 * m1)) + p = urem p b := by
  have e : m0 * m1 = b * udiv p b := by
    rcases h with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩
    · exact BitVec.mul_comm _ _
    · rfl
  rw [negated o _ ho, BitVec.not_not, e, urem_eq_sub, BitVec.sub_eq_add_neg,
    BitVec.add_comm (-(b * udiv p b))]
  exact ⟨rfl, rfl⟩

/-- `y = ~(a0 + a1)`; one of the two is `u`, the other a product of `u` and `r` in some order. -/
theorem BV_ADD_NEG_MUL (o a0 a1 u r : BitVec w) (ho : o = 1#w)
    (h : a0 = u ∧ (a1 = u * r ∨ a1 = r * u) ∨ a1 = u ∧ (a0 = u * r ∨ a0 = r * u)) :
    o + ~~~(a0 + a1) = u * ~~~r := by
  rw [negated o _ ho, BitVec.not_not, BitVec.not_eq_neg_add]
  rcases h with ⟨rfl, rfl | rfl⟩ | ⟨rfl, rfl | rfl⟩ <;> grind

/-! ## `mk_mul` -/

theorem BV_MUL_ZERO (y : BitVec w) : 0#w * y = 0#w := BitVec.zero_mul
theorem BV_MUL_ONE (y : BitVec w) : 1#w * y = y := BitVec.one_mul y
theorem BV_MUL_ONES (y : BitVec w) : BitVec.allOnes w * y = -y := by
  rw [← BitVec.neg_one_eq_allOnes, BitVec.neg_mul, BitVec.one_mul]
/-- `c.log2()` is `k`. -/
theorem BV_MUL_POW2 (c y : BitVec (m + k)) (h : c = BitVec.twoPow (m + k) k) :
    c * y = extract 0 m y ++ 0#k := by rw [h, twoPow_mul]
/-- `c.neg().log2()` is `k`. -/
theorem BV_MUL_POW2_NEG (c y : BitVec (m + k)) (h : -c = BitVec.twoPow (m + k) k) :
    c * y = extract 0 m (-y) ++ 0#k := by
  rw [← twoPow_mul, ← h, BitVec.neg_mul_neg]
theorem BV_MUL_CONST (c d z : BitVec w) : c * (d * z) = (c * d) * z :=
  (BitVec.mul_assoc c d z).symm
theorem BV_MUL_BV1 (x y : BitVec 1) : x * y = x &&& y := BitVec.mul_eq_and
/-- The code also asks for a value as one operand of the sum. -/
theorem BV_MUL_CONST_ADD (x a0 a1 : BitVec w) : x * (a0 + a1) = x * a0 + x * a1 :=
  BitVec.mul_add
/-- A shift past the width included. -/
theorem BV_MUL_CONST_SHL (c d a : BitVec w) : c * shl d a = shl (c * d) a := by
  rw [shl_eq, shl_eq, BitVec.shiftLeft_eq', BitVec.shiftLeft_eq', BitVec.shiftLeft_eq_mul_twoPow,
    BitVec.shiftLeft_eq_mul_twoPow, BitVec.mul_assoc]
/-- A negation is `o + r` with the value 1 for `o`, the negation of `~r`. -/
theorem BV_MUL_NEG (o o' r r' x y : BitVec w) (ho : o = 1#w) (ho' : o' = 1#w) :
    (o + r) * (o' + r') = ~~~r * ~~~r' ∧
    (o + r) * y = -(~~~r * y) ∧ x * (o' + r') = -(x * ~~~r') := by
  rw [negated o r ho, negated o' r' ho']
  exact ⟨BitVec.neg_mul_neg _ _, BitVec.neg_mul _ _, BitVec.mul_neg _ _⟩

/-! ## `mk_udiv` -/

theorem BV_UDIV_SPECIAL_CONST_DIVIDEND (y : BitVec w) :
    udiv 0#w y = ite (eq y 0#w) (BitVec.allOnes w) 0#w := by
  by_cases h : y = 0#w
  · rw [(eq_one y 0#w).2 h, ite_one, udiv, ite_eq_left h]
  · rw [ite, ite_eq_right (fun e => h ((eq_one _ _).1 e)), udiv, ite_eq_right h, BitVec.zero_udiv]
theorem BV_UDIV_SPECIAL_CONST_DIVISOR (x : BitVec w) : udiv x 0#w = BitVec.allOnes w := by
  simp [udiv]

/-- `shift_right_by` is a logical shift to the right by the number `k`. -/
theorem shift_right_by (x : BitVec (k + m)) : x >>> k = 0#k ++ extract k m x := by
  apply BitVec.eq_of_toNat_eq
  rw [BitVec.toNat_ushiftRight, concat_eq, extract_eq, Nat.shiftRight_eq_div_pow,
    Nat.mod_eq_of_lt (Nat.div_lt_of_lt_mul (by rw [← Nat.pow_add]; exact x.isLt))]
  simp
/-- `shift_right_by` with 0. -/
theorem shift_right_by_zero (x : BitVec w) : x >>> 0 = x := BitVec.ushiftRight_zero x

theorem udiv_twoPow (x : BitVec w) (hk : k < w) : udiv x (BitVec.twoPow w k) = x >>> k := by
  have h1 : 2 ^ k < 2 ^ w := Nat.pow_lt_pow_right (by decide) hk
  have h2 : (BitVec.twoPow w k).toNat = 2 ^ k := by
    rw [BitVec.toNat_twoPow, Nat.mod_eq_of_lt h1]
  have h3 : BitVec.twoPow w k ≠ 0#w := by
    intro e; have := congrArg BitVec.toNat e
    have := Nat.two_pow_pos k
    simp at *; omega
  rw [udiv, ite_eq_right h3]
  apply BitVec.eq_of_toNat_eq
  rw [BitVec.toNat_udiv, h2, BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow]

/-- `d.log2()` is `k`, which is below the width. -/
theorem BV_UDIV_POW2 (x d : BitVec (k + m)) (hm : 0 < m) (h : d = BitVec.twoPow (k + m) k) :
    udiv x d = 0#k ++ extract k m x := by
  rw [h, udiv_twoPow x (by omega), shift_right_by]
/-- `d.log2()` is 0. -/
theorem BV_UDIV_POW2_ZERO (x d : BitVec w) (hw : 0 < w) (h : d = BitVec.twoPow w 0) :
    udiv x d = x := by
  rw [h, udiv_twoPow x hw, shift_right_by_zero]
theorem BV_UDIV_BV1 (x y : BitVec 1) : udiv x y = ~~~(~~~x &&& y) := by revert x y; decide
theorem BV_UDIV_SAME (x : BitVec w) :
    udiv x x = ite (eq x 0#w) (BitVec.allOnes w) 1#w := by
  by_cases h : x = 0#w
  · rw [(eq_one x 0#w).2 h, ite_one, udiv, ite_eq_left h]
  · rw [ite, ite_eq_right (fun e => h ((eq_one _ _).1 e)), udiv, ite_eq_right h]
    apply BitVec.eq_of_toNat_eq
    have h0 : x.toNat ≠ 0 := fun e => h (BitVec.eq_of_toNat_eq (by simpa using e))
    have hx := x.isLt
    rw [BitVec.toNat_udiv, Nat.div_self (by omega), BitVec.toNat_ofNat, Nat.mod_eq_of_lt (by omega)]

/-! ## `mk_urem` -/

theorem BV_UREM_SPECIAL_CONST_DIVIDEND (y : BitVec w) : urem 0#w y = 0#w := by
  rw [urem_eq, BitVec.zero_umod]
theorem BV_UREM_SPECIAL_CONST_DIVISOR (x : BitVec w) : urem x 0#w = x := by simp [urem]
/-- `d.log2()` is `k`, which is not 0. The equality holds for 0 also. -/
theorem BV_UREM_POW2 (x d : BitVec (m + k)) (hm : 0 < m) (h : d = BitVec.twoPow (m + k) k) :
    urem x d = 0#m ++ extract 0 k x := by
  have h1 : 2 ^ k < 2 ^ (m + k) := Nat.pow_lt_pow_right (by decide) (by omega)
  subst h
  rw [urem_eq]
  apply BitVec.eq_of_toNat_eq
  rw [BitVec.toNat_umod, concat_eq, extract_eq, BitVec.toNat_twoPow, Nat.mod_eq_of_lt h1]
  simp
/-- `d.log2()` is 0. -/
theorem BV_UREM_POW2_ZERO (x d : BitVec w) (h : d = BitVec.twoPow w 0) : urem x d = 0#w := by
  subst h
  rw [urem_eq]
  apply BitVec.eq_of_toNat_eq
  rcases Nat.eq_zero_or_pos w with rfl | hw
  · exact Nat.lt_one_iff.1 (BitVec.isLt _) |>.trans (Nat.lt_one_iff.1 (BitVec.isLt _)).symm
  · rw [BitVec.toNat_umod, BitVec.toNat_twoPow, Nat.pow_zero,
      Nat.mod_eq_of_lt (Nat.one_lt_two_pow (by omega)), Nat.mod_one]; rfl
theorem BV_UREM_BV1 (x y : BitVec 1) : urem x y = x &&& ~~~y := by revert x y; decide
theorem BV_UREM_SAME (x : BitVec w) : urem x x = 0#w := by rw [urem_eq, BitVec.umod_self]

/-! ## `mk_signed_div`: the signed operators by the unsigned ones

The sign is the part of 1 bit at the top of a term of `m + 1` bits. -/

theorem sign_bit (x : BitVec (m + 1)) : extract m 1 x = BitVec.ofBool x.msb := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  have : i = 0 := by omega
  subst this
  simp [BitVec.msb_eq_getLsbD_last]

theorem ite_ofBool (b : Bool) (x y : BitVec w) :
    ite (BitVec.ofBool b) x y = if b then x else y := by cases b <;> rfl

theorem abs_bit (x : BitVec w) : ite (BitVec.ofBool x.msb) (-x) x = abs x := ite_ofBool _ _ _
/-- `absolute` is `Bv::abs`. -/
theorem absolute (x : BitVec (m + 1)) : ite (extract m 1 x) (-x) x = abs x := by
  rw [sign_bit, abs_bit]

theorem BV_SDIV_BV1 (x y : BitVec 1) : sdiv x y = udiv x y := by revert x y; decide
theorem BV_SREM_BV1 (x y : BitVec 1) : srem x y = urem x y := by revert x y; decide

theorem BV_SDIV_ELIM (x y : BitVec (m + 1)) :
    let sx := extract m 1 x
    let sy := extract m 1 y
    let q := udiv (ite sx (-x) x) (ite sy (-y) y)
    sdiv x y = ite (sx ^^^ sy) (-q) q := by
  simp only [sign_bit, abs_bit, sdiv]
  cases x.msb <;> cases y.msb <;> rfl

theorem BV_SREM_ELIM (x y : BitVec (m + 1)) :
    let sx := extract m 1 x
    let sy := extract m 1 y
    let u := urem (ite sx (-x) x) (ite sy (-y) y)
    srem x y = ite sx (-u) u := by
  simp only [sign_bit, abs_bit, srem]
  cases x.msb <;> rfl

theorem BV_SMOD_ELIM (x y : BitVec (m + 1)) :
    let sx := extract m 1 x
    let sy := extract m 1 y
    let u := urem (ite sx (-x) x) (ite sy (-y) y)
    let keep := eq u 0#(m + 1) ||| (~~~sx &&& ~~~sy)
    smod x y =
      ite keep u (ite (sx &&& ~~~sy) (-u + y) (ite (~~~sx &&& sy) (u + y) (-u))) := by
  simp only [sign_bit, abs_bit, smod]
  generalize urem (abs x) (abs y) = u
  by_cases h : u = 0#(m + 1)
  · rw [ite_eq_left h, (eq_one _ _).2 h]
    cases x.msb <;> cases y.msb <;> rfl
  · have e : eq u 0#(m + 1) = 0#1 := by
      rcases bit1 (eq u 0#(m + 1)) with e | e
      · exact e
      · exact absurd ((eq_one _ _).1 e) h
    rw [ite_eq_right h, e]
    cases x.msb <;> cases y.msb <;> rfl

end ScBv
