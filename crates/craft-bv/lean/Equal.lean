import Order
import Inverse

/-!
# Rules of `build.rs`: `mk_eq`

The loop of the code over `(x, y)` and `(y, x)` is a pair of conclusions.
-/

namespace ScBv

variable {w v m k : Nat}

/-- Both orders of an equality. -/
theorem both {x y : BitVec w} {r : BitVec 1} (h : eq x y = r) : eq x y = r ∧ eq y x = r :=
  ⟨h, by rw [ordered_eq, h]⟩

theorem eq_zero (x y : BitVec w) : eq x y = 0#1 ↔ x ≠ y := by
  have : ∀ b : BitVec 1, b = 0#1 ↔ ¬b = 1#1 := by decide
  rw [this, eq_one]

/-- Equalities of the same truth value are equal. -/
theorem eq_congr {x y : BitVec w} {a b : BitVec v} (h : x = y ↔ a = b) : eq x y = eq a b :=
  bit_ext (by rw [eq_one, eq_one, h])

/-! ## `EQUAL_SPECIAL_CONST` and `EQUAL_TRUE` -/

theorem EQUAL_SPECIAL_CONST_BOOL (y : BitVec 1) : eq 1#1 y = y ∧ eq 0#1 y = ~~~y := by
  revert y; decide
/-- An equality of truth values after the rules. -/
theorem EQUAL_BOOL (x y : BitVec 1) : eq x y = ~~~(x ^^^ y) := by revert x y; decide
theorem EQUAL_TRUE (x : BitVec w) : eq x x = 1#1 := (eq_one x x).2 rfl

theorem EQUAL_SPECIAL_CONST_ZERO_XOR (p q : BitVec w) : eq 0#w (p ^^^ q) = eq p q := by
  refine eq_congr ?_
  rw [eq_comm, BitVec.xor_eq_zero_iff]
theorem EQUAL_SPECIAL_CONST_ONES_XNOR (p q : BitVec w) :
    eq (BitVec.allOnes w) (~~~(p ^^^ q)) = eq p q := by
  refine eq_congr ?_
  rw [← BitVec.xor_eq_zero_iff (x := p), ← BitVec.not_zero, BitVec.not_inj]; exact eq_comm

/-- The fold of `eq_push_ones` and `eq_runs`: the conjunction of a list. The code starts from the
first element, which is `conj_cons`. -/
def conj (l : List (BitVec 1)) : BitVec 1 := l.foldl (· &&& ·) 1#1

theorem conj_cons (e : BitVec 1) (l : List (BitVec 1)) : conj (e :: l) = l.foldl (· &&& ·) e := by
  rw [conj, List.foldl_cons]; congr 1; revert e; decide

theorem conj_one (l : List (BitVec 1)) : conj l = 1#1 ↔ ∀ e ∈ l, e = 1#1 := by
  have : ∀ (l : List (BitVec 1)) (a : BitVec 1),
      l.foldl (· &&& ·) a = 1#1 ↔ a = 1#1 ∧ ∀ e ∈ l, e = 1#1 := by
    intro l
    induction l with
    | nil => simp
    | cons b l ih => intro a; rw [List.foldl_cons, ih, and_one, List.forall_mem_cons, and_assoc]
  rw [conj, this]; simp

/-- A tree of conjunctions. -/
inductive AndTree (w : Nat) where
  | leaf (x : BitVec w)
  | and (p q : AndTree w)

namespace AndTree
def val : AndTree w → BitVec w
  | leaf x => x
  | and p q => p.val &&& q.val
def leaves : AndTree w → List (BitVec w)
  | leaf x => [x]
  | and p q => p.leaves ++ q.leaves

theorem val_ones (t : AndTree w) :
    t.val = BitVec.allOnes w ↔ ∀ x ∈ t.leaves, x = BitVec.allOnes w := by
  induction t with
  | leaf x => simp [val, leaves]
  | and p q hp hq =>
    simp only [val, leaves, List.mem_append, BitVec.and_eq_allOnes_iff, hp, hq]; grind
end AndTree

/-- `eq_push_ones`: `l` has the leaves of the tree, each at least once, in any order. -/
theorem EQUAL_SPECIAL_CONST_ONES_AND (t : AndTree w) (l : List (BitVec w))
    (h : ∀ x, x ∈ l ↔ x ∈ t.leaves) :
    eq (BitVec.allOnes w) t.val = conj (l.map (eq · (BitVec.allOnes w))) := by
  refine bit_ext ?_
  rw [eq_one, conj_one, eq_comm, t.val_ones]
  simp only [List.mem_map, forall_exists_index, and_imp, forall_apply_eq_imp_iff₂, eq_one, h]
theorem EQUAL_SPECIAL_CONST_ZERO_NAND (t : AndTree w) (l : List (BitVec w))
    (h : ∀ x, x ∈ l ↔ x ∈ t.leaves) :
    eq 0#w (~~~t.val) = conj (l.map (eq · (BitVec.allOnes w))) := by
  rw [← EQUAL_SPECIAL_CONST_ONES_AND t l h]
  refine eq_congr ?_
  rw [← BitVec.not_allOnes, BitVec.not_inj]

/-! ## `EQUAL_CONST`: `eq_runs` -/

/-- The number of bits equal to `b` from bit `n - 1` down. -/
def runLen (f : Nat → Bool) (b : Bool) : Nat → Nat
  | 0 => 0
  | n + 1 => if f n = b then runLen f b n + 1 else 0

theorem runLen_le (f : Nat → Bool) (b : Bool) (n : Nat) : runLen f b n ≤ n := by
  induction n with
  | zero => simp [runLen]
  | succ n ih => unfold runLen; split <;> omega

theorem runLen_bits (f : Nat → Bool) (b : Bool) (n i : Nat) (h1 : n - runLen f b n ≤ i)
    (h2 : i < n) : f i = b := by
  induction n with
  | zero => omega
  | succ n ih =>
    unfold runLen at h1
    split at h1
    · rename_i h
      rcases Nat.lt_or_ge i n with c | c
      · exact ih (by omega) c
      · rw [show i = n by omega, h]
    · omega

/-- The loop of `eq_runs` over the low `n` bits of the value, from the top: the lowest bit, the
length and the bit of each run. -/
def runs (f : Nat → Bool) : Nat → List (Nat × Nat × Bool)
  | 0 => []
  | n + 1 =>
    let cnt := runLen f (f n) (n + 1)
    (n + 1 - cnt, cnt, f n) :: runs f (n + 1 - cnt)
termination_by n => n
decreasing_by simp [runLen]; omega

theorem runs_spec (f : Nat → Bool) (n : Nat) :
    (∀ s ∈ runs f n, ∀ i, s.1 ≤ i → i < s.1 + s.2.1 → i < n ∧ f i = s.2.2) ∧
    (∀ i, i < n → ∃ s ∈ runs f n, s.1 ≤ i ∧ i < s.1 + s.2.1) := by
  induction n using Nat.strongRecOn with
  | ind n ih =>
    match n with
    | 0 => simp [runs]
    | n + 1 =>
      have hl := runLen_le f (f n) (n + 1)
      have hp : 0 < runLen f (f n) (n + 1) := by simp [runLen]
      have hb := runLen_bits f (f n) (n + 1)
      obtain ⟨ih1, ih2⟩ := ih (n + 1 - runLen f (f n) (n + 1)) (by omega)
      unfold runs
      generalize runLen f (f n) (n + 1) = c at *
      constructor
      · intro s hs i h1 h2
        rcases List.mem_cons.1 hs with rfl | hs
        · exact ⟨by simp at h1 h2; omega, hb i h1 (by simp at h1 h2; omega)⟩
        · have := ih1 s hs i h1 h2
          exact ⟨by omega, this.2⟩
      · intro i hi
        rcases Nat.lt_or_ge i (n + 1 - c) with h | h
        · obtain ⟨s, hs, hr⟩ := ih2 i h
          exact ⟨s, List.mem_cons_of_mem _ hs, hr⟩
        · exact ⟨_, List.mem_cons_self, h, by simp; omega⟩

/-- All ones or 0. -/
def fill (n : Nat) (b : Bool) : BitVec n := if b then BitVec.allOnes n else 0#n

theorem fill_eq (x : BitVec w) (lo n : Nat) (b : Bool) :
    eq (fill n b) (extract lo n x) = 1#1 ↔ ∀ i, lo ≤ i → i < lo + n → x.getLsbD i = b := by
  have hf : ∀ i, i < n → (fill n b).getLsbD i = b := by
    intro i hi; unfold fill; cases b <;> simp [hi]
  rw [eq_one]
  constructor
  · intro e i h1 h2
    have := congrArg (·.getLsbD (i - lo)) e
    simp only [hf _ (show i - lo < n by omega), extract, BitVec.getLsbD_extractLsb'] at this
    rw [show lo + (i - lo) = i by omega] at this
    simpa [show i - lo < n by omega] using this.symm
  · intro h
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    rw [hf i hi, extract, BitVec.getLsbD_extractLsb', h (lo + i) (by omega) (by omega)]
    simp [hi]

/-- The equalities of one run: a run of ones of an and, or of zeros of an or, is a run in each
operand; the other runs stay equalities with the operator on the parts. -/
def runParts (isAnd : Bool) (p q : BitVec w) (s : Nat × Nat × Bool) : List (BitVec 1) :=
  let ep := extract s.1 s.2.1 p
  let eq' := extract s.1 s.2.1 q
  let k := fill s.2.1 s.2.2
  if s.2.2 = isAnd then [eq k ep, eq k eq'] else
  [eq k (if isAnd then ep &&& eq' else ep ||| eq')]

theorem runParts_one (isAnd : Bool) (p q : BitVec w) (s : Nat × Nat × Bool) :
    (∀ e ∈ runParts isAnd p q s, e = 1#1) ↔ ∀ i, s.1 ≤ i → i < s.1 + s.2.1 →
      (if isAnd then p &&& q else p ||| q).getLsbD i = s.2.2 := by
  obtain ⟨lo, n, b⟩ := s
  have ha : extract lo n p &&& extract lo n q = extract lo n (p &&& q) :=
    BitVec.extractLsb'_and.symm
  have ho : extract lo n p ||| extract lo n q = extract lo n (p ||| q) :=
    BitVec.extractLsb'_or.symm
  cases isAnd <;> cases b <;>
    simp only [runParts, ha, ho, List.mem_cons, List.not_mem_nil, or_false, forall_eq_or_imp,
      forall_eq, fill_eq, ite_true, ite_false, reduceCtorEq, Bool.false_eq_true, BitVec.getLsbD_and,
      BitVec.getLsbD_or]
  all_goals grind

/-- `is_and`: `c` against `p & q`, else against `p | q`. The code does not call it for 0 and all
ones, for which it holds too. -/
theorem EQUAL_CONST (isAnd : Bool) (c p q : BitVec w) :
    eq c (if isAnd then p &&& q else p ||| q) =
      conj ((runs c.getLsbD w).flatMap (runParts isAnd p q)) := by
  refine bit_ext ?_
  obtain ⟨h1, h2⟩ := runs_spec c.getLsbD w
  rw [eq_one, conj_one]
  generalize hx : (if isAnd then p &&& q else p ||| q) = x
  have key := fun s => runParts_one isAnd p q s
  rw [hx] at key
  constructor
  · rintro rfl e he
    obtain ⟨s, hs, he⟩ := List.mem_flatMap.1 he
    exact (key s).2 (fun i a b => (h1 s hs i a b).2) e he
  · intro h
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    obtain ⟨s, hs, a, b⟩ := h2 i hi
    rw [(h1 s hs i a b).2]
    exact ((key s).1 (fun e he => h e (List.mem_flatMap.2 ⟨s, hs, he⟩)) i a b).symm

/-- The operands of an or as the code finds them: `~(u & v)` with `p = ~u` and `q = ~v`. -/
theorem EQUAL_CONST_NAND (c u v : BitVec w) :
    eq c (~~~(u &&& v)) = conj ((runs c.getLsbD w).flatMap (runParts false (~~~u) (~~~v))) := by
  rw [← EQUAL_CONST false c, BV_OR_ELIM]; simp

/-! ## A value against a sum, a product and a complement -/

theorem EQUAL_CONST_BV_ADD (c d z : BitVec w) : eq c (d + z) = eq (c - d) z := by
  refine eq_congr ?_
  rw [BitVec.sub_eq_iff_eq_add, BitVec.add_comm]
/-- `d.bit(0)` is the condition of the code. -/
theorem EQUAL_CONST_BV_MUL (c d z : BitVec w) (h : d.getLsbD 0 = true) :
    eq c (d * z) = eq (c * inverse d) z := by
  refine eq_congr ?_
  rw [← odd_cancel d (c * inverse d) z h, BitVec.mul_comm c, ← BitVec.mul_assoc, inverse_mul d h,
    BitVec.one_mul]
theorem EQUAL_CONST_BV_NOT (c q : BitVec w) : eq c (~~~q) = eq (~~~c) q := by
  refine eq_congr ?_
  constructor <;> rintro rfl <;> simp

/-! ## `EQUAL_ITE` -/

/-- Each side can be complemented on its own. The code also asks for a common branch. -/
theorem EQUAL_ITE (ip iq : Bool) (c : BitVec 1) (t0 e0 t1 e1 : BitVec w) :
    eq (flip ip (ite c t0 e0)) (flip iq (ite c t1 e1)) =
      ite c (eq (flip ip t0) (flip iq t1)) (eq (flip ip e0) (flip iq e1)) := by
  rcases bit1 c with rfl | rfl <;> rfl

/-! ## `EQUAL_FALSE`: `always_disequal` -/

/-- A term has at least one bit. -/
theorem EQUAL_FALSE_NOT (p q : BitVec w) (hw : 0 < w) (h : p = ~~~q) :
    eq p q = 0#1 ∧ eq q p = 0#1 := by
  refine both ((eq_zero _ _).2 ?_)
  rintro rfl
  have := congrArg (·.getLsbD 0) h
  simp [hw] at this

/-- `p` is a sum with a value that is not 0, or the complement of one (`inv`), and `q` the other
operand `o`, or its complement. -/
theorem EQUAL_FALSE_ADD (inv : Bool) (p00 p01 o q : BitVec w)
    (h : p00 ≠ 0#w ∧ o = p01 ∨ p01 ≠ 0#w ∧ o = p00)
    (hq : if inv then Compl o q else o = q) :
    eq (flip inv (p00 + p01)) q = 0#1 ∧ eq q (flip inv (p00 + p01)) = 0#1 := by
  have hq : q = flip inv o := by
    cases inv
    · exact (by simpa using hq : o = q).symm
    · exact Compl.eq (by simpa using hq)
  refine both ((eq_zero _ _).2 ?_)
  subst hq
  have hi : ∀ x y : BitVec w, flip inv x = flip inv y ↔ x = y := by
    intro x y; cases inv <;> simp [BitVec.not_inj]
  rw [Ne, hi]
  rcases h with ⟨h, rfl⟩ | ⟨h, rfl⟩ <;> intro e <;> apply h
  · exact BitVec.add_left_eq_self.1 e
  · exact BitVec.add_right_eq_self.1 e

/-- Two sums of one term `n` with different values, both complemented or none. -/
theorem EQUAL_FALSE_ADD_ADD (inv : Bool) (c0 c1 n s0 s1 : BitVec w)
    (h0 : s0 = c0 + n ∨ s0 = n + c0) (h1 : s1 = c1 + n ∨ s1 = n + c1) (h : c0 ≠ c1) :
    eq (flip inv s0) (flip inv s1) = 0#1 := by
  rw [eq_zero]
  have e0 : s0 = c0 + n := by rcases h0 with h | h <;> rw [h]; exact BitVec.add_comm _ _
  have e1 : s1 = c1 + n := by rcases h1 with h | h <;> rw [h]; exact BitVec.add_comm _ _
  subst e0 e1
  cases inv <;> simp [BitVec.not_inj, BitVec.add_left_inj, h]

theorem EQUAL_INV (p q : BitVec w) : eq (~~~p) (~~~q) = eq p q := eq_congr BitVec.not_inj

/-! ## `eq_arith` -/

theorem EQUAL_BV_ADD (a b q : BitVec w) :
    (a = q → eq (a + b) q = eq b 0#w ∧ eq q (a + b) = eq b 0#w) ∧
    (b = q → eq (a + b) q = eq a 0#w ∧ eq q (a + b) = eq a 0#w) := by
  constructor <;> rintro rfl <;> refine both (eq_congr ?_)
  · exact BitVec.add_right_eq_self
  · exact BitVec.add_left_eq_self

theorem EQUAL_BV_ADD_ADD (a b c d : BitVec w) :
    (a = c → eq (a + b) (c + d) = eq b d) ∧ (a = d → eq (a + b) (c + d) = eq b c) ∧
    (b = c → eq (a + b) (c + d) = eq a d) ∧ (b = d → eq (a + b) (c + d) = eq a c) := by
  refine ⟨?_, ?_, ?_, ?_⟩ <;> rintro rfl <;> refine eq_congr ?_ <;> constructor <;> grind

/-- `n = o + r` with the value 1 for `o`, in either operand of the sum. -/
theorem EQUAL_BV_SUB (u o r q : BitVec w) (ho : o = 1#w) :
    (eq (u + (o + r)) q = eq u (~~~r + q) ∧ eq q (u + (o + r)) = eq u (~~~r + q)) ∧
    (eq ((o + r) + u) q = eq u (~~~r + q) ∧ eq q ((o + r) + u) = eq u (~~~r + q)) := by
  rw [negated o r ho, BitVec.add_comm (-~~~r) u, and_self]
  refine both (eq_congr ?_)
  generalize ~~~r = b
  constructor
  · rintro rfl; grind
  · rintro rfl; grind

/-- `p = m0 * m1`, where `m0` and `m1` are `a / t` and `t` in one of the two orders. -/
theorem EQUAL_BV_MUL_UDIV_ZERO (a t m0 m1 : BitVec w)
    (h : m0 = udiv a t ∧ m1 = t ∨ m1 = udiv a t ∧ m0 = t) :
    eq (m0 * m1) 0#w = eq t 0#w ||| ult a t ∧ eq 0#w (m0 * m1) = eq t 0#w ||| ult a t := by
  have hm : m0 * m1 = udiv a t * t := by
    rcases h with ⟨rfl, rfl⟩ | ⟨rfl, rfl⟩
    · rfl
    · exact BitVec.mul_comm _ _
  rw [hm]
  refine both (bit_ext ?_)
  rw [eq_one, or_one, eq_one, ult_one]
  by_cases ht : t = 0#w
  · subst ht; simp
  · have h0 : 0 < t.toNat := by
      have : t.toNat ≠ 0 := fun e => ht (BitVec.eq_of_toNat_eq (by simpa using e))
      omega
    have hle : a.toNat / t.toNat * t.toNat ≤ a.toNat := Nat.div_mul_le_self _ _
    have hlt := a.isLt
    have e : (udiv a t * t).toNat = a.toNat / t.toNat * t.toNat := by
      rw [udiv, ite_eq_right ht, BitVec.toNat_mul, BitVec.toNat_udiv, Nat.mod_eq_of_lt (by omega)]
    rw [← BitVec.toNat_inj, e, BitVec.toNat_ofNat, Nat.zero_mod, Nat.mul_eq_zero,
      Nat.div_eq_zero_iff]
    simp only [ht, false_or]; omega

/-! ## `eq_ite_branch` -/

theorem one_or (b : BitVec 1) : 1#1 ||| b = 1#1 := by revert b; decide
theorem one_and (b : BitVec 1) : 1#1 &&& b = b := by revert b; decide

theorem EQUAL_ITE_SAME (c : BitVec 1) (t e q : BitVec w) :
    (t = q → eq (ite c t e) q = c ||| eq q e ∧ eq q (ite c t e) = c ||| eq q e) ∧
    (e = q → eq (ite c t e) q = ~~~c ||| eq q t ∧ eq q (ite c t e) = ~~~c ||| eq q t) := by
  constructor <;> rintro rfl <;> refine both ?_ <;> rcases bit1 c with rfl | rfl <;>
    simp [EQUAL_TRUE, one_or, ordered_eq]

/-- `p = ~(c ? t : e)`. A term has at least one bit. -/
theorem EQUAL_ITE_INVERTED (c : BitVec 1) (t e q : BitVec w) (hw : 0 < w) :
    (t = q → eq (~~~ite c t e) q = ~~~c &&& eq q (~~~e) ∧
      eq q (~~~ite c t e) = ~~~c &&& eq q (~~~e)) ∧
    (e = q → eq (~~~ite c t e) q = c &&& eq q (~~~t) ∧
      eq q (~~~ite c t e) = c &&& eq q (~~~t)) := by
  have n := fun x : BitVec w => (EQUAL_FALSE_NOT (~~~x) x hw rfl).1
  constructor <;> rintro rfl <;> refine both ?_ <;> rcases bit1 c with rfl | rfl
  · simpa [one_and] using ordered_eq _ _
  · simp [n]
  · simp [n]
  · simpa [one_and] using ordered_eq _ _

/-! ## `EQUAL_BV_UDIV1` -/

/-- `0 = ~0 / t` is false. -/
theorem EQUAL_BV_UDIV1 (t : BitVec w) (hw : 0 < w) :
    eq 0#w (udiv (BitVec.allOnes w) t) = 0#1 ∧ eq (udiv (BitVec.allOnes w) t) 0#w = 0#1 := by
  have hp : 1 < 2 ^ w := Nat.one_lt_two_pow (by omega)
  refine both ((eq_zero _ _).2 fun e => ?_)
  have e := congrArg BitVec.toNat e
  have ht := t.isLt
  unfold udiv at e
  split at e
  · simp at e; omega
  · rename_i h
    have h0 : t.toNat ≠ 0 := fun e => h (BitVec.eq_of_toNat_eq (by simpa using e))
    rw [BitVec.toNat_udiv, BitVec.toNat_allOnes] at e
    have := Nat.div_pos (a := 2 ^ w - 1) (b := t.toNat) (by omega) (by omega)
    simp at e; omega

end ScBv
