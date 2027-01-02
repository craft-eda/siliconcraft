import ScBlast.Words
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! The operators that work bit by bit, the comparisons, and the words that are only put together
from other words. -/

namespace ScBlast

/-- The bit `i` of a word, or false above its width. -/
def bitAt (a : Assignment) (w : List I32) (i : Nat) : Bool := (w[i]?.map (bit a)).getD false

theorem testBit_value (a : Assignment) (w : List I32) (i : Nat) :
    (value a w).testBit i = bitAt a w i := by
  induction w generalizing i with
  | nil => simp [value, bitAt]
  | cons l w ih =>
    cases i with
    | zero => cases h : bit a l <;> simp [value, bitAt, h, Nat.testBit_zero]
    | succ i =>
      have : value a (l :: w) / 2 = value a w := by cases h : bit a l <;> simp [value, h]; omega
      rw [Nat.testBit_succ, this, ih]; simp [bitAt]

theorem getLsbD_word (a : Assignment) (n : Nat) (w : List I32) (i : Nat) :
    (word a n w).getLsbD i = (decide (i < n) && bitAt a w i) := by
  rw [word, BitVec.getLsbD_ofNat, testBit_value]

theorem bitAt_ge (a : Assignment) {w : List I32} {i : Nat} (h : w.length ≤ i) :
    bitAt a w i = false := by
  simp [bitAt, List.getElem?_eq_none h]

theorem bitAt_lt (a : Assignment) {w : List I32} {i : Nat} (h : i < w.length) :
    bitAt a w i = bit a w[i] := by
  simp [bitAt, List.getElem?_eq_getElem h]

theorem bitAt_append (a : Assignment) (v w : List I32) (i : Nat) :
    bitAt a (v ++ w) i = if i < v.length then bitAt a v i else bitAt a w (i - v.length) := by
  unfold bitAt
  split
  · rw [List.getElem?_append_left ‹_›]
  · rw [List.getElem?_append_right (by omega)]

/-- Two words of `n` bits with the same bits are equal. -/
theorem word_ext {a : Assignment} {n : Nat} {w : List I32} {x : BitVec n}
    (h : ∀ i < n, bitAt a w i = x.getLsbD i) : word a n w = x := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [getLsbD_word, h i hi]; simp [hi]

/-! Words without gates. -/

theorem max_vars_usize : (UScalar.cast .Usize blast.MAX_VARS).val = 1073741824 := by
  rw [ScLrat.cast_usize]; simp [blast.MAX_VARS]

theorem to_vec_spec (x : Slice I32) :
    alloc.slice.Slice.to_vec core.clone.CloneI32 x ⦃ v => v.val = x.val ⦄ := by
  apply WP.spec_mono (alloc.slice.Slice.to_vec_spec core.clone.CloneI32 x (by simp))
  rintro v rfl; rfl

theorem extend_spec' (v : alloc.vec.Vec I32) (x : Slice I32)
    (h : v.val.length + x.val.length ≤ Usize.max) :
    alloc.vec.Vec.extend_from_slice core.clone.CloneI32 v x ⦃ w => w.val = v.val ++ x.val ⦄ := by
  unfold alloc.vec.Vec.extend_from_slice
  split
  · step with List.clone_spec as ⟨l, hl⟩
    simp [hl]
  · exact absurd h ‹_›

theorem concat_spec (x y : Slice I32) :
    blast.concat x y ⦃ r => ∀ z, r = .Ok z → z.val = y.val ++ x.val ⦄ := by
  unfold blast.concat
  have hu := ScLrat.usize_ge
  have hm := max_vars_usize
  dsimp only
  step as ⟨m, e⟩
  split
  · simp
  step as ⟨m', e'⟩
  split
  · simp
  step with to_vec_spec as ⟨v, hv⟩
  step with extend_spec' as ⟨w, hw⟩
  rintro _ ⟨⟩
  rw [hw, hv]

theorem extract_spec (x : Slice I32) (l n : Usize) :
    blast.extract x l n ⦃ r => ∀ z, r = .Ok z →
      l.val + n.val ≤ x.val.length ∧ z.val = (x.val.drop l.val).take n.val ⦄ := by
  unfold blast.extract
  dsimp only
  split
  · simp
  step as ⟨d, hd⟩
  split
  · simp
  step as ⟨e, he⟩
  step as ⟨s, hs⟩
  step with to_vec_spec as ⟨v, hv⟩
  rintro _ ⟨⟩
  refine ⟨by scalar_tac, ?_⟩
  rw [hv, hs, he, List.slice, Nat.add_sub_cancel_left]

theorem extend_spec (x : Slice I32) (n : Usize) (f : I32) :
    blast.extend x n f ⦃ r => ∀ z, r = .Ok z →
      x.val.length ≤ n.val ∧ z.val = x.val ++ List.replicate (n.val - x.val.length) f ⦄ := by
  unfold blast.extend
  dsimp only
  split
  · simp
  step as ⟨m, e⟩
  split
  · simp
  step with to_vec_spec as ⟨v, hv⟩
  step as ⟨w, hw⟩
  rintro _ ⟨⟩
  have h : x.val.length ≤ n.val := by scalar_tac
  refine ⟨h, ?_⟩
  rw [hw, hv]
  simp [List.resize, h]

/-- The highest bit, or false for a word without bits. -/
theorem top_spec (x : Slice I32) :
    blast.top x ⦃ l => (x.val = [] ∧ l = blast.FALSE) ∨ x.val[x.val.length - 1]? = some l ⦄ := by
  unfold blast.top
  step as ⟨b, hb⟩
  split
  · have : x.val = [] := by simpa [‹b = true›] using hb
    simp [this]
  · have h : x.val.length ≠ 0 := by
      intro h; apply ‹¬ b = true›; rw [hb]; exact h
    step as ⟨i, hi⟩
    have hi : i.val = x.val.length - 1 := by rw [hi]; simp
    have hl : i.val < x.val.length := by omega
    step as ⟨l, hl'⟩
    right
    rw [← hi, List.getElem?_eq_getElem hl, hl']

theorem sign_extend_spec (x : Slice I32) (n : Usize) :
    blast.sign_extend x n ⦃ r => ∀ z, r = .Ok z → ∃ t,
      ((x.val = [] ∧ t = blast.FALSE) ∨ x.val[x.val.length - 1]? = some t) ∧
      x.val.length ≤ n.val ∧ z.val = x.val ++ List.replicate (n.val - x.val.length) t ⦄ := by
  unfold blast.sign_extend
  step with top_spec as ⟨t, ht⟩
  apply WP.spec_mono (extend_spec x n t)
  exact fun r h z hz => ⟨t, ht, h z hz⟩

/-! Loops over the bits. -/

/-- The rest after a call that was refused, when the result is a literal. -/
macro "refused' " h:term : tactic => `(tactic| (
  simp [core.result.Result.Insts.CoreOpsTry.branch,
    core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
  exact $h))

/-- What a bitwise operator does with two bits. -/
def Bitwise.fn : blast.Bitwise → Bool → Bool → Bool
  | .And => (· && ·)
  | .Or => (· || ·)
  | .Xor => (· ^^ ·)

theorem bitwise_bit_spec (g : blast.Gates) (o : blast.Bitwise) (a b : I32) (hg : Inv g.gates.val) :
    blast.Gates.bitwise_bit g o a b ⦃ Gives g fun s => Bitwise.fn o (bit s a) (bit s b) ⦄ := by
  cases o
  · exact and_spec g a b hg
  · exact or_spec g a b hg
  · exact xor_spec g a b hg

theorem bitAt_concat (a : Assignment) (w : List I32) (l : I32) (j : Nat) (h : j < w.length + 1) :
    bitAt a (w ++ [l]) j = if j = w.length then bit a l else bitAt a w j := by
  rw [bitAt_append]
  split
  · rw [ite_eq_right (by omega)]
  · have : j = w.length := by omega
    simp [this, bitAt]

theorem bitwise_spec (g : blast.Gates) (o : blast.Bitwise) (x y : Slice I32)
    (hg : Inv g.gates.val) :
    blast.Gates.bitwise g o x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧
        ∀ j < x.val.length, bitAt a z j = Bitwise.fn o (bitAt a x.val j) (bitAt a y.val j) ⦄ := by
  unfold blast.Gates.bitwise blast.Gates.bitwise_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact givesWord_err (Grown.refl hg)
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  apply loop.spec_decr_nat (measure := fun (_, _, i) => x.val.length - i.val)
    (inv := fun (d, w, i) => i.val ≤ x.val.length ∧ Grown g d ∧ w.val.length = i.val ∧
      ∀ a, Fits d.gates.val a → ∀ j < i.val,
        bitAt a w.val j = Bitwise.fn o (bitAt a x.val j) (bitAt a y.val j))
  · rintro ⟨d, w, i⟩ ⟨hi, hd, hl, hv⟩
    simp only at hi hd hl hv ⊢
    unfold blast.Gates.bitwise_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      have h2 : i.val < y.val.length := by omega
      step as ⟨p, hp⟩
      step as ⟨q, hq⟩
      step with bitwise_bit_spec d o p q hd.inv as ⟨r, d', hr⟩
      obtain ⟨k, hr⟩ := hr
      cases r with
      | Err e => refused (hd.trans k)
      | Ok l =>
      obtain ⟨_, hr⟩ := hr l rfl
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step as ⟨w', hw'⟩
      step as ⟨i', hi'⟩
      refine ⟨by omega, hd.trans k, by rw [hw', hi']; simp [hl], fun a ha j hj => ?_, by omega⟩
      rw [hw', bitAt_concat a _ _ _ (by omega), hl]
      split
      · subst j
        rw [hr a ha, bitAt_lt a h1, bitAt_lt a h2, hp, hq]
      · exact hv a (k.fits ha) j (by omega)
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      exact ⟨by omega, fun a ha => ⟨hw, h1 ▸ hv a ha⟩⟩
  · exact ⟨Nat.zero_le _, Grown.refl hg, rfl, by simp⟩

theorem not_word_spec (g : blast.Gates) (x : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.not_word g x ⦃ r => ∀ z, r = .Ok z → z.val.length = x.val.length ∧
      ∀ a, value a z.val + value a x.val + 1 = 2 ^ x.val.length ⦄ := by
  unfold blast.Gates.not_word blast.Gates.not_word_loop
  apply loop.spec_decr_nat (measure := fun (_, i) => x.val.length - i.val)
    (inv := fun (w, i) => i.val ≤ x.val.length ∧ w.val.length = i.val ∧
      ∀ a, value a w.val + value a (x.val.take i.val) + 1 = 2 ^ i.val)
  · rintro ⟨w, i⟩ ⟨hi, hl, hv⟩
    simp only at hi hl hv ⊢
    unfold blast.Gates.not_word_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      step as ⟨p, hp⟩
      step as ⟨b, hb⟩
      split
      · have hb := hb ‹_›
        have := hb.ne_min hg
        step as ⟨m, hm⟩
        step as ⟨w', hw'⟩
        step as ⟨i', hi'⟩
        refine ⟨by omega, by rw [hw', hi']; simp [hl], fun a => ?_, by omega⟩
        have := hv a
        rw [hw', hi', value_concat, hl, value_take _ _ _ h1, ← hp, bit_neg a hb.1 hm, pow_succ]
        cases bit a p <;> simp <;> omega
      · simp
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      rintro _ ⟨⟩
      exact ⟨by omega, fun a => by rw [← h1, ← hv a, h1, List.take_length]⟩
  · exact ⟨Nat.zero_le _, rfl, by simp [value]⟩

theorem sub_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.sub g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧ word a x.val.length z =
        word a x.val.length x.val - word a x.val.length y.val ⦄ := by
  unfold blast.Gates.sub
  step with not_word_spec g y hg as ⟨r, hr⟩
  cases r with
  | Err e => refused (Grown.refl hg)
  | Ok n =>
  obtain ⟨h1, h2⟩ := hr n rfl
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  have dn : (alloc.vec.Vec.deref n).val = n.val := by simp [alloc.vec.Vec.deref]
  have sum := add_carry_spec g x (alloc.vec.Vec.deref n) blast.TRUE hg
  step with sum as ⟨r, hr⟩
  obtain ⟨k, h⟩ := hr
  refine ⟨k, fun z hz => ⟨(h z hz).1, fun a ha => ?_⟩⟩
  obtain ⟨h3, h4⟩ := (h z hz).2 a ha
  rw [dn] at h3 h4
  have h5 := h2 a
  have hx := value_lt a x.val
  have h6 : y.val.length = x.val.length := by omega
  refine ⟨h6, ?_⟩
  rw [bit_true ha k.inv] at h4
  rw [h6] at h5
  apply BitVec.eq_of_toNat_eq
  simp only [word, BitVec.toNat_sub, BitVec.toNat_ofNat, h4, Nat.mod_mod, Bool.toNat_true]
  have hy : value a y.val < 2 ^ x.val.length := by omega
  rw [Nat.mod_eq_of_lt hx, Nat.mod_eq_of_lt hy]
  congr 1
  omega

theorem value_zero (a : Assignment) {g : List blast.Gate} (ha : Fits g a) (hg : Inv g) (n : Nat) :
    value a (List.replicate n blast.FALSE) = 0 :=
  value_false _ _ fun l hl => by rw [List.eq_of_mem_replicate hl, bit_false ha hg]

theorem neg_spec' (g : blast.Gates) (x : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.neg g x ⦃ GivesWord g x.val.length fun a z =>
      word a x.val.length z = - word a x.val.length x.val ⦄ := by
  unfold blast.Gates.neg
  dsimp only
  step as ⟨z0, hz0⟩
  have dz : (alloc.vec.Vec.deref z0).val = List.replicate x.val.length blast.FALSE := by
    simp [alloc.vec.Vec.deref, hz0]
  apply WP.spec_mono (sub_spec g _ x hg)
  rintro r ⟨k, h⟩
  rw [dz, List.length_replicate] at h
  refine ⟨k, fun z hz => ⟨(h z hz).1, fun a ha => ?_⟩⟩
  have := ((h z hz).2 a ha).2
  simp only
  rw [this, word, value_zero a ha k.inv]
  simp

theorem eq_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.eq g x y ⦃ r => Grown g r.2 ∧ ∀ l, r.1 = .Ok l → y.val.length = x.val.length ∧
      ∀ a, Fits r.2.gates.val a → bit a l = decide (value a x.val = value a y.val) ⦄ := by
  unfold blast.Gates.eq blast.Gates.eq_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact ⟨Grown.refl hg, by rintro _ ⟨⟩⟩
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  apply loop.spec_decr_nat (measure := fun (_, _, i) => x.val.length - i.val)
    (inv := fun (d, e, i) => i.val ≤ x.val.length ∧ Grown g d ∧
      ∀ a, Fits d.gates.val a → bit a e =
        decide (value a (x.val.take i.val) = value a (y.val.take i.val)))
  · rintro ⟨d, e, i⟩ ⟨hi, hd, hv⟩
    simp only at hi hd hv ⊢
    unfold blast.Gates.eq_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      have h2 : i.val < y.val.length := by omega
      step as ⟨p, hp⟩
      step as ⟨q, hq⟩
      step with xor_spec d p q hd.inv as ⟨r, d1, hr⟩
      obtain ⟨k1, hr⟩ := hr
      cases r with
      | Err e => refused' (hd.trans k1)
      | Ok l =>
      obtain ⟨_, r1⟩ := hr l rfl
      simp only [core.result.Result.Insts.CoreOpsTry.branch]
      step with ite_spec d1 l blast.FALSE e k1.inv as ⟨r, d2, hr⟩
      obtain ⟨k2, hr⟩ := hr
      cases r with
      | Err e => refused' ((hd.trans k1).trans k2)
      | Ok m =>
      obtain ⟨_, r2⟩ := hr m rfl
      simp only
      step as ⟨i', hi'⟩
      refine ⟨by omega, (hd.trans k1).trans k2, fun a ha => ?_, by omega⟩
      have a1 := k2.fits ha
      have lx := value_lt a (x.val.take i.val)
      have ly := value_lt a (y.val.take i.val)
      rw [List.length_take, Nat.min_eq_left (by omega)] at lx ly
      rw [r2 a ha, hi', value_take _ _ _ h1, value_take _ _ _ h2, ← hp, ← hq]
      simp only [r1 a a1, hv a (k1.fits a1), bit_false a1 k1.inv]
      cases bit a p <;> cases bit a q <;> simp <;> omega
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      refine ⟨hw, fun a ha => ?_⟩
      rw [hv a ha, h1, List.take_length, ← hw, List.take_length]
  · exact ⟨Nat.zero_le _, Grown.refl hg, fun a ha => by simp [bit_true ha hg, value]⟩

theorem less_spec (g : blast.Gates) (x y : Slice I32) (c : I32) (hg : Inv g.gates.val) :
    blast.Gates.less g x y c ⦃ r => Grown g r.2 ∧ ∀ l, r.1 = .Ok l → y.val.length = x.val.length ∧
      ∀ a, Fits r.2.gates.val a →
        bit a l = decide (value a x.val < value a y.val + (bit a c).toNat) ⦄ := by
  unfold blast.Gates.less blast.Gates.less_loop
  dsimp only
  split
  · simp only [WP.spec_ok]; exact ⟨Grown.refl hg, by rintro _ ⟨⟩⟩
  have hw : y.val.length = x.val.length := by
    have := ‹¬ _›; simp at this; scalar_tac
  apply loop.spec_decr_nat (measure := fun (_, _, i) => x.val.length - i.val)
    (inv := fun (d, e, i) => i.val ≤ x.val.length ∧ Grown g d ∧
      ∀ a, Fits d.gates.val a → bit a e =
        decide (value a (x.val.take i.val) < value a (y.val.take i.val) + (bit a c).toNat))
  · rintro ⟨d, e, i⟩ ⟨hi, hd, hv⟩
    simp only at hi hd hv ⊢
    unfold blast.Gates.less_loop.body
    dsimp only
    split
    · have h1 : i.val < x.val.length := by scalar_tac
      have h2 : i.val < y.val.length := by omega
      step as ⟨p, hp⟩
      step as ⟨b, hb⟩
      split
      · have hb := hb ‹_›
        have := hb.ne_min hd.inv
        step as ⟨m, hm⟩
        step as ⟨q, hq⟩
        step with maj_spec d m q e hd.inv as ⟨r, d1, hr⟩
        obtain ⟨k1, hr⟩ := hr
        cases r with
        | Err e => refused' (hd.trans k1)
        | Ok l =>
        obtain ⟨_, r1⟩ := hr l rfl
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        step as ⟨i', hi'⟩
        refine ⟨by omega, hd.trans k1, fun a ha => ?_, by omega⟩
        have lx := value_lt a (x.val.take i.val)
        have ly := value_lt a (y.val.take i.val)
        have lc := (bit a c).toNat_le
        rw [List.length_take, Nat.min_eq_left (by omega)] at lx ly
        rw [r1 a ha, hi', value_take _ _ _ h1, value_take _ _ _ h2, ← hp, ← hq]
        simp only [bit_neg a hb.1 hm, hv a (k1.fits ha)]
        cases bit a p <;> cases bit a q <;> simp <;> omega
      · simp only [WP.spec_ok]; exact ⟨hd, by rintro _ ⟨⟩⟩
    · have h1 : i.val = x.val.length := by scalar_tac
      simp only [WP.spec_ok]
      refine ⟨hd, ?_⟩
      rintro _ ⟨⟩
      refine ⟨hw, fun a ha => ?_⟩
      rw [hv a ha, h1, List.take_length, ← hw, List.take_length]
  · refine ⟨Nat.zero_le _, Grown.refl hg, fun a ha => ?_⟩
    cases h : bit a c <;> simp [value]

/-! The same in the operators of `BitVec`. -/

theorem word_inj (a : Assignment) {x y : List I32} (h : y.length = x.length) :
    word a x.length x = word a x.length y ↔ value a x = value a y := by
  have hx := value_lt a x
  have hy := value_lt a y
  rw [h] at hy
  rw [← BitVec.toNat_inj, word, word, BitVec.toNat_ofNat, BitVec.toNat_ofNat, Nat.mod_eq_of_lt hx,
    Nat.mod_eq_of_lt hy]

theorem toNat_word (a : Assignment) {n : Nat} {x : List I32} (h : x.length = n) :
    (word a n x).toNat = value a x := by
  rw [word, BitVec.toNat_ofNat, Nat.mod_eq_of_lt (h ▸ value_lt a x)]

/-- The sign of a word is the literal that `top` gives. -/
theorem msb_word (a : Assignment) {g : List blast.Gate} (ha : Fits g a) (hg : Inv g) {x : List I32}
    {l : I32} (h : (x = [] ∧ l = blast.FALSE) ∨ x[x.length - 1]? = some l) :
    (word a x.length x).msb = bit a l := by
  rw [BitVec.msb_eq_getLsbD_last, getLsbD_word]
  rcases h with ⟨rfl, rfl⟩ | h
  · simp [bit_false ha hg]
  · have := (List.getElem?_eq_some_iff.1 h).1
    simp [bitAt, h]; omega

theorem signed_spec (g : blast.Gates) (x y : Slice I32) (b : I32) (hg : Inv g.gates.val)
    (hw : y.val.length = x.val.length) :
    blast.Gates.signed g x y b ⦃ Gives g fun a =>
      (word a x.val.length x.val).msb ^^ (word a x.val.length y.val).msb ^^ bit a b ⦄ := by
  unfold blast.Gates.signed
  step with top_spec as ⟨p, hp⟩
  step with top_spec as ⟨q, hq⟩
  step with xor_spec g p q hg as ⟨r, d, hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e => refused' (gives_err k)
  | Ok s =>
  obtain ⟨_, r1⟩ := hr s rfl
  have next := xor_spec d s b k.inv
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with next as ⟨r, hr⟩
  obtain ⟨k2, hr⟩ := hr
  refine ⟨k.trans k2, fun l hl => ⟨(hr l hl).1, fun a ha => ?_⟩⟩
  have a1 := k2.fits ha
  have a0 := k.fits a1
  rw [(hr l hl).2 a ha]
  simp only
  rw [r1 a a1, msb_word a a0 hg hp, ← hw, msb_word a a0 hg hq]

/-- The call returned a literal, whose value is `f` for words of the same width. -/
def Tells (g : blast.Gates) (x y : Slice I32) (f : (n : Nat) → BitVec n → BitVec n → Bool)
    (r : Answer I32 × blast.Gates) : Prop :=
  Grown g r.2 ∧ ∀ l, r.1 = .Ok l → y.val.length = x.val.length ∧
    ∀ a, Fits r.2.gates.val a →
      bit a l = f x.val.length (word a x.val.length x.val) (word a x.val.length y.val)

theorem eq_word (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.eq g x y ⦃ Tells g x y fun _ p q => p == q ⦄ := by
  apply WP.spec_mono (eq_spec g x y hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun l hl => ⟨(h l hl).1, fun a ha => ?_⟩⟩
  rw [(h l hl).2 a ha, Bool.eq_iff_iff]
  simp [word_inj a (h l hl).1]

theorem ult_word (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.ult g x y ⦃ Tells g x y fun _ p q => p.ult q ⦄ := by
  unfold blast.Gates.ult
  apply WP.spec_mono (less_spec g x y blast.FALSE hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun l hl => ⟨(h l hl).1, fun a ha => ?_⟩⟩
  beta_reduce
  rw [(h l hl).2 a ha, BitVec.ult_eq_decide, toNat_word a rfl, toNat_word a (h l hl).1,
    bit_false ha k.inv]
  rfl

theorem ule_word (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.ule g x y ⦃ Tells g x y fun _ p q => p.ule q ⦄ := by
  unfold blast.Gates.ule
  apply WP.spec_mono (less_spec g x y blast.TRUE hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun l hl => ⟨(h l hl).1, fun a ha => ?_⟩⟩
  beta_reduce
  rw [(h l hl).2 a ha, BitVec.ule_eq_decide, toNat_word a rfl, toNat_word a (h l hl).1,
    bit_true ha k.inv]
  simp

theorem slt_word (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.slt g x y ⦃ Tells g x y fun _ p q => p.slt q ⦄ := by
  unfold blast.Gates.slt
  step with ult_word g x y hg as ⟨r, d, hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e => refused' ⟨k, by rintro _ ⟨⟩⟩
  | Ok b =>
  obtain ⟨hw, r1⟩ := hr b rfl
  have next := signed_spec d x y b k.inv hw
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with next as ⟨r, hr⟩
  obtain ⟨k2, hr⟩ := hr
  refine ⟨k.trans k2, fun l hl => ⟨hw, fun a ha => ?_⟩⟩
  beta_reduce
  rw [(hr l hl).2 a ha, BitVec.slt_eq_ult]
  simp only [r1 a (k2.fits ha)]

theorem sle_word (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.sle g x y ⦃ Tells g x y fun _ p q => p.sle q ⦄ := by
  unfold blast.Gates.sle
  step with ule_word g x y hg as ⟨r, d, hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e => refused' ⟨k, by rintro _ ⟨⟩⟩
  | Ok b =>
  obtain ⟨hw, r1⟩ := hr b rfl
  have next := signed_spec d x y b k.inv hw
  simp only [core.result.Result.Insts.CoreOpsTry.branch]
  step with next as ⟨r, hr⟩
  obtain ⟨k2, hr⟩ := hr
  refine ⟨k.trans k2, fun l hl => ⟨hw, fun a ha => ?_⟩⟩
  beta_reduce
  rw [(hr l hl).2 a ha, BitVec.sle_eq_not_slt, BitVec.slt_eq_ult]
  simp only [r1 a (k2.fits ha), BitVec.ule_eq_not_ult]
  generalize (word a _ x.val).msb = p, (word a _ y.val).msb = q, BitVec.ult _ _ = t
  cases p <;> cases q <;> cases t <;> rfl

theorem bitwise_word (g : blast.Gates) (o : blast.Bitwise) (x y : Slice I32)
    (f : (n : Nat) → BitVec n → BitVec n → BitVec n)
    (hf : ∀ n p q i, i < n → (f n p q).getLsbD i = Bitwise.fn o (p.getLsbD i) (q.getLsbD i))
    (hg : Inv g.gates.val) :
    blast.Gates.bitwise g o x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧ word a x.val.length z =
        f _ (word a x.val.length x.val) (word a x.val.length y.val) ⦄ := by
  apply WP.spec_mono (bitwise_spec g o x y hg)
  rintro r ⟨k, h⟩
  refine ⟨k, fun z hz => ⟨(h z hz).1, fun a ha => ⟨((h z hz).2 a ha).1, word_ext fun i hi => ?_⟩⟩⟩
  rw [hf _ _ _ i hi, getLsbD_word, getLsbD_word, ((h z hz).2 a ha).2 i hi]
  simp [hi]

theorem and_word_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.and_word g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧ word a x.val.length z =
        word a x.val.length x.val &&& word a x.val.length y.val ⦄ := by
  unfold blast.Gates.and_word
  exact bitwise_word g .And x y (fun _ p q => p &&& q) (by simp [Bitwise.fn]) hg

theorem or_word_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.or_word g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧ word a x.val.length z =
        word a x.val.length x.val ||| word a x.val.length y.val ⦄ := by
  unfold blast.Gates.or_word
  exact bitwise_word g .Or x y (fun _ p q => p ||| q) (by simp [Bitwise.fn]) hg

theorem xor_word_spec (g : blast.Gates) (x y : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.xor_word g x y ⦃ GivesWord g x.val.length fun a z =>
      y.val.length = x.val.length ∧ word a x.val.length z =
        word a x.val.length x.val ^^^ word a x.val.length y.val ⦄ := by
  unfold blast.Gates.xor_word
  exact bitwise_word g .Xor x y (fun _ p q => p ^^^ q) (by simp [Bitwise.fn]) hg

theorem not_word_word (g : blast.Gates) (x : Slice I32) (hg : Inv g.gates.val) :
    blast.Gates.not_word g x ⦃ r => ∀ z, r = .Ok z → z.val.length = x.val.length ∧
      ∀ a, word a x.val.length z.val = ~~~ word a x.val.length x.val ⦄ := by
  apply WP.spec_mono (not_word_spec g x hg)
  intro r h z hz
  obtain ⟨h1, h2⟩ := h z hz
  refine ⟨h1, fun a => BitVec.eq_of_toNat_eq ?_⟩
  rw [BitVec.toNat_not, toNat_word a h1, toNat_word a rfl]
  have := h2 a
  omega

theorem concat_word (a : Assignment) (x y : List I32) :
    word a (x.length + y.length) (y ++ x) = word a x.length x ++ word a y.length y := by
  apply word_ext
  intro i hi
  rw [BitVec.getLsbD_append, getLsbD_word, getLsbD_word, bitAt_append]
  split
  · simp [*]
  · have : i - y.length < x.length := by omega
    simp [*]

theorem extract_word (a : Assignment) (x : List I32) (l n : Nat) (h : l + n ≤ x.length) :
    word a n ((x.drop l).take n) = (word a x.length x).extractLsb' l n := by
  apply word_ext
  intro i hi
  have : l + i < x.length := by omega
  rw [BitVec.getLsbD_extractLsb', getLsbD_word]
  simp [bitAt, hi, this, List.getElem?_drop]

theorem extend_word (a : Assignment) (x : List I32) (n : Nat) (f : I32) (i : Nat) (hi : i < n) :
    bitAt a (x ++ List.replicate (n - x.length) f) i =
      if i < x.length then bitAt a x i else bit a f := by
  rw [bitAt_append]
  split
  · rfl
  · rw [bitAt, List.getElem?_replicate, ite_eq_left (by omega)]; rfl

end ScBlast
