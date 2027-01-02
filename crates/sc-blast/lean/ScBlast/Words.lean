import ScBlast.Gates
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! The operators on words. -/

namespace ScBlast

theorem value_concat (a : Assignment) (w : List I32) (l : I32) :
    value a (w ++ [l]) = value a w + 2 ^ w.length * (bit a l).toNat := by
  induction w with
  | nil => simp [value]
  | cons x w ih => simp only [List.cons_append, value, ih, List.length_cons, pow_succ]; ring

theorem value_take (a : Assignment) (w : List I32) (i : Nat) (h : i < w.length) :
    value a (w.take (i + 1)) = value a (w.take i) + 2 ^ i * (bit a w[i]).toNat := by
  rw [List.take_add_one, List.getElem?_eq_getElem h, Option.toList_some, value_concat,
    List.length_take, Nat.min_eq_left (by omega)]

theorem value_lt (a : Assignment) (w : List I32) : value a w < 2 ^ w.length := by
  induction w with
  | nil => simp [value]
  | cons x w ih =>
    have := (bit a x).toNat_le
    simp only [value, List.length_cons, pow_succ]; omega

/-- The call returned a word with `P`, or refused. -/
def GivesWord (g : blast.Gates) (n : Nat) (P : Assignment → List I32 → Prop)
    (r : Answer (alloc.vec.Vec I32) × blast.Gates) : Prop :=
  Grown g r.2 ∧ ∀ z, r.1 = .Ok z → z.val.length = n ∧ ∀ a, Fits r.2.gates.val a → P a z.val

theorem givesWord_err {g g' : blast.Gates} (h : Grown g g') {n P e} :
    GivesWord g n P (.Err e, g') := ⟨h, by rintro _ ⟨⟩⟩

/-- The rest after a call that was refused: the error is returned. -/
macro "refused " h:term : tactic => `(tactic| (
  simp [core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
  exact givesWord_err $h))

/-- The rest after a call that was refused, when the result is no word. -/
macro "refused' " h:term : tactic => `(tactic| (
  simp [core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
  exact $h))

theorem ite_word_spec (g : blast.Gates) (c : I32) (t e : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.ite_word g c t e ⦃ GivesWord g t.val.length fun a z =>
      e.val.length = t.val.length ∧
        value a z = if bit a c then value a t.val else value a e.val ⦄ := by
  unfold blast.Gates.ite_word blast.Gates.ite_word_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact givesWord_err (Grown.refl hg)
  have hw : e.val.length = t.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  apply loop.spec_decr_nat (measure := fun (_, _, i) => t.val.length - i.val)
    (inv := fun (d, w, i) => i.val ≤ t.val.length ∧ Grown g d ∧ w.val.length = i.val ∧
      ∀ a, Fits d.gates.val a → value a w.val =
        if bit a c then value a (t.val.take i.val) else value a (e.val.take i.val))
  · rintro ⟨d, w, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.ite_word_loop.body
    dsimp only
    split
    · have h1 : i.val < t.val.length := by scalar_tac
      have h2 : i.val < e.val.length := by omega
      step as ⟨x, hx⟩
      step as ⟨y, hy⟩
      step with ite_spec d c x y hd.inv as ⟨r, d', hr⟩
      obtain ⟨k, hr⟩ := hr
      cases r with
      | Err e => refused (hd.trans k)
      | Ok l =>
        obtain ⟨_, hr⟩ := hr l rfl
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨w', hw'⟩
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd.trans k, by rw [hw', hi']; simp [hl], fun a ha => ?_, by omega⟩
        rw [hw', hi', value_concat, hv a (k.fits ha), hl, hr a ha, value_take _ _ _ h1,
          value_take _ _ _ h2, hx, hy]
        by_cases hc : bit a c <;> simp [hc]
    · have h1 : i.val = t.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      refine ⟨by omega, fun a ha => ⟨hw, ?_⟩⟩
      rw [hv a ha, h1, List.take_length, ← hw, List.take_length]
  · exact ⟨Nat.zero_le _, Grown.refl hg, rfl, by simp [value]⟩

/-- A full adder. -/
theorem full_adder (x y c : Bool) :
    (x ^^ y ^^ c).toNat + 2 * (x && y || x && c || y && c).toNat = x.toNat + y.toNat + c.toNat := by
  cases x <;> cases y <;> cases c <;> rfl

/-- The call returned the sum and the carry out of it as numbers, or refused. -/
def GivesSum (g : blast.Gates) (x y : List I32) (c : I32)
    (r : Answer (alloc.vec.Vec I32 × I32) × blast.Gates) : Prop :=
  Grown g r.2 ∧ ∀ z o, r.1 = .Ok (z, o) →
    z.val.length = x.length ∧ y.length = x.length ∧ ∀ a, Fits r.2.gates.val a →
      value a z.val + 2 ^ x.length * (bit a o).toNat =
        value a x + value a y + (bit a c).toNat

theorem givesSum_err {g g' : blast.Gates} (h : Grown g g') {x y c e} :
    GivesSum g x y c (.Err e, g') := ⟨h, by rintro _ _ ⟨⟩⟩

theorem adder_spec (g : blast.Gates) (x y : Slice I32) (c : I32) (hg : Inv g.gates.val) :
    blast.Gates.adder g x y c ⦃ GivesSum g x.val y.val c ⦄ := by
  unfold blast.Gates.adder blast.Gates.adder_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact givesSum_err (Grown.refl hg)
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  apply loop.spec_decr_nat (measure := fun (_, _, _, i) => x.val.length - i.val)
    (inv := fun (d, w, k, i) => i.val ≤ x.val.length ∧ Grown g d ∧ w.val.length = i.val ∧
      ∀ a, Fits d.gates.val a → value a w.val + 2 ^ i.val * (bit a k).toNat =
        value a (x.val.take i.val) + value a (y.val.take i.val) + (bit a c).toNat)
  · rintro ⟨d, w, k, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.adder_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      have h2 : i.val < y.val.length := by omega
      step as ⟨p, hp⟩
      step as ⟨q, hq⟩
      step with xor_spec d p q hd.inv as ⟨r, d1, hr⟩
      obtain ⟨k1, hr⟩ := hr
      cases r with
      | Err e => refused' (givesSum_err (hd.trans k1))
      | Ok half =>
      obtain ⟨_, r1⟩ := hr half rfl
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step with xor_spec d1 half k k1.inv as ⟨r, d2, hr⟩
      obtain ⟨k2, hr⟩ := hr
      cases r with
      | Err e => refused' (givesSum_err ((hd.trans k1).trans k2))
      | Ok s =>
      obtain ⟨_, r2⟩ := hr s rfl
      simp only
      step with maj_spec d2 p q k k2.inv as ⟨r, d3, hr⟩
      obtain ⟨k3, hr⟩ := hr
      cases r with
      | Err e => refused' (givesSum_err (((hd.trans k1).trans k2).trans k3))
      | Ok m =>
      obtain ⟨_, r3⟩ := hr m rfl
      simp only
      step as ⟨w', hw'⟩
      step as ⟨i', hi'⟩
      refine ⟨by omega, ((hd.trans k1).trans k2).trans k3, by rw [hw', hi']; simp [hl],
        fun a ha => ?_, by omega⟩
      have a2 := k3.fits ha
      have a1 := k2.fits a2
      have old := hv a (k1.fits a1)
      have add := congrArg (2 ^ i.val * ·) (full_adder (bit a p) (bit a q) (bit a k))
      rw [hw', hi', value_concat, hl, r2 a a2, r3 a ha, value_take _ _ _ h1, value_take _ _ _ h2,
        ← hp, ← hq]
      simp only [r1 a a1, pow_succ, Nat.mul_add] at add ⊢
      linarith
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ _ ⟨⟩
      refine ⟨by omega, hw, fun a ha => ?_⟩
      have := hv a ha
      rwa [h1, List.take_length, ← hw, List.take_length, hw] at this
  · exact ⟨Nat.zero_le _, Grown.refl hg, rfl, by simp [value]⟩

theorem add_carry_spec (g : blast.Gates) (x y : Slice I32) (c : I32) (hg : Inv g.gates.val) :
    blast.Gates.add_carry g x y c ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧
        value a z = (value a x.val + value a y.val + (bit a c).toNat) % 2 ^ x.val.length ⦄ := by
  unfold blast.Gates.add_carry
  step with adder_spec g x y c hg as ⟨r, d, hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e => refused k
  | Ok p =>
  obtain ⟨z, o⟩ := p
  obtain ⟨h1, h2, h3⟩ := hr z o rfl
  simp [core.result.Result.Insts.CoreOpsTry.branch]
  refine ⟨k, ?_⟩
  rintro _ ⟨⟩
  refine ⟨h1, fun a ha => ⟨h2, ?_⟩⟩
  rw [← h3 a ha, Nat.add_mul_mod_self_left, Nat.mod_eq_of_lt (h1 ▸ value_lt a z.val)]

theorem add_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.add g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧
        value a z = (value a x.val + value a y.val) % 2 ^ x.val.length ⦄ := by
  unfold blast.Gates.add
  apply WP.spec_mono (add_carry_spec g x y _ hg)
  rintro r ⟨h1, h2⟩
  refine ⟨h1, fun z hz => ⟨(h2 z hz).1, fun a ha => ?_⟩⟩
  have := (h2 z hz).2 a ha
  simp only at this ⊢
  rwa [bit_false ha h1.inv, Bool.toNat_false, Nat.add_zero] at this

/-- The value of the row of a product, `i` bits of it: `x` times the bit, `s` places up. -/
theorem row_step (b : Bool) (x : Nat) (i s : Nat) (v : Nat) (u : Bool)
    (h : s ≤ i) (hv : v = b.toNat * (2 ^ s * x)) :
    v + 2 ^ i * (u && b).toNat = b.toNat * (2 ^ s * (x + 2 ^ (i - s) * u.toNat)) := by
  have : 2 ^ i = 2 ^ s * 2 ^ (i - s) := by rw [← pow_add]; congr 1; omega
  rw [hv, this]; cases b <;> simp; ring

theorem row_spec (g : blast.Gates) (x : Slice I32) (b : I32) (s : Usize) (hg : Inv g.gates.val) :
    blast.Gates.row g x b s ⦃ GivesWord g x.val.length fun a z =>
      value a z = (bit a b).toNat * (2 ^ s.val * value a (x.val.take (x.val.length - s.val))) ⦄ := by
  unfold blast.Gates.row blast.Gates.row_loop
  apply loop.spec_decr_nat (measure := fun (_, _, i) => x.val.length - i.val)
    (inv := fun (d, w, i) => i.val ≤ x.val.length ∧ Grown g d ∧ w.val.length = i.val ∧
      ∀ a, Fits d.gates.val a → value a w.val =
        (bit a b).toNat * (2 ^ s.val * value a (x.val.take (i.val - s.val))))
  · rintro ⟨d, w, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.row_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      split
      · have h2 : i.val < s.val := by scalar_tac
        step as ⟨w', hw'⟩
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd, by rw [hw', hi']; simp [hl], fun a ha => ?_, by omega⟩
        have e : i'.val - s.val = i.val - s.val := by omega
        rw [hw', e, value_concat, hv a ha, bit_false ha hd.inv]; simp
      · have h2 : s.val ≤ i.val := by scalar_tac
        step as ⟨j, hj⟩
        have h3 : j.val < x.val.length := by omega
        step as ⟨p, hp⟩
        step with and_spec d p b hd.inv as ⟨r, d', hr⟩
        obtain ⟨k, hr⟩ := hr
        cases r with
        | Err e => refused (hd.trans k)
        | Ok l =>
        obtain ⟨_, hr⟩ := hr l rfl
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨w', hw'⟩
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd.trans k, by rw [hw', hi']; simp [hl], fun a ha => ?_, by omega⟩
        have e : i'.val - s.val = j.val + 1 := by omega
        have hjv : i.val - s.val = j.val := by omega
        have old := hv a (k.fits ha)
        rw [hw', e, value_concat, hr a ha, value_take _ _ _ h3, hl, ← hp]
        rw [row_step (bit a b) _ i.val s.val _ _ h2 old, hjv]
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      exact ⟨by omega, fun a ha => by simp only; rw [hv a ha, h1]⟩
  · exact ⟨Nat.zero_le _, Grown.refl hg, rfl, by simp [value]⟩

theorem value_drop (a : Assignment) (w : List I32) (i : Nat) (h : i ≤ w.length) :
    value a w = value a (w.take i) + 2 ^ i * value a (w.drop i) := by
  induction w generalizing i with
  | nil => simp [value]
  | cons x w ih =>
    cases i with
    | zero => simp [value]
    | succ i =>
      simp only [List.take_succ_cons, List.drop_succ_cons, value, pow_succ]
      rw [ih i (by simpa using h)]; ring

/-- The bits that a shift drops do not count modulo 2^n. -/
theorem shifted (a : Assignment) (x : List I32) (s : Nat) (h : s ≤ x.length) :
    2 ^ s * value a (x.take (x.length - s)) ≡ 2 ^ s * value a x [MOD 2 ^ x.length] := by
  have e : 2 ^ x.length = 2 ^ s * 2 ^ (x.length - s) := by rw [← pow_add]; congr 1; omega
  rw [value_drop a x (x.length - s) (by omega), Nat.mul_add, ← Nat.mul_assoc, ← e]
  simp [Nat.ModEq]

theorem value_false (a : Assignment) (w : List I32) (h : ∀ l ∈ w, bit a l = false) :
    value a w = 0 := by
  induction w with
  | nil => rfl
  | cons x w ih => simp [value, h x (by simp), ih fun l hl => h l (by simp [hl])]

theorem mul_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.mul g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧
        value a z = (value a x.val * value a y.val) % 2 ^ x.val.length ⦄ := by
  unfold blast.Gates.mul blast.Gates.mul_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact givesWord_err (Grown.refl hg)
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  step as ⟨z0, hz0⟩
  have hz : z0.val = List.replicate x.val.length blast.FALSE := by rw [hz0]; simp
  apply loop.spec_decr_nat (measure := fun (_, _, i) => y.val.length - i.val)
    (inv := fun (d, w, i) => i.val ≤ y.val.length ∧ Grown g d ∧ w.val.length = x.val.length ∧
      ∀ a, Fits d.gates.val a →
        value a w.val = (value a x.val * value a (y.val.take i.val)) % 2 ^ x.val.length)
  · rintro ⟨d, w, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.mul_loop.body
    dsimp only
    split
    · have h1 : i.val < y.val.length := by scalar_tac
      step as ⟨b, hb⟩
      step with row_spec d x b i hd.inv as ⟨r, d1, hr⟩
      obtain ⟨k1, hr⟩ := hr
      cases r with
      | Err e => refused (hd.trans k1)
      | Ok row =>
      obtain ⟨l1, r1⟩ := hr row rfl
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step with add_spec d1 (alloc.vec.Vec.deref w) (alloc.vec.Vec.deref row) k1.inv as ⟨r, d2, hr⟩
      obtain ⟨k2, hr⟩ := hr
      cases r with
      | Err e => refused ((hd.trans k1).trans k2)
      | Ok s =>
      obtain ⟨l2, r2⟩ := hr s rfl
      simp only
      step as ⟨i', hi'⟩
      have dw : (alloc.vec.Vec.deref w).val = w.val := by simp [alloc.vec.Vec.deref]
      have dr : (alloc.vec.Vec.deref row).val = row.val := by simp [alloc.vec.Vec.deref]
      refine ⟨by omega, (hd.trans k1).trans k2, by rw [l2, dw, hl], fun a ha => ?_, by omega⟩
      have a1 := k2.fits ha
      have sum := (r2 a ha).2
      have row := r1 a a1
      have old := hv a (k1.fits a1)
      rw [dw, dr, hl, old, row] at sum
      rw [sum, hi', value_take _ _ _ h1, ← hb]
      have sh := (shifted a x.val i.val (by omega)).mul_left (bit a b).toNat
      have : value a x.val * (value a (y.val.take i.val) + 2 ^ i.val * (bit a b).toNat) =
          value a x.val * value a (y.val.take i.val) +
            (bit a b).toNat * (2 ^ i.val * value a x.val) := by ring
      rw [this]
      exact (Nat.mod_modEq _ _).add sh
    · have h1 : i.val = y.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      exact ⟨hl, fun a ha => ⟨hw, by rw [hv a ha, h1, List.take_length]⟩⟩
  · refine ⟨Nat.zero_le _, Grown.refl hg, ?_, fun a ha => ?_⟩
    · simp [hz]
    · simp only [hz]
      rw [value_false _ _ fun l hl => by rw [List.eq_of_mem_replicate hl, bit_false ha hg]]
      simp [value]

end ScBlast
