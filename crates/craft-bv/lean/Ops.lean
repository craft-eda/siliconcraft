/-!
# The operators of `craft-bv`

One definition for each operator of `src/term.rs`, in the order of `eval::apply` and written as
`src/value.rs` writes it. A truth value is a `BitVec 1`. After a definition that is not an operation
of Lean itself, a theorem `..._eq` ties it to the one of Lean (`BitVec.smtUDiv`, `BitVec.smtSDiv`,
`BitVec.srem`, `BitVec.smod`, the shifts by a `BitVec`, `BitVec.slt`, `BitVec.signExtend`).

The first group are abbreviations: the rules write them as `~~~x`, `x &&& y`, `x + y`, `x ++ y`.

These files speak about the rules as written here, not about the Rust code. That a definition has
the meaning of the function of `value.rs` on limbs is read, not proved.
-/

namespace ScBv

variable {w v : Nat}

/-! ## Operators that Lean has with the same meaning -/

abbrev not (x : BitVec w) : BitVec w := ~~~x
abbrev neg (x : BitVec w) : BitVec w := -x
abbrev and (x y : BitVec w) : BitVec w := x &&& y
abbrev or (x y : BitVec w) : BitVec w := x ||| y
abbrev xor (x y : BitVec w) : BitVec w := x ^^^ y
abbrev add (x y : BitVec w) : BitVec w := x + y
abbrev sub (x y : BitVec w) : BitVec w := x - y
abbrev mul (x y : BitVec w) : BitVec w := x * y
/-- `x` above `y`. -/
abbrev concat (x : BitVec v) (y : BitVec w) : BitVec (v + w) := x ++ y
/-- The `n` bits from `lo` up. A term has `lo + n ≤ w`; the rules that need it say so. -/
abbrev extract (lo n : Nat) (x : BitVec w) : BitVec n := x.extractLsb' lo n

/-- `Bv::neg` is the complement plus 1. -/
theorem neg_eq (x : BitVec w) : neg x = ~~~x + 1#w := BitVec.neg_eq_not_add x
/-- `Bv::sub` adds the negation. -/
theorem sub_eq (x y : BitVec w) : sub x y = x + -y := BitVec.sub_eq_add_neg x y
/-- `Bv::concat`: the upper part shifted, or the lower part. -/
theorem concat_eq (x : BitVec v) (y : BitVec w) :
    (concat x y).toNat = x.toNat * 2 ^ w + y.toNat := by
  rw [concat, BitVec.toNat_append, Nat.shiftLeft_eq, Nat.mul_comm,
    ← Nat.two_pow_add_eq_or_of_lt y.isLt]
/-- `Bv::extract`: a shift to the right, then the low bits. -/
theorem extract_eq (lo n : Nat) (x : BitVec w) :
    (extract lo n x).toNat = x.toNat / 2 ^ lo % 2 ^ n := by
  simp [extract, BitVec.extractLsb'_toNat, Nat.shiftRight_eq_div_pow]

/-! ## Quotients and remainders -/

/-- All ones for a divisor of 0. -/
def udiv (x y : BitVec w) : BitVec w := if y = 0#w then BitVec.allOnes w else x / y
/-- The dividend for a divisor of 0. -/
def urem (x y : BitVec w) : BitVec w := if y = 0#w then x else x % y
/-- `Bv::abs`. -/
def abs (x : BitVec w) : BitVec w := if x.msb then -x else x
def sdiv (x y : BitVec w) : BitVec w :=
  let q := udiv (abs x) (abs y)
  if x.msb = y.msb then q else -q
/-- The sign of the dividend. -/
def srem (x y : BitVec w) : BitVec w :=
  let r := urem (abs x) (abs y)
  if x.msb then -r else r
/-- The sign of the divisor. -/
def smod (x y : BitVec w) : BitVec w :=
  let u := urem (abs x) (abs y)
  if u = 0#w then u else
  match x.msb, y.msb with
  | false, false => u
  | true, false => -u + y
  | false, true => u + y
  | true, true => -u

theorem udiv_eq (x y : BitVec w) : udiv x y = x.smtUDiv y := by
  rw [udiv, BitVec.smtUDiv_eq]
theorem urem_eq (x y : BitVec w) : urem x y = x % y := by
  unfold urem; split
  · rename_i h; rw [h, BitVec.umod_zero]
  · rfl
theorem abs_eq (x : BitVec w) : abs x = x.abs := by rw [abs, BitVec.abs_eq]
theorem sdiv_eq (x y : BitVec w) : sdiv x y = x.smtSDiv y := by
  simp only [sdiv, udiv_eq, abs]
  rw [BitVec.smtSDiv_eq]
  cases x.msb <;> cases y.msb <;> simp
theorem srem_eq (x y : BitVec w) : srem x y = x.srem y := by
  simp only [srem, urem_eq, abs]
  rw [BitVec.srem_eq]
  cases x.msb <;> cases y.msb <;> simp
theorem smod_eq (x y : BitVec w) : smod x y = x.smod y := by
  simp only [smod, urem_eq, abs]
  rw [BitVec.smod_eq]
  cases x.msb <;> cases y.msb <;> simp <;> grind

/-! ## Shifts: 0, or copies of the sign, from the width on -/

def shl (x y : BitVec w) : BitVec w := if y.toNat < w then x <<< y.toNat else 0#w
def lshr (x y : BitVec w) : BitVec w := if y.toNat < w then x >>> y.toNat else 0#w
def ashr (x y : BitVec w) : BitVec w := if x.msb then ~~~lshr (~~~x) y else lshr x y

theorem shl_eq (x y : BitVec w) : shl x y = x <<< y := by
  unfold shl; split
  · rfl
  · rename_i h; rw [BitVec.shiftLeft_eq', BitVec.shiftLeft_eq_zero (by omega)]
theorem lshr_eq (x y : BitVec w) : lshr x y = x >>> y := by
  unfold lshr; split
  · rfl
  · rename_i h; rw [BitVec.ushiftRight_eq', BitVec.ushiftRight_eq_zero (by omega)]
theorem ashr_eq (x y : BitVec w) : ashr x y = x.sshiftRight' y := by
  rw [ashr, lshr_eq, lshr_eq, BitVec.sshiftRight']
  cases h : x.msb
  · simp [BitVec.sshiftRight_eq_of_msb_false h]
  · simp [BitVec.sshiftRight_eq_of_msb_true h]

/-! ## Comparisons: a result of 1 bit -/

def eq (x y : BitVec w) : BitVec 1 := BitVec.ofBool (x == y)
def ult (x y : BitVec w) : BitVec 1 := BitVec.ofBool (x.ult y)
def ule (x y : BitVec w) : BitVec 1 := BitVec.ofBool (!y.ult x)
/-- `Bv::slt` on the unsigned order and the signs. -/
def sltB (x y : BitVec w) : Bool := if x.msb = y.msb then x.ult y else x.msb
def slt (x y : BitVec w) : BitVec 1 := BitVec.ofBool (sltB x y)
def sle (x y : BitVec w) : BitVec 1 := BitVec.ofBool (!sltB y x)

theorem sltB_eq (x y : BitVec w) : sltB x y = x.slt y := by
  have hx := x.isLt
  have hy := y.isLt
  rw [Bool.eq_iff_iff, sltB, BitVec.slt, decide_eq_true_eq, BitVec.toInt_eq_msb_cond,
    BitVec.toInt_eq_msb_cond, BitVec.ult]
  cases x.msb <;> cases y.msb <;> simp only [] <;> simp [-Int.natCast_pow] <;> omega
theorem ule_eq (x y : BitVec w) : ule x y = BitVec.ofBool (x.ule y) := by
  rw [ule, BitVec.ule_eq_not_ult]
theorem sle_eq (x y : BitVec w) : sle x y = BitVec.ofBool (x.sle y) := by
  rw [sle, sltB_eq, BitVec.sle_eq_not_slt]

/-! ## If-then-else and sign extension -/

/-- The condition has 1 bit. -/
def ite (c : BitVec 1) (x y : BitVec w) : BitVec w := if c = 1#1 then x else y
/-- `Bv::sext`: zero extension, under two complements for a negative value. -/
def sext (n : Nat) (x : BitVec w) : BitVec n :=
  if x.msb then ~~~(~~~x).setWidth n else x.setWidth n

theorem sext_eq (n : Nat) (x : BitVec w) : sext n x = x.signExtend n := by
  unfold sext; split
  · rename_i h; exact (BitVec.signExtend_eq_not_setWidth_not_of_msb_true h).symm
  · rename_i h; exact (BitVec.signExtend_eq_setWidth_of_msb_false (by simpa using h)).symm

/-! ## Truth values -/

/-- A truth value is 0 or 1. -/
theorem bit1 (c : BitVec 1) : c = 0#1 ∨ c = 1#1 := by revert c; decide

@[simp] theorem ite_one (x y : BitVec w) : ite 1#1 x y = x := rfl
@[simp] theorem ite_zero (x y : BitVec w) : ite 0#1 x y = y := rfl

theorem eq_one (x y : BitVec w) : eq x y = 1#1 ↔ x = y := by
  unfold eq; cases h : x == y <;> simp_all
theorem ult_one (x y : BitVec w) : ult x y = 1#1 ↔ x.toNat < y.toNat := by
  unfold ult BitVec.ult; cases h : decide (x.toNat < y.toNat) <;> simp_all
theorem slt_one (x y : BitVec w) : slt x y = 1#1 ↔ x.toInt < y.toInt := by
  unfold slt; rw [sltB_eq]; unfold BitVec.slt
  cases h : decide (x.toInt < y.toInt) <;> simp_all

/-- Two truth values are equal when they are 1 together. -/
theorem bit_ext {a b : BitVec 1} (h : a = 1#1 ↔ b = 1#1) : a = b := by
  revert a b; decide
theorem and_one (a b : BitVec 1) : a &&& b = 1#1 ↔ a = 1#1 ∧ b = 1#1 := by revert a b; decide
theorem or_one (a b : BitVec 1) : a ||| b = 1#1 ↔ a = 1#1 ∨ b = 1#1 := by revert a b; decide
theorem not_one (a : BitVec 1) : ~~~a = 1#1 ↔ ¬a = 1#1 := by revert a; decide

/-- `complement` of `build.rs`: one of the terms is written as the complement of the other. -/
def Compl (x y : BitVec w) : Prop := x = ~~~y ∨ y = ~~~x

theorem Compl.eq {x y : BitVec w} (h : Compl x y) : y = ~~~x := by
  rcases h with rfl | h
  · simp
  · exact h

/-- The `flip` and `uninverted` of `build.rs`: a term, or its complement when `inv`. -/
def flip (inv : Bool) (x : BitVec w) : BitVec w := if inv then ~~~x else x

@[simp] theorem flip_false (x : BitVec w) : flip false x = x := rfl
@[simp] theorem flip_true (x : BitVec w) : flip true x = ~~~x := rfl

end ScBv
