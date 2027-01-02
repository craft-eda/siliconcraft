import Concat

/-!
# `normalize.rs`: sums and products as polynomials modulo `2^w`

`Mono` and the rows are those of the code: a product of atoms with exponents, and a coefficient. An
atom is a number, and `ρ` gives its value. The functions of the code are written again here as
functions on lists; the pool, the limits and the cost guard are left out, as they choose what is
done and never what is true. A term that a limit stops is an atom. An exponent that does not fit 32
bits stops the product in the code; here it is any number.
-/

namespace ScBv

variable {w v m k : Nat}

abbrev Mono := List (Nat × Nat)
abbrev Rows (w : Nat) := List (Mono × BitVec w)

def monoVal (ρ : Nat → BitVec w) : Mono → BitVec w
  | [] => 1#w
  | (a, e) :: m => ρ a ^ e * monoVal ρ m

def polyVal (ρ : Nat → BitVec w) : Rows w → BitVec w
  | [] => 0#w
  | (m, c) :: p => c * monoVal ρ m + polyVal ρ p

theorem bv_pow_add (x : BitVec w) (a b : Nat) : x ^ (a + b) = x ^ a * x ^ b := by
  induction b with
  | zero => rw [Nat.add_zero, BitVec.pow_zero, BitVec.mul_one]
  | succ b ih => rw [← Nat.add_assoc, BitVec.pow_succ, BitVec.pow_succ, ih, BitVec.mul_assoc]

theorem bv_pow_one (x : BitVec w) : x ^ 1 = x := by
  rw [BitVec.pow_succ, BitVec.pow_zero, BitVec.one_mul]

/-! ## Products of atoms: `times` -/

/-- The merge of two products in the order of their atoms. -/
def times : Mono → Mono → Mono
  | [], y => y
  | x, [] => x
  | (a, e) :: x, (b, f) :: y =>
    if a = b then (a, e + f) :: times x y
    else if a < b then (a, e) :: times x ((b, f) :: y)
    else (b, f) :: times ((a, e) :: x) y
termination_by x y => x.length + y.length

theorem times_val (ρ : Nat → BitVec w) (x y : Mono) :
    monoVal ρ (times x y) = monoVal ρ x * monoVal ρ y := by
  fun_induction times x y with
  | case1 y => simp [monoVal]
  | case2 x h => simp [monoVal]
  | case3 a e x f y ih => simp only [monoVal, ih, bv_pow_add]; grind
  | case4 a e x b f y h1 h2 ih => simp only [monoVal, ih]; grind
  | case5 a e x b f y h1 h2 ih => simp only [monoVal, ih]; grind

/-! ## `finish`: sorted rows with equal products are added, and a sum of 0 is dropped -/

theorem polyVal_append (ρ : Nat → BitVec w) (p q : Rows w) :
    polyVal ρ (p ++ q) = polyVal ρ p + polyVal ρ q := by
  induction p with
  | nil => simp [polyVal]
  | cons r p ih => simp only [List.cons_append, polyVal, ih, BitVec.add_assoc]

/-- The order of the rows is free. -/
theorem polyVal_perm (ρ : Nat → BitVec w) {p q : Rows w} (h : p.Perm q) :
    polyVal ρ p = polyVal ρ q := by
  induction h with
  | nil => rfl
  | cons r _ ih => simp only [polyVal, ih]
  | swap r s p => simp only [polyVal]; grind
  | trans _ _ h1 h2 => rw [h1, h2]

def pushRow (m : Mono) (c : BitVec w) (p : Rows w) : Rows w := if c = 0#w then p else (m, c) :: p

/-- The loop of `finish` with the product `m` and the sum `c` so far. -/
def combineFrom (m : Mono) (c : BitVec w) : Rows w → Rows w
  | [] => pushRow m c []
  | (n, d) :: p => if n = m then combineFrom m (c + d) p else pushRow m c (combineFrom n d p)

def combine : Rows w → Rows w
  | [] => []
  | (m, c) :: p => combineFrom m c p

theorem pushRow_val (ρ : Nat → BitVec w) (m : Mono) (c : BitVec w) (p : Rows w) :
    polyVal ρ (pushRow m c p) = c * monoVal ρ m + polyVal ρ p := by
  unfold pushRow; split
  · rename_i h; subst h; simp
  · rfl

theorem combineFrom_val (ρ : Nat → BitVec w) (p : Rows w) (m : Mono) (c : BitVec w) :
    polyVal ρ (combineFrom m c p) = c * monoVal ρ m + polyVal ρ p := by
  induction p generalizing m c with
  | nil => rw [combineFrom, pushRow_val]
  | cons r p ih =>
    obtain ⟨n, d⟩ := r
    unfold combineFrom; split
    · rename_i h; subst h
      rw [ih, polyVal, BitVec.add_mul, BitVec.add_assoc]
    · rw [pushRow_val, ih, polyVal]

/-- `finish` keeps the value, for any sort of the rows. -/
theorem finish_val (ρ : Nat → BitVec w) (p s : Rows w) (h : s.Perm p) :
    polyVal ρ (combine s) = polyVal ρ p := by
  rw [← polyVal_perm ρ h]
  cases s with
  | nil => rfl
  | cons r s => obtain ⟨m, c⟩ := r; rw [combine, combineFrom_val, polyVal]

/-- No row after `finish` has the coefficient 0. -/
theorem finish_nonzero (s : Rows w) : ∀ r ∈ combine s, r.2 ≠ 0#w := by
  have push : ∀ (m : Mono) (c : BitVec w) (p : Rows w), (∀ r ∈ p, r.2 ≠ 0#w) →
      ∀ r ∈ pushRow m c p, r.2 ≠ 0#w := by
    intro m c p h r hr
    unfold pushRow at hr; split at hr
    · exact h r hr
    · rename_i hc
      rcases List.mem_cons.1 hr with rfl | hr
      · exact hc
      · exact h r hr
  have from_ : ∀ (p : Rows w) (m : Mono) (c : BitVec w), ∀ r ∈ combineFrom m c p, r.2 ≠ 0#w := by
    intro p
    induction p with
    | nil => intro m c; exact push m c [] (by simp)
    | cons r p ih =>
      intro m c; unfold combineFrom; split
      · exact ih _ _
      · exact push _ _ _ (ih _ _)
  cases s with
  | nil => simp [combine]
  | cons r s => exact from_ s r.1 r.2

/-! ## `emit`, `product` and the polynomial of each operator -/

/-- `emit` with the factor `k`. -/
def scale (k : BitVec w) (p : Rows w) : Rows w := p.map fun r => (r.1, r.2 * k)

theorem scale_val (ρ : Nat → BitVec w) (k : BitVec w) (p : Rows w) :
    polyVal ρ (scale k p) = k * polyVal ρ p := by
  induction p with
  | nil => simp [scale, polyVal]
  | cons r p ih =>
    have : scale k (r :: p) = (r.1, r.2 * k) :: scale k p := rfl
    rw [this, polyVal, polyVal, ih]; grind

def product (p q : Rows w) : Rows w :=
  p.flatMap fun x => q.map fun y => (times x.1 y.1, x.2 * y.2)

theorem product_val (ρ : Nat → BitVec w) (p q : Rows w) :
    polyVal ρ (product p q) = polyVal ρ p * polyVal ρ q := by
  have row : ∀ x : Mono × BitVec w, polyVal ρ (q.map fun y => (times x.1 y.1, x.2 * y.2)) =
      x.2 * monoVal ρ x.1 * polyVal ρ q := by
    intro x
    induction q with
    | nil => simp [polyVal]
    | cons y q ih => simp only [List.map_cons, polyVal, ih, times_val]; grind
  induction p with
  | nil => simp [product, polyVal]
  | cons x p ih =>
    have : product (x :: p) q = (q.map fun y => (times x.1 y.1, x.2 * y.2)) ++ product p q := rfl
    rw [this, polyVal_append, row, ih, polyVal, BitVec.add_mul]

theorem not_eq_poly (x : BitVec w) : ~~~x = BitVec.allOnes w * x + BitVec.allOnes w := by
  rw [BV_MUL_ONES, ← BitVec.neg_one_eq_allOnes, BitVec.not_eq_neg_add, BitVec.sub_eq_add_neg]

/-- `shift_form`: the low bits of `x` above `k` zeros. -/
theorem shift_form (x : BitVec (m + k)) :
    extract 0 m x ++ 0#k = BitVec.twoPow (m + k) k * x := (twoPow_mul x).symm

/-- The terms that `poly` reads: `shl` is a term of the `shift_form`, by its number. -/
inductive Arith (w : Nat) where
  | atom (t : Nat)
  | const (c : BitVec w)
  | add (p q : Arith w)
  | mul (p q : Arith w)
  | not (p : Arith w)
  | shl (p : Arith w) (k : Nat)

def Arith.val (ρ : Nat → BitVec w) : Arith w → BitVec w
  | atom t => ρ t
  | const c => c
  | add p q => p.val ρ + q.val ρ
  | mul p q => p.val ρ * q.val ρ
  | not p => ~~~p.val ρ
  | shl p k => BitVec.twoPow w k * p.val ρ

/-- `compute`, with `sort` for the sort of `finish`. -/
def Arith.poly (sort : Rows w → Rows w) : Arith w → Rows w
  | atom t => combine (sort [([(t, 1)], 1#w)])
  | const c => combine (sort (if c = 0#w then [] else [([], c)]))
  | add p q => combine (sort (p.poly sort ++ q.poly sort))
  | mul p q => combine (sort (product (p.poly sort) (q.poly sort)))
  | not p => combine (sort (scale (BitVec.allOnes w) (p.poly sort) ++ [([], BitVec.allOnes w)]))
  | shl p k => combine (sort (scale (BitVec.twoPow w k) (p.poly sort)))

/-- The polynomial of a term has the value of the term. -/
theorem poly_val (sort : Rows w → Rows w) (hs : ∀ p, (sort p).Perm p) (ρ : Nat → BitVec w)
    (t : Arith w) : polyVal ρ (t.poly sort) = t.val ρ := by
  induction t with
  | atom t => rw [Arith.poly, finish_val _ _ _ (hs _)]; simp [polyVal, monoVal, Arith.val]
  | const c =>
    rw [Arith.poly, finish_val _ _ _ (hs _), Arith.val]
    split
    · rename_i h; rw [h]; rfl
    · simp [polyVal, monoVal]
  | add p q hp hq => rw [Arith.poly, finish_val _ _ _ (hs _), polyVal_append, hp, hq, Arith.val]
  | mul p q hp hq => rw [Arith.poly, finish_val _ _ _ (hs _), product_val, hp, hq, Arith.val]
  | not p hp =>
    rw [Arith.poly, finish_val _ _ _ (hs _), polyVal_append, scale_val, hp, Arith.val, not_eq_poly]
    simp [polyVal, monoVal]
  | shl p k hp => rw [Arith.poly, finish_val _ _ _ (hs _), scale_val, hp, Arith.val]

/-! ## `eq_new`: an equality by the polynomial of the difference -/

/-- `difference`: the rows of `x - y`. -/
theorem difference_val (ρ : Nat → BitVec w) (px py s : Rows w)
    (h : s.Perm (px ++ scale (BitVec.allOnes w) py)) :
    polyVal ρ (combine s) = polyVal ρ px - polyVal ρ py := by
  rw [finish_val _ _ _ h, polyVal_append, scale_val, BV_MUL_ONES, BitVec.sub_eq_add_neg]

theorem sub_zero_iff {x y : BitVec w} : x - y = 0#w ↔ x = y := by
  rw [BitVec.sub_eq_iff_eq_add, BitVec.zero_add]

/-- No rows: the two sides are equal. -/
theorem EQ_POLY_TRUE (ρ : Nat → BitVec w) (x y : BitVec w) (d : Rows w)
    (h : polyVal ρ d = x - y) (e : d = []) : eq x y = 1#1 := by
  subst e; rw [eq_one, ← sub_zero_iff, ← h]; rfl

/-- One row without atoms and a coefficient that is not 0, which `finish_nonzero` gives. -/
theorem EQ_POLY_FALSE (ρ : Nat → BitVec w) (x y c : BitVec w) (d : Rows w)
    (h : polyVal ρ d = x - y) (e : d = [([], c)]) (hc : c ≠ 0#w) : eq x y = 0#1 := by
  subst e; rw [eq_zero]; rintro rfl
  simp [polyVal, monoVal] at h
  exact hc h

/-- Rows times the inverse `k` of an odd coefficient `c` have the same zeros. -/
theorem EQ_POLY_ODD (ρ : Nat → BitVec w) (d : Rows w) (c : BitVec w) (hc : c.getLsbD 0 = true) :
    polyVal ρ (scale (inverse c) d) = 0#w ↔ polyVal ρ d = 0#w := by
  rw [scale_val, ← odd_cancel c _ _ hc, ← BitVec.mul_assoc, inverse_mul c hc]; simp

/-- The rows of `sides`: each row goes left, or right with the other sign. The code sends the
constant and the coefficients above half to the right (`right`); any choice will do. -/
def leftRows (right : Mono × BitVec w → Bool) (d : Rows w) : Rows w := d.filter fun r => !right r
def rightRows (right : Mono × BitVec w → Bool) (d : Rows w) : Rows w :=
  (d.filter right).map fun r => (r.1, -r.2)

theorem sides_val (ρ : Nat → BitVec w) (right : Mono × BitVec w → Bool) (d : Rows w) :
    polyVal ρ (leftRows right d) - polyVal ρ (rightRows right d) = polyVal ρ d := by
  induction d with
  | nil => simp [leftRows, rightRows, polyVal]
  | cons r d ih =>
    obtain ⟨m, c⟩ := r
    unfold leftRows rightRows at *
    cases h : right (m, c) <;> simp [h, polyVal, ← ih] <;> grind

/-- `eq_new` with `sides`: `x = y` is the equality of the two sides, for the rows of the difference
or those with the other sign (`neg`), after `EQ_POLY_ODD` or not. -/
theorem EQ_POLY_SIDES (ρ : Nat → BitVec w) (neg : Bool) (right : Mono × BitVec w → Bool)
    (x y : BitVec w) (d : Rows w) (h : polyVal ρ d = 0#w ↔ x - y = 0#w) :
    let d' := if neg then d.map fun r => (r.1, -r.2) else d
    eq (polyVal ρ (leftRows right d')) (polyVal ρ (rightRows right d')) = eq x y := by
  refine eq_congr ?_
  rw [← sub_zero_iff, sides_val, ← sub_zero_iff (x := x), ← h]
  have n : ∀ d : Rows w, polyVal ρ (d.map fun r => (r.1, -r.2)) = -polyVal ρ d := by
    intro d
    induction d with
    | nil => simp [polyVal]
    | cons r d ih => simp only [List.map_cons, polyVal, ih]; grind
  cases neg
  · simp
  · simp [n]

/-- `solve`: a variable `v` with an odd coefficient `c`, and the other rows `d`. -/
theorem SOLVE (ρ : Nat → BitVec w) (v : Nat) (x y c : BitVec w) (d : Rows w)
    (hc : c.getLsbD 0 = true) (h : polyVal ρ (([(v, 1)], c) :: d) = x - y) :
    x = y ↔ ρ v = polyVal ρ (scale (-inverse c) d) := by
  rw [← sub_zero_iff, ← h, scale_val, polyVal, ← odd_cancel c (ρ v) _ hc]
  simp only [monoVal, bv_pow_one, BitVec.mul_one]
  rw [BitVec.neg_mul, BitVec.mul_neg, ← BitVec.mul_assoc, inverse_mul c hc, BitVec.one_mul]
  constructor <;> intro h <;> grind

/-! ## `side`, `common_factor`, `quotient` and `monomial`: the terms written from the rows -/

/-- The loop of `monomial` for a power; `None` is a product that is still empty. -/
def powLoop (e : Nat) (base : BitVec w) (acc : Option (BitVec w)) : Option (BitVec w) :=
  if _h : e = 0 then acc else
  let acc := if e % 2 = 1 then some (match acc with | none => base | some r => r * base) else acc
  powLoop (e / 2) (base * base) acc
termination_by e
decreasing_by omega

theorem powLoop_val (e : Nat) (base : BitVec w) (acc : Option (BitVec w)) :
    (powLoop e base acc).getD 1#w = acc.getD 1#w * base ^ e := by
  induction e using Nat.strongRecOn generalizing base acc with
  | ind e ih =>
    unfold powLoop; split
    · rename_i h; subst h; simp
    · rename_i h
      have sq : ∀ n, (base * base) ^ n = base ^ (2 * n) := by
        intro n
        induction n with
        | zero => simp
        | succ n ih => rw [BitVec.pow_succ, ih, Nat.mul_succ, bv_pow_add,
            show base ^ 2 = base ^ 1 * base from BitVec.pow_succ, bv_pow_one]
      simp only
      rw [ih _ (by omega), sq]
      split
      · rename_i h1
        have : e = 1 + 2 * (e / 2) := by omega
        conv => rhs; rw [this, bv_pow_add, bv_pow_one]
        cases acc <;> simp [BitVec.mul_assoc]
      · rw [show 2 * (e / 2) = e by omega]

/-- `monomial`: the powers are multiplied from the left. -/
theorem monomial_val (ρ : Nat → BitVec w) (m : Mono) :
    m.foldl (fun r t => r * (powLoop t.2 (ρ t.1) none).getD 1#w) 1#w = monoVal ρ m := by
  have : ∀ (m : Mono) (a : BitVec w),
      m.foldl (fun r t => r * (powLoop t.2 (ρ t.1) none).getD 1#w) a = a * monoVal ρ m := by
    intro m
    induction m with
    | nil => simp [monoVal]
    | cons t m ih =>
      intro a; rw [List.foldl_cons, ih, powLoop_val, monoVal]; simp [BitVec.mul_assoc]
  rw [this]; simp

/-- The sum of `side`: the terms from the left, a coefficient 1 left out, the constant in front. -/
theorem SIDE_SUM (ρ : Nat → BitVec w) (d : Rows w) (konst : BitVec w) :
    konst + d.foldl (fun r t => r + if t.2 = 1#w then monoVal ρ t.1 else t.2 * monoVal ρ t.1) 0#w =
      polyVal ρ (([], konst) :: d) := by
  have : ∀ (d : Rows w) (a : BitVec w),
      d.foldl (fun r t => r + if t.2 = 1#w then monoVal ρ t.1 else t.2 * monoVal ρ t.1) a =
        a + polyVal ρ d := by
    intro d
    induction d with
    | nil => simp [polyVal]
    | cons t d ih =>
      intro a
      rw [List.foldl_cons, ih, polyVal, ← BitVec.add_assoc]
      congr 2; split
      · rename_i h; rw [h, BitVec.one_mul]
      · rfl
  rw [this, polyVal, monoVal]; simp

/-- The atoms of a product come in a strict order. -/
def Sorted (m : Mono) : Prop := m.Pairwise fun s t => s.1 < t.1

/-- The exponent of an atom, 0 when it is not there; the code finds it by binary search. -/
def expo (v : Nat) (m : Mono) : Nat := (m.lookup v).getD 0

/-- `quotient`. -/
def quotient (m g : Mono) : Mono :=
  m.filterMap fun t => if expo t.1 g < t.2 then some (t.1, t.2 - expo t.1 g) else none

/-- One step of `common_factor`. -/
def common (g m : Mono) : Mono := g.filterMap fun t => (m.lookup t.1).map fun e => (t.1, min t.2 e)

def commonFactor : List Mono → Mono
  | [] => []
  | m :: ms => ms.foldl common m

/-- `g` divides `m`. -/
def Divides (g m : Mono) : Prop := ∀ t ∈ g, ∃ e, (t.1, e) ∈ m ∧ t.2 ≤ e

theorem lookup_mem {m : Mono} {v e : Nat} (h : m.lookup v = some e) : (v, e) ∈ m := by
  induction m with
  | nil => simp at h
  | cons t m ih =>
    obtain ⟨a, f⟩ := t
    rw [List.lookup_cons] at h
    split at h
    · rename_i hv; simp at hv h; subst hv h; exact List.mem_cons_self
    · exact List.mem_cons_of_mem _ (ih h)

theorem common_sorted {g : Mono} (m : Mono) (h : Sorted g) : Sorted (common g m) := by
  unfold Sorted common
  rw [List.pairwise_filterMap]
  refine List.Pairwise.imp ?_ h
  intro s t hst a ha b hb
  simp only [Option.map_eq_some_iff] at ha hb
  obtain ⟨_, _, rfl⟩ := ha
  obtain ⟨_, _, rfl⟩ := hb
  exact hst

theorem common_left (g m : Mono) : Divides (common g m) g := by
  intro t ht
  obtain ⟨s, hs, h⟩ := List.mem_filterMap.1 ht
  simp only [Option.map_eq_some_iff] at h
  obtain ⟨e, _, rfl⟩ := h
  exact ⟨s.2, hs, Nat.min_le_left _ _⟩

theorem common_right (g m : Mono) : Divides (common g m) m := by
  intro t ht
  obtain ⟨s, hs, h⟩ := List.mem_filterMap.1 ht
  simp only [Option.map_eq_some_iff] at h
  obtain ⟨e, he, rfl⟩ := h
  exact ⟨e, lookup_mem he, Nat.min_le_right _ _⟩

theorem divides_trans {a b c : Mono} (h1 : Divides a b) (h2 : Divides b c) : Divides a c := by
  intro t ht
  obtain ⟨e, he, l⟩ := h1 t ht
  obtain ⟨f, hf, l'⟩ := h2 _ he
  exact ⟨f, hf, Nat.le_trans l l'⟩

/-- `common_factor` divides every product. -/
theorem commonFactor_spec (ms : List Mono) (h : ∀ m ∈ ms, Sorted m) :
    Sorted (commonFactor ms) ∧ ∀ m ∈ ms, Divides (commonFactor ms) m := by
  have step : ∀ (ms : List Mono) (g : Mono), Sorted g →
      Sorted (ms.foldl common g) ∧ Divides (ms.foldl common g) g ∧
      ∀ m ∈ ms, Divides (ms.foldl common g) m := by
    intro ms
    induction ms with
    | nil => intro g hg; exact ⟨hg, fun t ht => ⟨t.2, ht, Nat.le_refl _⟩, by simp⟩
    | cons m ms ih =>
      intro g hg
      obtain ⟨h1, h2, h3⟩ := ih (common g m) (common_sorted m hg)
      refine ⟨h1, divides_trans h2 (common_left g m), ?_⟩
      intro n hn
      rcases List.mem_cons.1 hn with rfl | hn
      · exact divides_trans h2 (common_right g n)
      · exact h3 n hn
  cases ms with
  | nil => exact ⟨List.Pairwise.nil, by simp⟩
  | cons m ms =>
    obtain ⟨h1, h2, h3⟩ := step ms m (h m List.mem_cons_self)
    refine ⟨h1, fun n hn => ?_⟩
    rcases List.mem_cons.1 hn with rfl | hn
    · exact h2
    · exact h3 n hn

theorem quotient_congr (m g g' : Mono) (h : ∀ t ∈ m, expo t.1 g = expo t.1 g') :
    quotient m g = quotient m g' := by
  induction m with
  | nil => rfl
  | cons t m ih =>
    have := ih fun t ht => h t (List.mem_cons_of_mem _ ht)
    unfold quotient at *
    rw [List.filterMap_cons, List.filterMap_cons, h t List.mem_cons_self, this]

theorem quotient_val (ρ : Nat → BitVec w) (m g : Mono) (hm : Sorted m) (hg : Sorted g)
    (h : Divides g m) : monoVal ρ g * monoVal ρ (quotient m g) = monoVal ρ m := by
  induction m generalizing g with
  | nil =>
    cases g with
    | nil => simp [quotient, monoVal]
    | cons t g => obtain ⟨e, he, _⟩ := h t List.mem_cons_self; simp at he
  | cons t m ih =>
    obtain ⟨a, e⟩ := t
    obtain ⟨hlt, hm'⟩ := List.pairwise_cons.1 hm
    -- The quotient of the rest sees only the atoms of the rest.
    by_cases c : ∃ f g', g = (a, f) :: g'
    · obtain ⟨f, g', rfl⟩ := c
      obtain ⟨hlg, hg'⟩ := List.pairwise_cons.1 hg
      have hle : f ≤ e := by
        obtain ⟨e', he', l⟩ := h (a, f) List.mem_cons_self
        rcases List.mem_cons.1 he' with q | q
        · simp at q; omega
        · have := hlt _ q; simp at this
      have hd : Divides g' m := by
        intro t ht
        obtain ⟨e', he', l⟩ := h t (List.mem_cons_of_mem _ ht)
        rcases List.mem_cons.1 he' with q | q
        · have := hlg t ht; simp at q; omega
        · exact ⟨e', q, l⟩
      have tail : quotient m ((a, f) :: g') = quotient m g' := by
        apply quotient_congr
        intro t ht
        have : (t.1 == a) = false := by have := hlt t ht; simp at this; simp; omega
        simp [expo, List.lookup_cons, this]
      have head : quotient ((a, e) :: m) ((a, f) :: g') =
          (if f < e then [(a, e - f)] else []) ++ quotient m g' := by
        rw [← tail]
        unfold quotient
        rw [List.filterMap_cons]
        by_cases l : f < e <;> simp [expo, l]
      rw [head, monoVal, monoVal, ← ih g' hm' hg' hd]
      split
      · rename_i l
        rw [show e = f + (e - f) by omega, bv_pow_add, show f + (e - f) - f = e - f by omega]
        simp only [List.cons_append, List.nil_append, monoVal]; grind
      · rw [show f = e by omega]; simp [BitVec.mul_assoc]
    · have out : ∀ t ∈ g, t.1 ≠ a := by
        intro t ht q
        cases g with
        | nil => simp at ht
        | cons s g' =>
          obtain ⟨hlg, _⟩ := List.pairwise_cons.1 hg
          obtain ⟨e', he', _⟩ := h s List.mem_cons_self
          have s1 : s.1 ≠ a := fun q => c ⟨s.2, g', by rw [← q]⟩
          have s2 : a < s.1 := by
            rcases List.mem_cons.1 he' with q | q
            · simp at q; exact absurd q.1 s1
            · exact hlt (s.1, e') q
          rcases List.mem_cons.1 ht with rfl | ht
          · exact s1 q
          · have := hlg t ht; omega
      have hd : Divides g m := by
        intro t ht
        obtain ⟨e', he', l⟩ := h t ht
        rcases List.mem_cons.1 he' with q | q
        · simp at q; exact absurd q.1 (out t ht)
        · exact ⟨e', q, l⟩
      have zero : expo a g = 0 := by
        unfold expo
        cases q : g.lookup a with
        | none => rfl
        | some e => exact absurd rfl (out _ (lookup_mem q))
      have head : quotient ((a, e) :: m) g = (if 0 < e then [(a, e)] else []) ++ quotient m g := by
        unfold quotient
        rw [List.filterMap_cons]
        by_cases l : 0 < e <;> simp [zero, l]
      rw [head, monoVal, ← ih g hm' hg hd]
      split
      · simp only [List.cons_append, List.nil_append, monoVal]; grind
      · rw [show e = 0 by omega]; simp

/-- `side` with a common factor taken out of all rows. -/
theorem SIDE_FACTOR (ρ : Nat → BitVec w) (d : Rows w) (h : ∀ r ∈ d, Sorted r.1) :
    let g := commonFactor (d.map (·.1))
    monoVal ρ g * polyVal ρ (d.map fun r => (quotient r.1 g, r.2)) = polyVal ρ d := by
  obtain ⟨hg, hd⟩ := commonFactor_spec (d.map (·.1)) (by
    intro m hm; obtain ⟨r, hr, rfl⟩ := List.mem_map.1 hm; exact h r hr)
  generalize commonFactor (d.map (·.1)) = g at *
  simp only
  have : ∀ r ∈ d, monoVal ρ g * monoVal ρ (quotient r.1 g) = monoVal ρ r.1 := fun r hr =>
    quotient_val ρ r.1 g (h r hr) hg (hd r.1 (List.mem_map_of_mem hr))
  clear hd h
  induction d with
  | nil => simp [polyVal]
  | cons r d ih =>
    simp only [List.map_cons, polyVal]
    rw [← this r List.mem_cons_self, ← ih (fun s hs => this s (List.mem_cons_of_mem _ hs))]
    grind

end ScBv
