import Poly

/-!
# `wide.rs`: the remainder, bitwise operators as sums of conjunctions, and slices

The remainder rule is `urem_eq_sub` of `Arith.lean`.

## Bitwise operators

`x 0, .., x (n - 1)` are the variables, for any `n` (the code stops at `MAX_VARS`). A set of
variables is a number `s < 2^n` with a bit for each, as in the code.
-/

namespace ScBv

variable {w v m k n : Nat}

theorem WIDE_UREM (a b : BitVec w) : urem a b = a - b * udiv a b := urem_eq_sub a b

/-- A tree of bitwise operators. A leaf is a variable, or its complement when `neg`. -/
inductive Tree where
  | leaf (i : Nat) (neg : Bool)
  | not (p : Tree)
  | and (p q : Tree)
  | xor (p q : Tree)

namespace Tree
def val (x : Nat → BitVec w) : Tree → BitVec w
  | leaf i neg => flip neg (x i)
  | not p => ~~~p.val x
  | and p q => p.val x &&& q.val x
  | xor p q => p.val x ^^^ q.val x

/-- `table`: bit `j` is the value where variable `i` is bit `i` of `j`. -/
def table : Tree → Nat → Bool
  | leaf i neg, j => j.testBit i ^^ neg
  | not p, j => !p.table j
  | and p q, j => p.table j && q.table j
  | xor p q, j => p.table j ^^ q.table j

/-- The variables are among the first `n`. -/
def Below (n : Nat) : Tree → Prop
  | leaf i _ => i < n
  | not p => p.Below n
  | and p q => p.Below n ∧ q.Below n
  | xor p q => p.Below n ∧ q.Below n
end Tree

/-- The Moebius transform, by the loop of `bitwise`: pass `i` takes from each entry with bit `i`
the entry without it. An entry without bit `i` does not change in pass `i`. -/
def moebius (c : Nat → Int) : Nat → Nat → Int
  | 0, j => c j
  | i + 1, j => if j.testBit i then moebius c i j - moebius c i (j ^^^ 2 ^ i) else moebius c i j

/-- The conjunction of the variables of `s`; all ones for the empty set. -/
def conjOf (x : Nat → BitVec w) : Nat → Nat → BitVec w
  | 0, _ => BitVec.allOnes w
  | i + 1, s => if s.testBit i then conjOf x i s &&& x i else conjOf x i s

/-- The sum of `g 0 .. g (n - 1)`. -/
def sumTo (g : Nat → BitVec w) : Nat → BitVec w
  | 0 => 0#w
  | n + 1 => sumTo g n + g n

/-- The number of the row of the table at bit `p`. -/
def row (x : Nat → BitVec w) (p : Nat) : Nat → Nat
  | 0 => 0
  | i + 1 => row x p i + if (x i).getLsbD p then 2 ^ i else 0

theorem row_lt (x : Nat → BitVec w) (p n : Nat) : row x p n < 2 ^ n := by
  induction n with
  | zero => simp [row]
  | succ n ih => rw [row, Nat.pow_succ]; split <;> omega

theorem testBit_add_pow {s n i : Nat} (h : s < 2 ^ n) :
    (s + 2 ^ n).testBit i = (s.testBit i || decide (i = n)) := by
  rw [Nat.add_comm, ← Nat.mul_one (2 ^ n), Nat.two_pow_add_eq_or_of_lt h, Nat.testBit_or,
    Nat.mul_one, Nat.testBit_two_pow, Bool.or_comm]
  congr 1; rw [Bool.eq_iff_iff]; simp; omega

theorem row_bit (x : Nat → BitVec w) (p n i : Nat) (h : i < n) :
    (row x p n).testBit i = (x i).getLsbD p := by
  induction n with
  | zero => omega
  | succ n ih =>
    have l := row_lt x p n
    have top : (row x p n).testBit n = false := Nat.testBit_lt_two_pow l
    rw [row]
    rcases Nat.lt_or_ge i n with c | c
    · split
      · rw [testBit_add_pow l, ih c]; simp; omega
      · rw [Nat.add_zero, ih c]
    · have : i = n := by omega
      subst this
      split
      · rename_i hx; rw [testBit_add_pow l, hx]; simp
      · rename_i hx; rw [Nat.add_zero, top]; simpa using hx

/-- The value with the bits `f`. -/
def ofBits : (w : Nat) → (Nat → Bool) → BitVec w
  | 0, _ => 0#0
  | w + 1, f => BitVec.cons (f w) (ofBits w f)

theorem ofBits_get (f : Nat → Bool) (p : Nat) (h : p < w) : (ofBits w f).getLsbD p = f p := by
  induction w with
  | zero => omega
  | succ w ih =>
    rw [ofBits, BitVec.getLsbD_cons]
    split
    · rename_i e; rw [e]
    · exact ih (by omega)

theorem tree_bits (t : Tree) (x : Nat → BitVec w) (h : t.Below n) :
    t.val x = ofBits w fun p => t.table (row x p n) := by
  apply BitVec.eq_of_getLsbD_eq
  intro p hp
  rw [ofBits_get _ p hp]
  induction t with
  | leaf i neg =>
    simp only [Tree.val, Tree.table]
    rw [row_bit x p n i h]
    cases neg <;> simp [hp]
  | not t ih => simp [Tree.val, Tree.table, ← ih h, hp]
  | and t u iht ihu => simp [Tree.val, Tree.table, ← iht h.1, ← ihu h.2]
  | xor t u iht ihu => simp [Tree.val, Tree.table, ← iht h.1, ← ihu h.2]

theorem moebius_low (c : Nat → Int) {s : Nat} (h : s < 2 ^ n) :
    moebius c (n + 1) s = moebius c n s := by
  rw [moebius, Nat.testBit_lt_two_pow h, ite_eq_right (by decide)]

theorem add_pow_xor {s i : Nat} (h : s < 2 ^ n) (hi : i < n) :
    (s + 2 ^ n) ^^^ 2 ^ i = (s ^^^ 2 ^ i) + 2 ^ n := by
  have h' : s ^^^ 2 ^ i < 2 ^ n :=
    Nat.xor_lt_two_pow h (Nat.pow_lt_pow_right (by decide) hi)
  apply Nat.eq_of_testBit_eq
  intro j
  rw [Nat.testBit_xor, testBit_add_pow h, testBit_add_pow h', Nat.testBit_xor,
    Nat.testBit_two_pow]
  by_cases c : j = n
  · have t := Nat.testBit_lt_two_pow h
    subst c; simp [t]; omega
  · simp [c]

theorem moebius_shift (c : Nat → Int) {s i : Nat} (h : s < 2 ^ n) (hi : i ≤ n) :
    moebius c i (s + 2 ^ n) = moebius (fun j => c (j + 2 ^ n)) i s := by
  induction i generalizing s with
  | zero => rfl
  | succ i ih =>
    have h' : s ^^^ 2 ^ i < 2 ^ n :=
      Nat.xor_lt_two_pow h (Nat.pow_lt_pow_right (by decide) hi)
    rw [moebius, moebius, testBit_add_pow h, add_pow_xor h hi, ih h (by omega), ih h' (by omega)]
    simp [show i ≠ n by omega]

theorem moebius_high (c : Nat → Int) {s : Nat} (h : s < 2 ^ n) :
    moebius c (n + 1) (s + 2 ^ n) = moebius (fun j => c (j + 2 ^ n)) n s - moebius c n s := by
  have x : (s + 2 ^ n) ^^^ 2 ^ n = s := by
    apply Nat.eq_of_testBit_eq
    intro j
    have t := Nat.testBit_lt_two_pow h
    rw [Nat.testBit_xor, testBit_add_pow h, Nat.testBit_two_pow]
    by_cases e : j = n
    · subst e; simp [t]
    · simp [e, Ne.symm e]
  rw [moebius, testBit_add_pow h, x, moebius_shift c h (Nat.le_refl n)]; simp

theorem conjOf_low (x : Nat → BitVec w) {s : Nat} (h : s < 2 ^ n) :
    conjOf x (n + 1) s = conjOf x n s := by
  rw [conjOf, Nat.testBit_lt_two_pow h, ite_eq_right (by decide)]

theorem conjOf_high (x : Nat → BitVec w) {s : Nat} (h : s < 2 ^ n) :
    conjOf x (n + 1) (s + 2 ^ n) = conjOf x n s &&& x n := by
  have : ∀ i, i ≤ n → conjOf x i (s + 2 ^ n) = conjOf x i s := by
    intro i
    induction i with
    | zero => intro _; rfl
    | succ i ih =>
      intro hi
      rw [conjOf, conjOf, testBit_add_pow h, ih (by omega)]
      simp [show i ≠ n by omega]
  rw [conjOf, testBit_add_pow h, this n (Nat.le_refl n)]; simp

theorem sumTo_congr {f g : Nat → BitVec w} (h : ∀ i, i < n → f i = g i) :
    sumTo f n = sumTo g n := by
  induction n with
  | zero => rfl
  | succ n ih => rw [sumTo, sumTo, ih fun i hi => h i (by omega), h n (by omega)]

theorem sumTo_add (f : Nat → BitVec w) (a b : Nat) :
    sumTo f (a + b) = sumTo f a + sumTo (fun i => f (i + a)) b := by
  induction b with
  | zero => simp [sumTo]
  | succ b ih => rw [← Nat.add_assoc, sumTo, ih, sumTo, BitVec.add_assoc, Nat.add_comm a b]

theorem sumTo_sub (f g : Nat → BitVec w) :
    sumTo (fun i => f i - g i) n = sumTo f n - sumTo g n := by
  induction n with
  | zero => simp [sumTo]
  | succ n ih => simp only [sumTo, ih]; grind

theorem split_add (u x : BitVec w) : u = (u &&& x) + (u &&& ~~~x) := by
  rw [BitVec.add_eq_or_of_and_eq_zero _ _ (by bits)]; bits

theorem ofInt_sub (a b : Int) : BitVec.ofInt w (a - b) = BitVec.ofInt w a - BitVec.ofInt w b := by
  rw [Int.sub_eq_add_neg, BitVec.ofInt_add, BitVec.ofInt_neg, BitVec.sub_eq_add_neg]

theorem sub_mul (a b c : BitVec w) : (a - b) * c = a * c - b * c := by grind

/-- One more variable `x`: `f1` is the value where it is 1, and `f0` where it is 0. -/
theorem shannon (m x f f0 f1 : BitVec w) (h : f = (x &&& f1) ||| (~~~x &&& f0)) :
    m &&& f = (m &&& f0) + (((m &&& x) &&& f1) - ((m &&& x) &&& f0)) := by
  subst h
  have a1 : (m &&& ((x &&& f1) ||| (~~~x &&& f0))) &&& x = (m &&& x) &&& f1 := by bits
  have a2 : (m &&& ((x &&& f1) ||| (~~~x &&& f0))) &&& ~~~x = (m &&& f0) &&& ~~~x := by
    clear a1; bits
  have a3 : (m &&& f0) &&& x = (m &&& x) &&& f0 := by clear a1 a2; bits
  have e1 := split_add (m &&& ((x &&& f1) ||| (~~~x &&& f0))) x
  have e2 := split_add (m &&& f0) x
  rw [a1, a2] at e1
  rw [a3] at e2
  rw [e1]
  generalize (m &&& f0) &&& ~~~x = r at *
  rw [e2]
  generalize (m &&& x) &&& f0 = p
  generalize (m &&& x) &&& f1 = q
  clear a1 a2 a3 e1 e2
  grind

/-- The basis of conjunctions under a mask `m`, by induction over the variables. -/
theorem basis (x : Nat → BitVec w) (T : Nat → Bool) (m : BitVec w) (n : Nat) :
    m &&& ofBits w (fun p => T (row x p n)) =
      sumTo (fun s => BitVec.ofInt w (moebius (fun j => (T j).toInt) n s) * (m &&& conjOf x n s))
        (2 ^ n) := by
  induction n generalizing T m with
  | zero =>
    have : ofBits w (fun p => T (row x p 0)) = if T 0 then BitVec.allOnes w else 0#w := by
      apply BitVec.eq_of_getLsbD_eq
      intro p hp
      rw [ofBits_get _ p hp, row]
      cases T 0 <;> simp [hp]
    rw [this, Nat.pow_zero, sumTo, sumTo, moebius, conjOf]
    cases T 0 <;> simp
  | succ n ih =>
    have f : ofBits w (fun p => T (row x p (n + 1))) =
        (x n &&& ofBits w fun p => T (row x p n + 2 ^ n)) |||
          (~~~x n &&& ofBits w fun p => T (row x p n)) := by
      apply BitVec.eq_of_getLsbD_eq
      intro p hp
      simp only [BitVec.getLsbD_or, BitVec.getLsbD_and, BitVec.getLsbD_not, ofBits_get _ p hp, row]
      cases (x n).getLsbD p <;> simp [hp]
    rw [shannon m (x n) _ _ _ f, ih T m, ih T (m &&& x n), ih (fun j => T (j + 2 ^ n)) (m &&& x n),
      ← sumTo_sub, Nat.pow_succ, Nat.mul_two, sumTo_add]
    congr 1
    · exact sumTo_congr fun s hs => by rw [moebius_low _ hs, conjOf_low x hs]
    · refine sumTo_congr fun s hs => ?_
      rw [moebius_high _ hs, conjOf_high x hs, ofInt_sub, sub_mul]
      have : m &&& (conjOf x n s &&& x n) = (m &&& x n) &&& conjOf x n s := by bits
      rw [this]

/-- `bitwise`: a tree is the sum of the conjunctions of its variables with the Moebius transform of
its truth table as coefficients, for every number of variables and every width. -/
theorem WIDE_BITWISE (t : Tree) (x : Nat → BitVec w) (n : Nat) (h : t.Below n) :
    t.val x =
      sumTo (fun s => BitVec.ofInt w (moebius (fun j => (t.table j).toInt) n s) * conjOf x n s)
        (2 ^ n) := by
  rw [tree_bits t x h, ← BitVec.allOnes_and (x := ofBits w _), basis]
  exact sumTo_congr fun s _ => by rw [BitVec.allOnes_and]

/-- `signed`: a coefficient as a value, from its size and its sign. -/
theorem WIDE_SIGNED (c : Int) :
    (if c < 0 then -BitVec.ofNat w c.natAbs else BitVec.ofNat w c.natAbs) = BitVec.ofInt w c := by
  split
  · rw [← BitVec.ofInt_natCast, ← BitVec.ofInt_neg]; congr 1; omega
  · rw [← BitVec.ofInt_natCast]; congr 1; omega

/-- The row of the empty set: a constant, as all ones is -1. -/
theorem WIDE_BITWISE_CONST (x : Nat → BitVec w) (c : BitVec w) (n : Nat) :
    c * conjOf x n 0 = -c := by
  have : conjOf x n 0 = BitVec.allOnes w := by
    induction n with
    | zero => rfl
    | succ n ih => rw [conjOf, ih]; simp
  rw [this, BitVec.mul_comm, BV_MUL_ONES]

/-- The row of a variable that is the complement of the leaf `l`. -/
theorem WIDE_BITWISE_NEG (c l : BitVec w) : c * ~~~l = -c * l + -c := by
  rw [BitVec.not_eq_neg_add]; grind

/-- `complement`: the rows of `-p - 1`. The constant comes first when there is one. -/
def complementRows : Rows w → Rows w
  | ([], k) :: d => (if k = BitVec.allOnes w then [] else [([], ~~~k)]) ++
      d.map fun r => (r.1, -r.2)
  | d => ([], BitVec.allOnes w) :: d.map fun r => (r.1, -r.2)

theorem WIDE_COMPLEMENT (ρ : Nat → BitVec w) (d : Rows w) :
    polyVal ρ (complementRows d) = ~~~polyVal ρ d := by
  have n : ∀ d : Rows w, polyVal ρ (d.map fun r => (r.1, -r.2)) = -polyVal ρ d := by
    intro d
    induction d with
    | nil => simp [polyVal]
    | cons r d ih => simp only [List.map_cons, polyVal, ih]; grind
  unfold complementRows
  split
  · rename_i k d
    simp only [polyVal_append, n, polyVal, monoVal, BitVec.mul_one, BitVec.not_eq_neg_add]
    generalize polyVal ρ d = q
    clear n
    split
    · rename_i h; subst h
      simp only [polyVal, ← BitVec.neg_one_eq_allOnes]; grind
    · simp only [polyVal, monoVal]; grind
  · simp only [polyVal, n, monoVal, BitVec.not_eq_neg_add, ← BitVec.neg_one_eq_allOnes]
    generalize polyVal ρ _ = q
    clear n
    grind

/-! ## Slices: `lift` and the concatenation with a constant -/

/-- `l` is a term of a wider width whose low bits are `h`. -/
def Low (l : BitVec w) (h : BitVec n) : Prop := extract 0 n l = h

/-- `concat(h, c)` is `2^k * l + c`. -/
theorem WIDE_SLICE (h : BitVec m) (c : BitVec k) (l : BitVec (m + k)) (hl : Low l h) :
    h ++ c = BitVec.twoPow (m + k) k * l + c.setWidth (m + k) := by
  rw [twoPow_mul, show extract 0 m l = h from hl]
  apply BitVec.eq_of_toNat_eq
  have hc := c.isLt
  have hh := (h ++ c).isLt
  rw [concat_eq] at hh
  rw [BitVec.toNat_add, concat_eq, concat_eq, BitVec.toNat_setWidth, BitVec.toNat_ofNat,
    Nat.zero_mod, Nat.add_zero, Nat.add_mod_mod, Nat.mod_eq_of_lt hh]

theorem LIFT_SAME (h : BitVec w) : Low h h := BV_EXTRACT_FULL h
/-- A constant, by `Bv::resize`. -/
theorem LIFT_CONST (h : BitVec n) (hw : n ≤ w) : Low (h.setWidth w) h := by
  unfold Low
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  simp [extract, hi]; omega
theorem LIFT_EXTRACT (x : BitVec v) (lo : Nat) (hn : n ≤ w) (hw : lo + w ≤ v) :
    Low (extract lo w x) (extract lo n x) := by
  have := BV_EXTRACT_EXTRACT (lo := 0) (n := n) false x hw (by omega)
  unfold Low; simpa using this
theorem LIFT_NOT (p : BitVec w) (x : BitVec n) (hn : n ≤ w) (h : Low p x) : Low (~~~p) (~~~x) := by
  unfold Low at *; rw [extract_not p (by omega), h]
theorem LIFT_ADD (p q : BitVec w) (x y : BitVec n) (hn : n ≤ w) (hp : Low p x) (hq : Low q y) :
    Low (p + q) (x + y) := by
  unfold Low at *; rw [extract_add p q hn, hp, hq]
theorem LIFT_MUL (p q : BitVec w) (x y : BitVec n) (hn : n ≤ w) (hp : Low p x) (hq : Low q y) :
    Low (p * q) (x * y) := by
  unfold Low at *; rw [extract_mul p q hn, hp, hq]
theorem LIFT_AND (p q : BitVec w) (x y : BitVec n) (hp : Low p x) (hq : Low q y) :
    Low (p &&& q) (x &&& y) := by
  unfold Low at *; rw [← hp, ← hq]; exact BitVec.extractLsb'_and
theorem LIFT_XOR (p q : BitVec w) (x y : BitVec n) (hp : Low p x) (hq : Low q y) :
    Low (p ^^^ q) (x ^^^ y) := by
  unfold Low at *; rw [← hp, ← hq]; exact BitVec.extractLsb'_xor
theorem LIFT_ITE (c : BitVec 1) (p q : BitVec w) (x y : BitVec n) (hp : Low p x) (hq : Low q y) :
    Low (ite c p q) (ite c x y) := by
  rcases bit1 c with rfl | rfl
  · exact hq
  · exact hp
/-- The lower operand stays, the upper one is lifted. -/
theorem LIFT_CONCAT (p : BitVec v) (x : BitVec n) (y : BitVec k) (hp : Low p x) :
    Low (p ++ y) (x ++ y) := by
  have := BV_EXTRACT_CONCAT (m := n) false p y
  unfold Low at *
  simp only [flip_false] at this
  rw [this, hp]
/-- Any other term gets zeros on top. -/
theorem LIFT_ZERO (h : BitVec n) : Low (0#k ++ h) h := by
  have := BV_EXTRACT_CONCAT_LOW (lo := 0) (n := n) false (0#k) h (by omega)
  simp only [flip_false] at this
  exact this.trans (BV_EXTRACT_FULL h)

end ScBv
