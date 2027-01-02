import ScBlast.Gates
import ScLrat.Theorems
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! Each clause of a gate holds when the gate does, and `write` gives the sink such clauses only. -/

namespace ScBlast

/-- The literals of a clause. -/
def lits (c : blast.Clause) : List I32 := c.lits.val.take c.len.val

theorem satisfies_iff (a : Assignment) (k : List I32) : Satisfies a k ↔ ∃ l ∈ k, bit a l = true := by
  simp only [Satisfies, holds_iff]

theorem literals_spec (c : blast.Clause) (h : c.len.val ≤ 3) :
    blast.Clause.literals c ⦃ s => s.val = lits c ⦄ := by
  unfold blast.Clause.literals lits
  step as ⟨s, hs⟩
  rw [hs]; simp [List.slice, Array.to_slice]

/-- The clause holds for each assignment in which the gate does. -/
def ClauseOf (x : blast.Gate) (v : I32) (k : U32) (c : blast.Clause) : Prop :=
  c.len.val ≤ 3 ∧ k.val < 6 ∧
    ∀ a, a v.val.natAbs = output a v.val.natAbs x → Satisfies a (lits c)

theorem clause1_spec (x : I32) :
    blast.clause1 x ⦃ c => c.len.val ≤ 3 ∧ lits c = [x] ⦄ := by
  simp [blast.clause1, lits, Array.make]

theorem clause2_spec (x y : I32) :
    blast.clause2 x y ⦃ c => c.len.val ≤ 3 ∧ lits c = [x, y] ⦄ := by
  simp [blast.clause2, lits, Array.make]

theorem clause3_spec (x y z : I32) :
    blast.clause3 x y z ⦃ c => c.len.val ≤ 3 ∧ lits c = [x, y, z] ⦄ := by
  simp [blast.clause3, lits, Array.make]

/-- The negation of a literal that names a variable. -/
theorem neg_spec (l : I32) (h0 : l.val ≠ 0) (hm : l.val.natAbs ≤ 1073741824) :
    -. l ⦃ m => ∀ a, bit a m = !bit a l ⦄ := by
  have : l.val ≠ I32.min := by scalar_tac
  step as ⟨m, e⟩
  exact bit_neg _ h0 e

theorem clauseOf_intro {x : blast.Gate} {v : I32} {k : U32} {c : blast.Clause} {w : List I32}
    (hv : 0 < v.val) (hc : c.len.val ≤ 3 ∧ lits c = w) (hk : k.val < 6)
    (h : ∀ a, bit a v = output a v.val.natAbs x → ∃ l ∈ w, bit a l = true) :
    ∀ c', some c = some c' → ClauseOf x v k c' := by
  rintro _ ⟨⟩
  refine ⟨hc.1, hk, fun a ha => ?_⟩
  rw [satisfies_iff, hc.2]
  exact h a (by rw [← ha, bit, ite_eq_left hv])

/-- A clause of one gate: the negations `n`, then all values of the operands. -/
macro "clause" hv:ident n:ident* : tactic => `(tactic| (
  $[step with $n as ⟨m, e⟩]*
  first
  | step with clause3_spec as ⟨c, h1, h2⟩
  | step with clause2_spec as ⟨c, h1, h2⟩
  refine clauseOf_intro $hv ⟨h1, h2⟩ (by decide) fun a ha => ?_
  simp only [output] at ha
  simp only [List.mem_cons, List.not_mem_nil, or_false, exists_eq_or_imp, exists_eq_left, *]
  grind))

theorem clause_of_spec (x : blast.Gate) (v : I32) (k : U32) (hv : 0 < v.val)
    (hm : v.val ≤ 1073741824) (hx : Operands v.val.natAbs x) :
    blast.clause_of x v k ⦃ o => ∀ c, o = some c → ClauseOf x v k c ⦄ := by
  have nv := neg_spec v (by omega) (by omega)
  have n : ∀ l, Below v.val.natAbs l → -. l ⦃ m => ∀ a, bit a m = !bit a l ⦄ :=
    fun l h => neg_spec l h.1 (by have := h.2; omega)
  unfold blast.clause_of
  cases x
  case Input => simp
  case True =>
    simp only
    split
    · step with clause1_spec as ⟨c, h1, h2⟩
      exact clauseOf_intro hv ⟨h1, h2⟩ (by decide) fun a ha => by simpa [output] using ha
    · simp
  case And x y =>
    have n1 := n x hx.1
    have n2 := n y hx.2
    simp only
    split
    · clause hv nv
    · clause hv nv
    · clause hv n1 n2
    · simp
  case Xor x y =>
    have n1 := n x hx.1
    have n2 := n y hx.2
    simp only
    split
    · clause hv nv
    · clause hv nv n1 n2
    · clause hv n1
    · clause hv n2
    · simp
  case Ite x y z =>
    have n1 := n x hx.1
    have n2 := n y hx.2.1
    have n3 := n z hx.2.2
    simp only
    split
    · clause hv nv n1
    · clause hv n1 n2
    · clause hv nv
    · clause hv n3
    · clause hv nv
    · clause hv n2 n3
    · simp
  case Maj x y z =>
    have n1 := n x hx.1
    have n2 := n y hx.2.1
    have n3 := n z hx.2.2
    simp only
    split
    · clause hv nv
    · clause hv nv
    · clause hv nv
    · clause hv n1 n2
    · clause hv n1 n3
    · clause hv n2 n3
    · simp

/-- The clause holds for each assignment that fits the gates. -/
def Follows (g : blast.Gates) (k : List I32) : Prop := ∀ a, Fits g.gates.val a → Satisfies a k

theorem clause_spec (g : blast.Gates) (v k : U32) (hg : Inv g.gates.val) :
    blast.Gates.clause g v k ⦃ o => ∀ c, o = some c →
      c.len.val ≤ 3 ∧ k.val < 6 ∧ Follows g (lits c) ⦄ := by
  unfold blast.Gates.clause
  have hs := hg.small
  step as ⟨n, hn⟩
  have hn : n.val = v.val := by rw [hn, ScLrat.cast_usize]
  split
  · have hv : v.val < g.gates.val.length := by scalar_tac
    step as ⟨i, hi⟩
    have hi : i.val = v.val := by rw [hi, ScLrat.cast_usize]
    step as ⟨x, hx⟩
    step as ⟨l, hl⟩
    have hl : l.val = v.val := by rw [hl, cast_u32_i32 v (by omega)]
    have at_v : g.gates.val[v.val]? = some x := by
      rw [List.getElem?_eq_getElem hv]; simp [hx, hi]
    have ops := hg.ops _ _ at_v
    by_cases h0 : v.val = 0
    · have : x = .Input := by rw [h0, hg.zero] at at_v; exact (Option.some.inj at_v).symm
      simp [this, blast.clause_of]
    · apply WP.spec_mono (clause_of_spec x l k (by omega) (by omega) (by rw [hl]; exact ops))
      intro o ho c hc
      obtain ⟨h1, h2, h3⟩ := ho c hc
      refine ⟨h1, h2, fun a ha => h3 a ?_⟩
      rw [hl]; exact ha _ _ at_v
  · simp

/-- `clause` returns this clause of the gates. -/
def Written (g : blast.Gates) (k : List I32) : Prop :=
  ∃ v j c s, blast.Gates.clause g v j = ok (some c) ∧ blast.Clause.literals c = ok s ∧ k = s.val

/-- What holds after the sink took or refused more clauses of the gates. `Q` relates these clauses,
the last one first, to the state of the sink. -/
def Took {S : Type} (g : blast.Gates) (Q : List (List I32) → S → Prop) (s : S) : Prop :=
  ∃ W, Q W s ∧ ∀ k ∈ W, Written g k

/-- The sink returns and keeps `Q`. -/
def Keeps {S : Type} (T : blast.Sink S) (Q : List (List I32) → S → Prop) : Prop :=
  ∀ W s k, Q W s → T.clause s k ⦃ r => Q (k.val :: W) r.2 ⦄

/-- The value that a call returns, with the equation that says so. -/
theorem and_eq {α : Type} {m : Result α} {p : α → Prop} (h : m ⦃ x => p x ⦄) :
    m ⦃ x => m = ok x ∧ p x ⦄ := by
  obtain ⟨r, e⟩ := ScLrat.returns h
  have := ScLrat.of_spec h e
  rw [e]; exact (WP.spec_ok r).2 ⟨rfl, this⟩

theorem write_gate_spec {S : Type} (T : blast.Sink S) {Q} (hT : Keeps T Q) (g : blast.Gates)
    (v : U32) (s : S) (hg : Inv g.gates.val) (hs : Took g Q s) :
    blast.Gates.write_gate T g v s ⦃ r => Took g Q r.2 ⦄ := by
  unfold blast.Gates.write_gate blast.Gates.write_gate_loop
  apply loop.spec_decr_nat (measure := fun (k, _) => 6 - k.val) (inv := fun (_, s) => Took g Q s)
  · rintro ⟨k, s⟩ ⟨W, h1, h2⟩
    simp only at h1 h2 ⊢
    unfold blast.Gates.write_gate_loop.body
    step with and_eq (clause_spec g v k hg) as ⟨o, eo, ho⟩
    cases o with
    | none => simp only [WP.spec_ok]; exact ⟨W, h1, h2⟩
    | some c =>
      simp only
      step with and_eq (literals_spec c (ho c rfl).1) as ⟨l, el, _⟩
      obtain ⟨_, h4, _⟩ := ho c rfl
      step with hT W s l h1 as ⟨b, s', hs'⟩
      have new : Took g Q s' := ⟨_, hs', by
        intro m hm
        rcases List.mem_cons.1 hm with rfl | hm
        · exact ⟨v, k, c, l, eo, el, rfl⟩
        · exact h2 m hm⟩
      split
      · step as ⟨k', hk'⟩
        exact ⟨new, by omega⟩
      · simp only [WP.spec_ok]; exact new
  · exact hs

theorem write_spec {S : Type} (T : blast.Sink S) {Q} (hT : Keeps T Q) (g : blast.Gates)
    (vs : Slice U32) (s : S) (hg : Inv g.gates.val) (hs : Took g Q s) :
    blast.Gates.write T g vs s ⦃ r => Took g Q r.2 ⦄ := by
  unfold blast.Gates.write blast.Gates.write_loop
  apply loop.spec_decr_nat (measure := fun (_, i) => vs.val.length - i.val)
    (inv := fun (s, _) => Took g Q s)
  · rintro ⟨s, i⟩ hs
    simp only at hs ⊢
    unfold blast.Gates.write_loop.body
    dsimp only
    split
    · have hi : i.val < vs.val.length := by scalar_tac
      step as ⟨v, hv⟩
      step with write_gate_spec T hT g v s hg hs as ⟨r, s', hs'⟩
      cases r with
      | Err e =>
        simp [core.result.Result.Insts.CoreOpsTry.branch,
          core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
        exact hs'
      | Ok _ =>
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨i', hi'⟩
        exact ⟨hs', by omega⟩
    · simp only [WP.spec_ok]; exact hs
  · exact hs

end ScBlast
