import ScBlast.Bits
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! The shifts by the value of a word. -/

namespace ScBlast

/-- The bit `j` of `x`, moved `n` places down with the value of `f` from above. -/
def moved (a : Assignment) (x : List I32) (f : I32) (n j : Nat) : Bool :=
  if j + n < x.length then bitAt a x (j + n) else bit a f

theorem reversed_spec (x : Slice I32) : blast.reversed x ⦃ z => z.val = x.val.reverse ⦄ := by
  unfold blast.reversed blast.reversed_loop
  apply loop.spec_decr_nat (measure := fun (_, i) => i.val)
    (inv := fun (w, i) => i.val ≤ x.val.length ∧ w.val = (x.val.drop i.val).reverse)
  · rintro ⟨w, i⟩ ⟨hi, hw⟩
    simp only at hi hw ⊢
    unfold blast.reversed_loop.body
    have hm : x.val.length ≤ Usize.max := x.property
    split
    · have : 0 < i.val := by scalar_tac
      step as ⟨k, hk⟩
      have h : k.val < x.val.length := by omega
      step as ⟨l, hl⟩
      step as ⟨w', hw'⟩
      refine ⟨by omega, ?_, by omega⟩
      have : i.val = k.val + 1 := by omega
      rw [hw', hw, List.drop_eq_getElem_cons h, List.reverse_cons, this, hl]
    · have : i.val = 0 := by scalar_tac
      simp only [WP.spec_ok]
      rw [hw, this, List.drop_zero]
  · simp

theorem bitAt_reverse (a : Assignment) (x : List I32) (j : Nat) (h : j < x.length) :
    bitAt a x.reverse j = bitAt a x (x.length - 1 - j) := by
  simp [bitAt, List.getElem?_reverse h]

theorem stage_spec (g : blast.Gates) (x : Slice I32) (b : I32) (s : Usize) (f : I32)
    (hg : Inv g.gates.val) :
    blast.Gates.stage g x b s f ⦃ GivesWord g x.val.length fun a z => ∀ j < x.val.length,
      bitAt a z j = if bit a b then moved a x.val f s.val j else bitAt a x.val j ⦄ := by
  unfold blast.Gates.stage blast.Gates.stage_loop
  apply loop.spec_decr_nat (measure := fun (_, _, i) => x.val.length - i.val)
    (inv := fun (d, w, i) => i.val ≤ x.val.length ∧ Grown g d ∧ w.val.length = i.val ∧
      ∀ a, Fits d.gates.val a → ∀ j < i.val,
        bitAt a w.val j = if bit a b then moved a x.val f s.val j else bitAt a x.val j)
  · rintro ⟨d, w, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.stage_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      step as ⟨m, hm⟩
      have from_spec : (if s < m then do
            let i4 ← i + s
            Slice.index_usize x i4
          else ok f) ⦃ l => ∀ a, bit a l = moved a x.val f s.val i.val ⦄ := by
        split
        · have h2 : i.val + s.val < x.val.length := by scalar_tac
          step as ⟨k, hk⟩
          have h3 : k.val < x.val.length := by omega
          step as ⟨l, hl⟩
          rw [moved, ite_eq_left h2, ← hk, bitAt_lt _ h3, hl]
        · have h2 : ¬ i.val + s.val < x.val.length := by scalar_tac
          simp only [WP.spec_ok]
          intro a
          rw [moved, ite_eq_right h2]
      step with from_spec as ⟨l, hl'⟩
      step as ⟨p, hp⟩
      step with ite_spec d b l p hd.inv as ⟨r, d', hr⟩
      obtain ⟨k, hr⟩ := hr
      cases r with
      | Err e => refused (hd.trans k)
      | Ok o =>
      obtain ⟨_, hr⟩ := hr o rfl
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step as ⟨w', hw'⟩
      step as ⟨i', hi'⟩
      refine ⟨by omega, hd.trans k, by rw [hw', hi']; simp [hl], fun a ha j hj => ?_, by omega⟩
      rw [hw', bitAt_concat a _ _ _ (by omega), hl]
      split
      · subst j
        rw [hr a ha]
        simp only
        rw [hl' a, bitAt_lt a h1, hp]
      · exact hv a (k.fits ha) j (by omega)
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      exact ⟨by omega, fun a ha => h1 ▸ hv a ha⟩
  · exact ⟨Nat.zero_le _, Grown.refl hg, rfl, by simp⟩

/-- What holds after the stages for the lowest `i` bits of `y`, whose value is `n`. -/
structure Shifted (a : Assignment) (x : List I32) (f : I32) (w : List I32) (far : I32)
    (s n : Nat) : Prop where
  near : s < x.length → bit a far = false
  over : bit a far = true → x.length ≤ n
  bits : bit a far = false → ∀ j < x.length, bitAt a w j = moved a x f n j

theorem shift_right_spec (g : blast.Gates) (x y : Slice I32) (f : I32) (hg : Inv g.gates.val) :
    blast.Gates.shift_right g x y f ⦃ GivesWord g x.val.length fun a z => ∀ j < x.val.length,
      bitAt a z j = moved a x.val f (value a y.val) j ⦄ := by
  unfold blast.Gates.shift_right blast.Gates.shift_right_loop
  have hu := ScLrat.usize_ge
  have hm := max_vars_usize
  dsimp only
  step as ⟨m, e⟩
  split
  · simp only [WP.spec_ok]; exact givesWord_err (Grown.refl hg)
  have hx : x.val.length ≤ 1073741824 := by scalar_tac
  step with to_vec_spec as ⟨v, hv⟩
  apply loop.spec_decr_nat (measure := fun (_, _, _, _, i) => y.val.length - i.val)
    (inv := fun (d, w, far, s, i) => i.val ≤ y.val.length ∧ Grown g d ∧
      w.val.length = x.val.length ∧ s.val ≤ 2 ^ i.val ∧ (s.val < x.val.length → s.val = 2 ^ i.val) ∧
      ∀ a, Fits d.gates.val a →
        Shifted a x.val f w.val far s.val (value a (y.val.take i.val)))
  · rintro ⟨d, w, far, s, i⟩ ⟨hi, hd, hl, hs, hs', hv⟩
    simp only at hi hd hl hs hs' hv ⊢
    unfold blast.Gates.shift_right_loop.body
    dsimp only
    have dw : (alloc.vec.Vec.deref w).val = w.val := by simp [alloc.vec.Vec.deref]
    split
    · have h1 : i.val < y.val.length := by scalar_tac
      split
      · have h2 : s.val < x.val.length := by scalar_tac
        have hp := hs' h2
        step as ⟨b, hb⟩
        step with stage_spec d _ b s f hd.inv as ⟨r, d', hr⟩
        obtain ⟨k, hr⟩ := hr
        cases r with
        | Err e => refused (hd.trans k)
        | Ok z =>
        obtain ⟨l1, hr⟩ := hr z rfl
        rw [dw] at l1 hr
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨s', hs1⟩
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd.trans k, by omega, by rw [hs1, hi', pow_succ]; omega,
          fun _ => by rw [hs1, hi', pow_succ, hp], fun a ha => ?_, by omega⟩
        have old := hv a (k.fits ha)
        have n := old.near h2
        refine ⟨fun _ => n, fun h => (by rw [n] at h; cases h), fun _ j hj => ?_⟩
        rw [hr a ha j (by omega), hi', value_take _ _ _ h1, ← hb, ← hp]
        cases bit a b
        · simp [old.bits n j hj]
        · simp only [moved, hl, Bool.toNat_true, ite_true, Nat.mul_one]
          split
          · rw [old.bits n _ ‹_›, moved]
            simp only [Nat.add_assoc, Nat.add_comm s.val]
          · rw [ite_eq_right (by omega)]
      · have h2 : x.val.length ≤ s.val := by scalar_tac
        step as ⟨b, hb⟩
        step with or_spec d far b hd.inv as ⟨r, d', hr⟩
        obtain ⟨k, hr⟩ := hr
        cases r with
        | Err e => refused (hd.trans k)
        | Ok z =>
        obtain ⟨_, hr⟩ := hr z rfl
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd.trans k, hl, by rw [hi', pow_succ]; omega, by omega,
          fun a ha => ?_, by omega⟩
        have old := hv a (k.fits ha)
        have hz := hr a ha
        simp only at hz
        rw [hi', value_take _ _ _ h1, ← hb]
        refine ⟨by omega, fun h => ?_, fun h j hj => ?_⟩
        · rw [hz, Bool.or_eq_true] at h
          rcases h with h | h
          · have := old.over h; omega
          · simp [h]; omega
        · rw [hz, Bool.or_eq_false_iff] at h
          simp [h.2, old.bits h.1 j hj]
    · have h1 : i.val = y.val.length := by scalar_tac
      step as ⟨t, ht⟩
      have dt : (alloc.vec.Vec.deref t).val = List.replicate x.val.length f := by
        simp [alloc.vec.Vec.deref, ht]
      step with ite_word_spec d far _ _ hd.inv as ⟨r, d', hr⟩
      obtain ⟨k, hr⟩ := hr
      refine ⟨hd.trans k, fun z hz => ?_⟩
      obtain ⟨l1, hr⟩ := hr z hz
      rw [dt, dw] at hr
      rw [dt] at l1
      refine ⟨by simpa using l1, fun a ha j hj => ?_⟩
      have old := hv a (k.fits ha)
      rw [h1, List.take_length] at old
      rw [← testBit_value, (hr a ha).2]
      cases h : bit a far
      · simp only [Bool.false_eq_true, ite_false]
        rw [testBit_value, old.bits h j hj]
      · simp only [ite_true]
        rw [testBit_value, moved, ite_eq_right (by have := old.over h; omega), bitAt,
          List.getElem?_replicate, ite_eq_left hj]
        rfl
  · refine ⟨Nat.zero_le _, Grown.refl hg, by rw [hv], by simp, by simp, fun a ha => ?_⟩
    have n := bit_false ha hg
    refine ⟨fun _ => n, fun h => (by rw [n] at h; cases h), fun _ j hj => ?_⟩
    simp [hv, moved, value, hj]

/-! The same in the operators of `BitVec`. -/

theorem lshr_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.lshr g x y ⦃ GivesWord g x.val.length fun a z => word a x.val.length z =
      word a x.val.length x.val >>> word a y.val.length y.val ⦄ := by
  unfold blast.Gates.lshr
  apply WP.spec_mono (shift_right_spec g x y blast.FALSE hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun z hz => ⟨(h z hz).1, fun a ha => word_ext fun j hj => ?_⟩⟩
  rw [(h z hz).2 a ha j hj, BitVec.ushiftRight_eq', BitVec.getLsbD_ushiftRight, toNat_word a rfl,
    getLsbD_word, moved, bit_false ha k.inv, Nat.add_comm j]
  split <;> simp [*]

theorem ashr_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.ashr g x y ⦃ GivesWord g x.val.length fun a z => word a x.val.length z =
      (word a x.val.length x.val).sshiftRight (word a y.val.length y.val).toNat ⦄ := by
  unfold blast.Gates.ashr
  step with top_spec as ⟨t, ht⟩
  apply WP.spec_mono (shift_right_spec g x y t hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun z hz => ⟨(h z hz).1, fun a ha => word_ext fun j hj => ?_⟩⟩
  rw [(h z hz).2 a ha j hj, BitVec.getLsbD_sshiftRight, toNat_word a rfl, getLsbD_word, moved,
    msb_word a ha k.inv ht, Nat.add_comm j]
  have : ¬ x.val.length ≤ j := by omega
  split <;> simp [*]

theorem shl_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.shl g x y ⦃ GivesWord g x.val.length fun a z => word a x.val.length z =
      word a x.val.length x.val <<< word a y.val.length y.val ⦄ := by
  unfold blast.Gates.shl
  step with reversed_spec as ⟨v, hv⟩
  have dv : (alloc.vec.Vec.deref v).val = x.val.reverse := by simp [alloc.vec.Vec.deref, hv]
  step with shift_right_spec g _ y blast.FALSE hg as ⟨r, d, hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e => refused k
  | Ok w =>
  obtain ⟨l1, hr⟩ := hr w rfl
  rw [dv, List.length_reverse] at l1 hr
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with reversed_spec as ⟨z, hz⟩
  have hz : z.val = w.val.reverse := by rw [hz]; simp [alloc.vec.Vec.deref]
  refine ⟨k, ?_⟩
  rintro _ ⟨⟩
  refine ⟨by rw [hz, List.length_reverse, l1], fun a ha => word_ext fun j hj => ?_⟩
  rw [hz, bitAt_reverse a _ j (by omega), l1, hr a ha _ (by omega), moved, bit_false ha k.inv,
    BitVec.shiftLeft_eq', BitVec.getLsbD_shiftLeft, toNat_word a rfl, getLsbD_word,
    List.length_reverse]
  by_cases h : j < value a y.val
  · rw [ite_eq_right (by omega)]; simp [h]
  · rw [ite_eq_left (by omega), bitAt_reverse a _ _ (by omega)]
    have e : x.val.length - 1 - (x.val.length - 1 - j + value a y.val) = j - value a y.val := by
      omega
    have : j - value a y.val < x.val.length := by omega
    simp [e, h, hj, this]

end ScBlast
