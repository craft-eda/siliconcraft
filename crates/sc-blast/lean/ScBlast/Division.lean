import ScBlast.Shifts
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! The restoring division. -/

namespace ScBlast

/-- The call returned two values with `P`, or refused. -/
def GivesTwo {α β : Type} (g : blast.Gates) (P : Assignment → α → β → Prop)
    (r : Answer (α × β) × blast.Gates) : Prop :=
  Grown g r.2 ∧ ∀ u v, r.1 = .Ok (u, v) → ∀ a, Fits r.2.gates.val a → P a u v

theorem givesTwo_err {α β : Type} {g g' : blast.Gates} (h : Grown g g')
    {P : Assignment → α → β → Prop} {e} : GivesTwo g P (.Err e, g') := ⟨h, by rintro _ _ ⟨⟩⟩

/-- The arithmetic of a step: `c` is the carry of `low - y`. -/
theorem step_value (n low less y : Nat) (c : Bool) (hy : y ≤ 2 ^ n)
    (hd : less < 2 ^ n) (sum : less + 2 ^ n * c.toNat = low + (2 ^ n - y)) (small : low < 2 * y) :
    (if c then less else low) < y ∧ low = y * c.toNat + if c then less else low := by
  cases c <;> simp at * <;> omega

theorem divide_step_spec (g : blast.Gates) (x : Slice I32) (b : I32) (m : Slice I32)
    (y : Assignment → Nat) (hy : ∀ a, value a m.val + y a + 1 = 2 ^ x.val.length)
    (hx : 0 < x.val.length) (hg : Inv g.gates.val) :
    blast.Gates.divide_step g x b m ⦃ GivesTwo g fun a (z : alloc.vec.Vec I32) f =>
      z.val.length = x.val.length ∧ (value a x.val < y a → 2 * value a x.val < 2 ^ x.val.length →
        value a z.val < y a ∧
        (bit a b).toNat + 2 * value a x.val = y a * (bit a f).toNat + value a z.val) ⦄ := by
  unfold blast.Gates.divide_step
  have hu : x.val.length ≤ Usize.max := x.property
  step as ⟨v, hv⟩
  step as ⟨i, hi⟩
  step as ⟨s, hs⟩
  step with extend_spec' as ⟨low, hlow⟩
  have hi : i.val = x.val.length - 1 := by rw [hi]; simp
  have hlow : low.val = b :: x.val.take (x.val.length - 1) := by
    rw [hlow, hv, hs, ← hi]; simp
  have dl : (alloc.vec.Vec.deref low).val = b :: x.val.take (x.val.length - 1) := by
    simp [alloc.vec.Vec.deref, hlow]
  have ll : (alloc.vec.Vec.deref low).val.length = x.val.length := by rw [dl]; simp; omega
  step with adder_spec g _ m blast.TRUE hg as ⟨r, d1, hr⟩
  obtain ⟨k1, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err k1)
  | Ok p =>
  obtain ⟨less, f⟩ := p
  obtain ⟨l1, _, r1⟩ := hr less f rfl
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with ite_word_spec d1 f _ _ k1.inv as ⟨r, d2, hr⟩
  obtain ⟨k2, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err (k1.trans k2))
  | Ok z =>
  obtain ⟨l2, r2⟩ := hr z rfl
  have de : (alloc.vec.Vec.deref less).val = less.val := by simp [alloc.vec.Vec.deref]
  rw [de] at l2 r2
  simp
  refine ⟨k1.trans k2, ?_⟩
  rintro _ _ ⟨⟩ a ha
  have a1 := k2.fits ha
  refine ⟨by omega, fun small half => ?_⟩
  have sum := r1 a a1
  have lz := value_lt a less.val
  have lo := value_lt a (alloc.vec.Vec.deref low).val
  rw [l1] at lz
  rw [ll] at sum lz lo
  rw [(r2 a ha).2]
  rw [bit_true a1 k1.inv, Bool.toNat_true] at sum
  have last : x.val.length - 1 < x.val.length := by omega
  have whole := value_take a x.val _ last
  rw [Nat.sub_add_cancel hx, List.take_length] at whole
  have pow : 2 ^ x.val.length = 2 * 2 ^ (x.val.length - 1) := by
    rw [← pow_succ', Nat.sub_add_cancel hx]
  have total : (bit a b).toNat + 2 * value a x.val = value a (alloc.vec.Vec.deref low).val := by
    have vl : value a (alloc.vec.Vec.deref low).val =
        (bit a b).toNat + 2 * value a (x.val.take (x.val.length - 1)) := by rw [dl]; rfl
    cases h : bit a x.val[x.val.length - 1] <;> rw [h] at whole <;> simp at whole <;> omega
  have bb := (bit a b).toNat_le
  have hya := hy a
  rw [total]
  exact step_value _ _ _ _ _ (by omega) lz (by omega) (by omega)

theorem divide_spec (g : blast.Gates) (x m : Slice I32) (y : Assignment → Nat)
    (hy : ∀ a, value a m.val + y a + 1 = 2 ^ x.val.length) (hg : Inv g.gates.val) :
    blast.Gates.divide g x m ⦃ GivesTwo g fun a (q r : alloc.vec.Vec I32) =>
      q.val.length = x.val.length ∧ r.val.length = x.val.length ∧
        (0 < y a → value a r.val < y a ∧
          value a x.val = y a * value a q.val + value a r.val) ⦄ := by
  unfold blast.Gates.divide blast.Gates.divide_loop
  dsimp only
  step as ⟨z0, hz0⟩
  have hz : z0.val = List.replicate x.val.length blast.FALSE := by rw [hz0]; simp
  apply loop.spec_decr_nat (measure := fun (_, _, _, i) => i.val)
    (inv := fun (d, r, q, i) => i.val ≤ x.val.length ∧ Grown g d ∧
      r.val.length = x.val.length ∧ q.val.length = x.val.length - i.val ∧
      ∀ a, Fits d.gates.val a → 0 < y a → value a r.val < y a ∧
        value a (x.val.drop i.val) = y a * value a q.val.reverse + value a r.val)
  · rintro ⟨d, r, q, i⟩ ⟨hi, hd, lr, lq, hv⟩
    simp only at hi hd lr lq hv ⊢
    unfold blast.Gates.divide_loop.body
    dsimp only
    have hu : x.val.length ≤ Usize.max := x.property
    split
    · have h0 : 0 < i.val := by scalar_tac
      step as ⟨j, hj⟩
      have h1 : j.val < x.val.length := by omega
      step as ⟨b, hb⟩
      have dr : (alloc.vec.Vec.deref r).val = r.val := by simp [alloc.vec.Vec.deref]
      step with divide_step_spec d (alloc.vec.Vec.deref r) b m y (by rw [dr, lr]; exact hy)
        (by rw [dr, lr]; omega) hd.inv as ⟨o, d', hr⟩
      obtain ⟨k, hr⟩ := hr
      cases o with
      | Err e => refused' (givesTwo_err (hd.trans k))
      | Ok p =>
      obtain ⟨r', f⟩ := p
      have hr := hr r' f rfl
      rw [dr] at hr
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step as ⟨q', hq'⟩
      obtain ⟨a0, ha0, _⟩ := exists_fits d'.gates.val k.inv.ops fun _ => false
      refine ⟨by omega, hd.trans k, by rw [(hr a0 ha0).1, lr], by rw [hq']; simp; omega,
        fun a ha pos => ?_, by omega⟩
      obtain ⟨o1, o2⟩ := hv a (k.fits ha) pos
      have half : 2 * value a r.val < 2 ^ r.val.length := by
        have h2 := value_lt a (x.val.drop i.val)
        have h3 : 2 ^ (x.val.drop i.val).length ≤ 2 ^ (x.val.length - 1) :=
          Nat.pow_le_pow_right (by omega) (by rw [List.length_drop]; omega)
        have h4 : 2 ^ x.val.length = 2 * 2 ^ (x.val.length - 1) := by
          rw [← pow_succ', Nat.sub_add_cancel (by omega)]
        rw [lr]; omega
      obtain ⟨n1, n2⟩ := (hr a ha).2 o1 half
      refine ⟨n1, ?_⟩
      have : i.val = j.val + 1 := by omega
      rw [List.drop_eq_getElem_cons h1, ← this, hq', List.reverse_append]
      simp only [List.reverse_singleton, List.singleton_append, value]
      rw [o2, ← hb]
      linarith
    · have h0 : i.val = 0 := by scalar_tac
      step with reversed_spec as ⟨v, hv'⟩
      have hv' : v.val = q.val.reverse := by rw [hv']; simp [alloc.vec.Vec.deref]
      refine ⟨hd, ?_⟩
      rintro _ _ ⟨⟩ a ha
      refine ⟨by rw [hv', List.length_reverse]; omega, lr, fun pos => ?_⟩
      have := hv a ha pos
      rwa [h0, List.drop_zero, ← hv'] at this
  · refine ⟨by simp, Grown.refl hg, by simp [hz], by simp, fun a ha pos => ?_⟩
    simp only [hz, value_zero a ha hg]
    exact ⟨pos, by simp [value]⟩

/-- The quotient and the remainder as numbers. -/
theorem udivrem_spec (g : blast.Gates) (x y q0 r0 : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.udivrem g x y q0 r0 ⦃ GivesTwo g fun a (q r : alloc.vec.Vec I32) =>
      (y.val.length = x.val.length ∧ q0.val.length = x.val.length ∧
        r0.val.length = x.val.length ∧ q.val.length = x.val.length ∧
        r.val.length = x.val.length) ∧
      value a q.val = (if value a y.val = 0 then value a q0.val
        else value a x.val / value a y.val) ∧
      value a r.val = (if value a y.val = 0 then value a r0.val
        else value a x.val % value a y.val) ⦄ := by
  unfold blast.Gates.udivrem
  dsimp only
  split
  · simp only [WP.spec_ok]; exact givesTwo_err (Grown.refl hg)
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  step with not_word_spec g y hg as ⟨r, hr⟩
  cases r with
  | Err e => refused' (givesTwo_err (Grown.refl hg))
  | Ok n =>
  obtain ⟨_, hn⟩ := hr n rfl
  rw [hw] at hn
  have dn : (alloc.vec.Vec.deref n).val = n.val := by simp [alloc.vec.Vec.deref]
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with divide_spec g x (alloc.vec.Vec.deref n) (fun a => value a y.val)
    (by rw [dn]; exact hn) hg as ⟨r, d1, hr⟩
  obtain ⟨k1, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err k1)
  | Ok p =>
  obtain ⟨q1, r1⟩ := p
  have h1 := hr q1 r1 rfl
  simp only
  step as ⟨z0, hz0⟩
  have dz : (alloc.vec.Vec.deref z0).val = List.replicate y.val.length blast.FALSE := by
    simp [alloc.vec.Vec.deref, hz0]
  step with eq_word d1 y _ k1.inv as ⟨r, d2, hr⟩
  obtain ⟨k2, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err (k1.trans k2))
  | Ok b =>
  have h2 := (hr b rfl).2
  simp only
  step with ite_word_spec d2 b q0 _ k2.inv as ⟨r, d3, hr⟩
  obtain ⟨k3, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err ((k1.trans k2).trans k3))
  | Ok q =>
  have h3 := hr q rfl
  simp only
  step with ite_word_spec d3 b r0 _ k3.inv as ⟨r, d4, hr⟩
  obtain ⟨k4, hr⟩ := hr
  cases r with
  | Err e => refused' (givesTwo_err (((k1.trans k2).trans k3).trans k4))
  | Ok r =>
  have h4 := hr r rfl
  simp
  refine ⟨((k1.trans k2).trans k3).trans k4, ?_⟩
  rintro _ _ ⟨⟩ a ha
  have a3 := k4.fits ha
  have a2 := k3.fits a3
  have a1 := k2.fits a2
  obtain ⟨l1, l2, main⟩ := h1 a a1
  obtain ⟨l3, v3⟩ := h3.2 a a3
  obtain ⟨l4, v4⟩ := h4.2 a ha
  have dq : (alloc.vec.Vec.deref q1).val = q1.val := by simp [alloc.vec.Vec.deref]
  have dr : (alloc.vec.Vec.deref r1).val = r1.val := by simp [alloc.vec.Vec.deref]
  rw [dq] at l3 v3
  rw [dr] at l4 v4
  have l5 := h3.1
  have l6 := h4.1
  have hb : bit a b = decide (value a y.val = 0) := by
    have := h2 a a2
    have len : (alloc.vec.Vec.deref z0).val.length = y.val.length := by rw [dz]; simp
    simp only at this
    rw [this, Bool.eq_iff_iff, beq_iff_eq, word_inj a len, dz, value_zero a a1 k1.inv,
      decide_eq_true_eq]
  refine ⟨hw, by omega, by omega, by omega, by omega, ?_⟩
  rw [v3, v4, hb]
  by_cases h : value a y.val = 0
  · simp [h]
  · obtain ⟨m1, m2⟩ := main (Nat.pos_of_ne_zero h)
    have := (Nat.div_mod_unique (a := value a x.val) (c := value a r1.val) (d := value a q1.val)
      (Nat.pos_of_ne_zero h)).2 ⟨by rw [m2, Nat.add_comm], m1⟩
    simp [h, this.1, this.2]

end ScBlast
