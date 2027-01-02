import Equal

/-!
# Rules of `build.rs`: `mk_ite`
-/

namespace ScBv

variable {w v m k : Nat}

theorem ITE_EVAL (x y : BitVec w) : ite 1#1 x y = x ∧ ite 0#1 x y = y := ⟨rfl, rfl⟩
theorem ITE_SAME (c : BitVec 1) (x : BitVec w) : ite c x x = x := by
  rcases bit1 c with rfl | rfl <;> rfl
/-- `Bool.cond_not` of Lean. -/
theorem ITE_NOT_COND (n : BitVec 1) (x y : BitVec w) : ite (~~~n) x y = ite n y x := by
  rcases bit1 n with rfl | rfl <;> rfl

/-! ## `ite_of_ite`: a branch that is an if-then-else, complemented when `inv` -/

theorem ITE_THEN_ITE1 (inv : Bool) (c : BitVec 1) (a b y : BitVec w) :
    ite c (flip inv (ite c a b)) y = ite c (flip inv a) y := by
  rcases bit1 c with rfl | rfl <;> rfl

/-- `matches_a`: `y` is `a`, or the complement of `a` when `inv`. -/
theorem ITE_THEN_ITE2 (inv : Bool) (c d : BitVec 1) (a b y : BitVec w)
    (h : if inv then Compl a y else a = y) :
    ite c (flip inv (ite d a b)) y = ite (c &&& ~~~d) (flip inv b) y := by
  have h : y = flip inv a := by
    cases inv
    · exact (by simpa using h : a = y).symm
    · exact Compl.eq (by simpa using h)
  subst h
  rcases bit1 c with rfl | rfl <;> rcases bit1 d with rfl | rfl <;> rfl

/-- `matches_b`. -/
theorem ITE_THEN_ITE3 (inv : Bool) (c d : BitVec 1) (a b y : BitVec w)
    (h : if inv then Compl b y else b = y) :
    ite c (flip inv (ite d a b)) y = ite (c &&& d) (flip inv a) y := by
  have h : y = flip inv b := by
    cases inv
    · exact (by simpa using h : b = y).symm
    · exact Compl.eq (by simpa using h)
  subst h
  rcases bit1 c with rfl | rfl <;> rcases bit1 d with rfl | rfl <;> rfl

theorem ITE_ELSE_ITE1 (inv : Bool) (c : BitVec 1) (a b x : BitVec w) :
    ite c x (flip inv (ite c a b)) = ite c x (flip inv b) := by
  rcases bit1 c with rfl | rfl <;> rfl

/-- `matches_a`. -/
theorem ITE_ELSE_ITE2 (inv : Bool) (c d : BitVec 1) (a b x : BitVec w)
    (h : if inv then Compl a x else a = x) :
    ite c x (flip inv (ite d a b)) = ite (~~~c &&& ~~~d) (flip inv b) x := by
  have h : x = flip inv a := by
    cases inv
    · exact (by simpa using h : a = x).symm
    · exact Compl.eq (by simpa using h)
  subst h
  rcases bit1 c with rfl | rfl <;> rcases bit1 d with rfl | rfl <;> rfl

/-- `matches_b`. -/
theorem ITE_ELSE_ITE3 (inv : Bool) (c d : BitVec 1) (a b x : BitVec w)
    (h : if inv then Compl b x else b = x) :
    ite c x (flip inv (ite d a b)) = ite (~~~c &&& d) (flip inv a) x := by
  have h : x = flip inv b := by
    cases inv
    · exact (by simpa using h : b = x).symm
    · exact Compl.eq (by simpa using h)
  subst h
  rcases bit1 c with rfl | rfl <;> rcases bit1 d with rfl | rfl <;> rfl

theorem ITE_BOOL (c x y : BitVec 1) : ite c x y = (~~~c ||| x) &&& (c ||| y) := by
  revert c x y; decide

/-! ## `ite_of_concats` and `ite_of_ops` -/

theorem flip_append (inv : Bool) (x : BitVec v) (y : BitVec w) :
    flip inv (x ++ y) = flip inv x ++ flip inv y := by
  cases inv
  · rfl
  · exact BitVec.not_append

/-- Each branch can be complemented on its own. The code also asks for a common part; then the
parts of the two branches have the same widths, as they do here. -/
theorem ITE_BV_CONCAT (ix iy : Bool) (c : BitVec 1) (xh yh : BitVec v) (xl yl : BitVec w) :
    ite c (flip ix (xh ++ xl)) (flip iy (yh ++ yl)) =
      ite c (flip ix xh) (flip iy yh) ++ ite c (flip ix xl) (flip iy yl) := by
  rw [flip_append, flip_append]
  rcases bit1 c with rfl | rfl <;> rfl

/-- The cases of `ite_of_ops` for any operator, and two more for one that commutes. -/
theorem ite_of_ops (f : BitVec w → BitVec w → BitVec w) (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (f t0 t1) (f e0 e1) = f t0 (ite c t1 e1)) ∧
    (t1 = e1 → ite c (f t0 t1) (f e0 e1) = f (ite c t0 e0) t1) ∧
    ((∀ x y, f x y = f y x) →
      (t0 = e1 → ite c (f t0 t1) (f e0 e1) = f t0 (ite c t1 e0)) ∧
      (t1 = e0 → ite c (f t0 t1) (f e0 e1) = f (ite c t0 e1) t1)) := by
  rcases bit1 c with rfl | rfl <;>
    refine ⟨?_, ?_, fun h => ⟨?_, ?_⟩⟩ <;> rintro rfl <;> first | rfl | exact h _ _

theorem ITE_BV_OP_ADD (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (t0 + t1) (e0 + e1) = t0 + ite c t1 e1) ∧
    (t1 = e1 → ite c (t0 + t1) (e0 + e1) = ite c t0 e0 + t1) ∧
    (t0 = e1 → ite c (t0 + t1) (e0 + e1) = t0 + ite c t1 e0) ∧
    (t1 = e0 → ite c (t0 + t1) (e0 + e1) = ite c t0 e1 + t1) :=
  let h := ite_of_ops (· + ·) c t0 t1 e0 e1
  ⟨h.1, h.2.1, h.2.2 BitVec.add_comm⟩
theorem ITE_BV_OP_AND (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (t0 &&& t1) (e0 &&& e1) = t0 &&& ite c t1 e1) ∧
    (t1 = e1 → ite c (t0 &&& t1) (e0 &&& e1) = ite c t0 e0 &&& t1) ∧
    (t0 = e1 → ite c (t0 &&& t1) (e0 &&& e1) = t0 &&& ite c t1 e0) ∧
    (t1 = e0 → ite c (t0 &&& t1) (e0 &&& e1) = ite c t0 e1 &&& t1) :=
  let h := ite_of_ops (· &&& ·) c t0 t1 e0 e1
  ⟨h.1, h.2.1, h.2.2 BitVec.and_comm⟩
theorem ITE_BV_OP_MUL (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (t0 * t1) (e0 * e1) = t0 * ite c t1 e1) ∧
    (t1 = e1 → ite c (t0 * t1) (e0 * e1) = ite c t0 e0 * t1) ∧
    (t0 = e1 → ite c (t0 * t1) (e0 * e1) = t0 * ite c t1 e0) ∧
    (t1 = e0 → ite c (t0 * t1) (e0 * e1) = ite c t0 e1 * t1) :=
  let h := ite_of_ops (· * ·) c t0 t1 e0 e1
  ⟨h.1, h.2.1, h.2.2 BitVec.mul_comm⟩
theorem ITE_BV_OP_UDIV (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (udiv t0 t1) (udiv e0 e1) = udiv t0 (ite c t1 e1)) ∧
    (t1 = e1 → ite c (udiv t0 t1) (udiv e0 e1) = udiv (ite c t0 e0) t1) :=
  let h := ite_of_ops udiv c t0 t1 e0 e1
  ⟨h.1, h.2.1⟩
theorem ITE_BV_OP_UREM (c : BitVec 1) (t0 t1 e0 e1 : BitVec w) :
    (t0 = e0 → ite c (urem t0 t1) (urem e0 e1) = urem t0 (ite c t1 e1)) ∧
    (t1 = e1 → ite c (urem t0 t1) (urem e0 e1) = urem (ite c t0 e0) t1) :=
  let h := ite_of_ops urem c t0 t1 e0 e1
  ⟨h.1, h.2.1⟩

end ScBv
