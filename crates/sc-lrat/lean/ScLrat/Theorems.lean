import ScLrat.Calls
open Aeneas Aeneas.Std Result

/-! The theorems about the checker. `ScLrat/Spec.lean` defines every word in them. -/

namespace ScLrat

theorem of_spec {α} {m : Result α} {p : α → Prop} {r : α} (h : m ⦃ x => p x ⦄) (e : m = ok r) :
    p r := by
  rw [e] at h; exact (WP.spec_ok r).1 h

theorem Implies.cons {F k} (n : List I32) (h : Implies F k) : Implies (n :: F) k :=
  fun a ha => h a (models_cons.1 ha).2

theorem Run.inv {F A c} (h : Run F A c) : Inv F c ∧ ∀ k ∈ A, Implies F k := by
  induction h with
  | new e => exact ⟨by have := of_spec (new_spec _) e; exact this, by simp⟩
  | add_problem _ e ih =>
    exact ⟨by have := of_spec (add_problem_spec _ _ ih.1) e; exact this, fun k hk => (ih.2 k hk).cons _⟩
  | add_problem_refused _ e ih => exact ⟨by have := of_spec (add_problem_spec _ _ ih.1) e; exact this, ih.2⟩
  | add_derived _ e ih =>
    have := of_spec (add_derived_spec _ _ _ _ ih.1) e
    refine ⟨this.1, fun k hk => ?_⟩
    rcases List.mem_cons.1 hk with h | h
    · exact h ▸ this.2 rfl
    · exact ih.2 k h
  | add_derived_refused _ e ih => exact ⟨(of_spec (add_derived_spec _ _ _ _ ih.1) e).1, ih.2⟩
  | follows _ e ih => exact ⟨(of_spec (follows_spec _ _ _ ih.1) e).1, ih.2⟩
  | delete _ e ih => exact ⟨by have := of_spec (delete_spec _ _ ih.1) e; exact this, ih.2⟩

theorem returns {α} {m : Result α} {p : α → Prop} (h : m ⦃ x => p x ⦄) : ∃ r, m = ok r := by
  cases m using Result.cases with
  | ret r => exact ⟨r, rfl⟩
  | div => exact ((WP.spec_div).1 h).elim
  | vis e k => exact ((WP.spec_vis e k).1 h).elim

/-- When the checker says that the problem is refuted, the clauses that it was given as the problem
have no satisfying assignment. -/
theorem refuted_sound {F A c} (h : Run F A c) (r : proved.Checker.is_refuted c = ok true) :
    Unsatisfiable F := by
  apply h.inv.1.refuted
  simpa [proved.Checker.is_refuted] using r

/-- Each clause that `add_derived` accepted follows from the problem. It stays so when the clause is
deleted or the problem gets more clauses. -/
theorem derived_sound {F A c k} (h : Run F A c) (hk : k ∈ A) : Implies F k := h.inv.2 k hk

/-- A clause for which `follows` answers `Ok` follows from the problem. -/
theorem follows_sound {F A c k hints c'} (h : Run F A c)
    (r : proved.Checker.follows c k hints = ok (.Ok (), c')) : Implies F k.val :=
  (of_spec (follows_spec _ _ _ h.inv.1) r).2 rfl

/-- Each call returns, whatever its arguments are: no panic, no overflow, no endless loop. -/
theorem calls_return {F A c} (h : Run F A c) :
    (∀ k, ∃ r, proved.Checker.add_problem c k = ok r) ∧
    (∀ id k hints, ∃ r, proved.Checker.add_derived c id k hints = ok r) ∧
    (∀ k hints, ∃ r, proved.Checker.follows c k hints = ok r) ∧
    (∀ ids, ∃ r, proved.Checker.delete c ids = ok r) ∧
    (∃ r, proved.Checker.next_id c = ok r) ∧
    (∃ r, proved.Checker.is_refuted c = ok r) :=
  ⟨fun k => returns (add_problem_spec _ k h.inv.1),
    fun id k hints => returns (add_derived_spec _ id k hints h.inv.1),
    fun k hints => returns (follows_spec _ k hints h.inv.1),
    fun ids => returns (delete_spec _ ids h.inv.1),
    returns (next_id_spec c), ⟨c.refuted, rfl⟩⟩

/-- `Checker.new` returns. -/
theorem new_returns (vars : U32) : ∃ r, proved.Checker.new vars = ok r := returns (new_spec vars)

end ScLrat

/-! The axioms are the three of Lean. The build fails when one of these messages changes. -/

/-- info: 'ScLrat.refuted_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScLrat.refuted_sound

/-- info: 'ScLrat.derived_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScLrat.derived_sound

/-- info: 'ScLrat.follows_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScLrat.follows_sound

/-- info: 'ScLrat.calls_return' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScLrat.calls_return

/-- info: 'ScLrat.new_returns' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScLrat.new_returns
