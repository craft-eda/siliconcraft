import ScLrat.Arena
open Aeneas Aeneas.Std Result

/-! The functions that do not read the state of the checker. -/

namespace ScLrat

theorem forall_take_succ {α} {P : α → Prop} {l : List α} {i : Nat} (h : i < l.length) :
    (∀ x ∈ l.take (i + 1), P x) ↔ (∀ x ∈ l.take i, P x) ∧ P l[i] := by
  rw [List.take_add_one, List.getElem?_eq_getElem h]
  constructor
  · exact fun H => ⟨fun x hx => H x (List.mem_append_left _ hx), H _ (List.mem_append_right _ (by simp))⟩
  · rintro ⟨H1, H2⟩ x hx
    rcases List.mem_append.1 hx with h | h
    · exact H1 x h
    · simp at h; exact h ▸ H2

@[simp] theorem cast_usize (x : U32) : (UScalar.cast .Usize x).val = x.val := by
  simp

/-- Every code names an entry of the table of marks, and is none of the codes 0 and 1. -/
def InRange (n : Nat) (c : List U32) : Prop := ∀ x ∈ c, 2 ≤ x.val ∧ x.val < n

@[step]
theorem scan_spec (c f : Slice U32) (s : U32) (hc : InRange f.length c.val) :
    proved.scan c f s ⦃ r => match r with
      | .Conflict => ∀ x ∈ c.val, f.val[x.val]! = s
      | .Unit u => u ∈ c.val ∧ ∀ x ∈ c.val, x = u ∨ f.val[x.val]! = s
      | .Open => True ⦄ := by
  unfold proved.scan proved.scan_loop
  apply loop.spec_decr_nat (measure := fun (_, i) => c.length - i.val)
    (inv := fun (u, i) => i.val ≤ c.length ∧ (u.val ≠ 0 → u ∈ c.val) ∧
      ∀ x ∈ c.val.take i.val, x = u ∨ f.val[x.val]! = s)
  · rintro ⟨u, i⟩ ⟨h1, h2, h3⟩
    simp only
    unfold proved.scan_loop.body
    have hr : ∀ h : i.val < c.length, 2 ≤ (c.val[i.val]).val ∧ (c.val[i.val]).val < f.length :=
      fun h => hc _ (List.getElem_mem h)
    have next : ∀ (h : i.val < c.length) (u' : U32),
        (∀ x ∈ c.val.take i.val, x = u' ∨ f.val[x.val]! = s) →
        (c.val[i.val] = u' ∨ f.val[(c.val[i.val]).val]! = s) →
        ∀ x ∈ c.val.take (i.val + 1), x = u' ∨ f.val[x.val]! = s :=
      fun h u' a b => (forall_take_succ h).2 ⟨a, b⟩
    have done : ¬ i.val < c.length → c.val.take i.val = c.val := 
      fun h => List.take_of_length_le (by simpa using h)
    step*
    · have hi : i.val < c.length := by scalar_tac
      refine ⟨by scalar_tac, fun _ => code_post ▸ List.getElem_mem hi, ?_, by scalar_tac⟩
      rw [i4_post]
      refine next hi _ (fun x hx => ?_) (Or.inl code_post.symm)
      rcases h3 x hx with h | h
      · have := hc x (List.mem_of_mem_take hx)
        simp_all
      · exact Or.inr h
    · have hi : i.val < c.length := by scalar_tac
      refine ⟨by scalar_tac, h2, ?_, by scalar_tac⟩
      rw [i4_post]
      exact next hi _ h3 (Or.inl (UScalar.eq_of_val_eq (by simp_all)))
    · have hi : i.val < c.length := by scalar_tac
      refine ⟨by scalar_tac, h2, ?_, by scalar_tac⟩
      rw [i4_post]
      refine next hi _ h3 (Or.inr ?_)
      have := (hr hi).2
      exact UScalar.eq_of_val_eq (by simp_all)
    · rw [done (by scalar_tac)] at h3
      intro x hx
      have := hc x hx
      rcases h3 x hx with h | h
      · simp_all
      · exact h
  · simp

theorem cast_i32 (l : I32) (h : 0 ≤ l.val) : (IScalar.hcast .U32 l).val = l.val.natAbs := by
  rw [IScalar.hcast_val_eq]
  have : l.val ≤ I32.max := by scalar_tac
  simp [I32.max, I32.numBits] at *
  omega

@[step]
theorem encode_spec (l : I32) (v : U32) (hv : v.val ≤ 1073741824) :
    proved.encode l v ⦃ r => r.val = 0 ∨
      (2 ≤ r.val ∧ r.val < 2 * v.val + 2 ∧ ∀ a, CodeHolds a r ↔ Holds a l) ⦄ := by
  unfold proved.encode
  step*
  · have h0 : 0 < l.val := by scalar_tac
    have h1 := cast_i32 l (by omega)
    have h2 : r.val = 2 * l.val.natAbs := by simp_all
    refine Or.inr ⟨by omega, by scalar_tac, fun a => ?_⟩
    have h3 : r.val / 2 = l.val.natAbs := by omega
    have h4 : r.val % 2 = 0 := by omega
    simp [CodeHolds, Holds, h3, h4, h0]
  · intro h
    have h1 : l ≠ core.num.I32.MIN := by simpa using ‹(l != core.num.I32.MIN) = true›
    apply h1
    apply IScalar.eq_of_val_eq
    rw [h]
    simp [core.num.I32.MIN, I32.rMin, I32.min, I32.numBits]
  · have h0 : l.val < 0 := by scalar_tac
    have h1 := cast_i32 i (by omega)
    have h2 : r.val = 2 * l.val.natAbs + 1 := by
      rw [r_post, i1_post, v_post, h1, i_post, Int.natAbs_neg]
    refine Or.inr ⟨by omega, by scalar_tac, fun a => ?_⟩
    have h3 : r.val / 2 = l.val.natAbs := by omega
    have h4 : r.val % 2 = 1 := by omega
    have h5 : ¬ 0 < l.val := by omega
    simp [CodeHolds, Holds, h3, h4, h5]

@[step]
theorem negate_spec (x : U32) :
    proved.negate x ⦃ r => r.val = x.val ^^^ 1 ⦄ := by
  unfold proved.negate
  simp

end ScLrat
