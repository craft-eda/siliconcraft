import ScBlast.Spec
import ScLrat.Invariant
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! The gates: values of the inputs extend to all variables, each gate function returns a literal
with its value, and each clause of a gate holds. -/

namespace ScBlast

abbrev Answer (α : Type) := core.result.Result α blast.BlastError

/-- The literal is one of the first `n` variables or its negation. -/
def Below (n : Nat) (l : I32) : Prop := l.val ≠ 0 ∧ l.val.natAbs < n

/-- The value that the gate gives its output, the variable `v`. -/
def output (a : Assignment) (v : Nat) : blast.Gate → Bool
  | .Input => a v
  | .True => true
  | .And x y => bit a x && bit a y
  | .Xor x y => bit a x ^^ bit a y
  | .Ite c t e => if bit a c then bit a t else bit a e
  | .Maj x y z => bit a x && bit a y || bit a x && bit a z || bit a y && bit a z

/-- The operands of the gate are below `n`. -/
def Operands (n : Nat) : blast.Gate → Prop
  | .Input | .True => True
  | .And x y | .Xor x y => Below n x ∧ Below n y
  | .Ite x y z | .Maj x y z => Below n x ∧ Below n y ∧ Below n z

/-- Each gate holds. -/
def Fits (g : List blast.Gate) (a : Assignment) : Prop := ∀ v x, g[v]? = some x → a v = output a v x

structure Inv (g : List blast.Gate) : Prop where
  two : 2 ≤ g.length
  small : g.length ≤ 1073741825
  zero : g[0]? = some .Input
  one : g[1]? = some .True
  ops : ∀ v x, g[v]? = some x → Operands v x

theorem bit_congr {a b : Assignment} {n l} (h : ∀ v < n, a v = b v) (hl : Below n l) :
    bit a l = bit b l := by
  simp only [bit, h _ hl.2]

theorem output_congr {a b : Assignment} {v x} (h : ∀ u < v, a u = b u) (hv : x = .Input → a v = b v)
    (hx : Operands v x) : output a v x = output b v x := by
  cases x
  case Input => exact hv rfl
  case True => rfl
  all_goals simp only [output, Operands] at *
  case And | Xor => rw [bit_congr h hx.1, bit_congr h hx.2]
  case Ite | Maj => simp only [bit_congr h hx.1, bit_congr h hx.2.1, bit_congr h hx.2.2]

/-- Each value of the inputs extends to an assignment for which each gate holds. -/
theorem exists_fits (g : List blast.Gate) (hg : ∀ v x, g[v]? = some x → Operands v x)
    (i : Assignment) : ∃ a, Fits g a ∧ (∀ v, g[v]? = some .Input → a v = i v) ∧
      ∀ v, g.length ≤ v → a v = i v := by
  induction g using List.reverseRecOn with
  | nil => exact ⟨i, by simp [Fits], by simp, by simp⟩
  | append_singleton g x ih =>
    have old : ∀ v y, g[v]? = some y → (g ++ [x])[v]? = some y := fun v y h => by
      rw [List.getElem?_append_left (List.getElem?_eq_some_iff.1 h).1]; exact h
    obtain ⟨a, h1, h2, h3⟩ := ih fun v y h => hg v y (old v y h)
    have hx := hg g.length x (by simp)
    generalize hb : Function.update a g.length (output a g.length x) = b
    have same : ∀ v < g.length, a v = b v := fun v hv => by
      rw [← hb, Function.update_of_ne (by omega)]
    have out : b g.length = output a g.length x := by rw [← hb, Function.update_self]
    have new : ∀ v y, (g ++ [x])[v]? = some y → g[v]? = some y ∨ v = g.length ∧ y = x := by
      intro v y h
      rcases Nat.lt_trichotomy v g.length with hv | hv | hv
      · left; rwa [List.getElem?_append_left hv] at h
      · right; subst hv; simp at h; exact ⟨rfl, h.symm⟩
      · rw [List.getElem?_eq_none (by simp; omega)] at h; simp at h
    have top : b g.length = output b g.length x :=
      out.trans (output_congr same (fun h => by rw [out, h]; rfl) hx)
    refine ⟨b, fun v y h => ?_, fun v h => ?_, fun v hv => ?_⟩
    · rcases new v y h with h | ⟨rfl, rfl⟩
      · have hv := (List.getElem?_eq_some_iff.1 h).1
        rw [← same v hv, h1 v y h]
        exact output_congr (fun u hu => same u (by omega)) (fun _ => same v hv) (hg v y (old v y h))
      · exact top
    · rcases new v _ h with h | ⟨rfl, rfl⟩
      · rw [← same v (List.getElem?_eq_some_iff.1 h).1]; exact h2 v h
      · rw [out]; exact h3 _ (Nat.le_refl _)
    · simp at hv
      rw [← hb, Function.update_of_ne (by omega)]; exact h3 v (by omega)

theorem holds_iff (a : Assignment) (l : I32) : Holds a l ↔ bit a l = true := by
  unfold Holds bit; split <;> simp

theorem bit_neg (a : Assignment) {l m : I32} (h : l.val ≠ 0) (hm : m.val = -l.val) :
    bit a m = !bit a l := by
  unfold bit
  rw [hm, Int.natAbs_neg]
  by_cases h0 : 0 < l.val
  · rw [ite_eq_right (by omega), ite_eq_left h0]
  · rw [ite_eq_left (by omega), ite_eq_right h0, Bool.not_not]

theorem Below.neg {n} {l m : I32} (h : Below n l) (hm : m.val = -l.val) : Below n m := by
  unfold Below at *; omega

theorem Below.mono {n k} {l : I32} (h : Below n l) (hk : n ≤ k) : Below k l :=
  ⟨h.1, by have := h.2; omega⟩

theorem Fits.true {g a} (h : Fits g a) (hg : Inv g) {l : I32} (hl : l.val = 1) : bit a l = true := by
  have := h 1 _ hg.one
  simpa [bit, hl, output] using this

theorem Fits.false {g a} (h : Fits g a) (hg : Inv g) {l : I32} (hl : l.val = -1) :
    bit a l = false := by
  have := h 1 _ hg.one
  simpa [bit, hl, output] using this

/-- The call kept the gates and may have added some. -/
structure Grown (g g' : blast.Gates) : Prop where
  inv : Inv g'.gates.val
  keep : g.gates.val <+: g'.gates.val

theorem Grown.refl {g : blast.Gates} (h : Inv g.gates.val) : Grown g g := ⟨h, List.prefix_rfl⟩

theorem Grown.trans {g g' g''} (h : Grown g g') (h' : Grown g' g'') : Grown g g'' :=
  ⟨h'.inv, h.keep.trans h'.keep⟩

theorem Fits.prefix {g g' a} (h : Fits g' a) (hg : g <+: g') : Fits g a := by
  intro v x hv
  obtain ⟨t, rfl⟩ := hg
  exact h v x (by rw [List.getElem?_append_left (List.getElem?_eq_some_iff.1 hv).1]; exact hv)

theorem Grown.fits {g g'} (h : Grown g g') {a} (ha : Fits g'.gates.val a) : Fits g.gates.val a :=
  ha.prefix h.keep

theorem Grown.below {g g'} (h : Grown g g') {l} (hl : Below g.gates.val.length l) :
    Below g'.gates.val.length l := hl.mono h.keep.length_le

/-- The call returned a literal with the value `f`, or refused. -/
def Gives (g : blast.Gates) (f : Assignment → Bool) (r : Answer I32 × blast.Gates) : Prop :=
  Grown g r.2 ∧ ∀ l, r.1 = .Ok l →
    Below r.2.gates.val.length l ∧ ∀ a, Fits r.2.gates.val a → bit a l = f a

theorem gives_same {g : blast.Gates} (h : Inv g.gates.val) {f l} (hl : Below g.gates.val.length l)
    (e : ∀ a, Fits g.gates.val a → bit a l = f a) : Gives g f (.Ok l, g) := by
  refine ⟨Grown.refl h, ?_⟩
  rintro _ ⟨⟩
  exact ⟨hl, e⟩

theorem gives_err {g g' : blast.Gates} (h : Grown g g') {f e} : Gives g f (.Err e, g') :=
  ⟨h, by rintro _ ⟨⟩⟩

@[step]
theorem known_spec (g : blast.Gates) (l : I32) :
    blast.Gates.known g l ⦃ b => b = true → Below g.gates.val.length l ⦄ := by
  unfold blast.Gates.known Below
  split
  · have h := ScLrat.cast_i32 l (by scalar_tac)
    step as ⟨i, hi⟩
    step as ⟨j, hj⟩
    have : j.val = i.val := by rw [hj, ScLrat.cast_usize]
    simp only [decide_eq_true_eq]
    intro hb
    scalar_tac
  split
  · split
    · rename_i h0 h1 h2
      have h3 : l ≠ core.num.I32.MIN := by simpa using h2
      have : l.val ≠ I32.min := fun e => h3 (IScalar.eq_of_val_eq (by
        rw [e]; simp [core.num.I32.MIN, I32.rMin, I32.min, I32.numBits]))
      step as ⟨m, hm⟩
      have h := ScLrat.cast_i32 m (by scalar_tac)
      step as ⟨i, hi⟩
      step as ⟨j, hj⟩
      have : j.val = i.val := by rw [hj, ScLrat.cast_usize]
      simp only [decide_eq_true_eq]
      intro hb
      scalar_tac
    · simp
  · simp

theorem cast_u32_i32 (x : U32) (h : x.val ≤ 1073741824) : (UScalar.hcast .I32 x).val = x.val := by
  rw [UScalar.hcast_val_eq]
  simp
  exact Int.bmod_eq_of_le (by omega) (by omega)

/-- A new variable, with the gate that defines it. -/
theorem push_spec (g : blast.Gates) (x : blast.Gate) (hg : Inv g.gates.val)
    (hx : Operands g.gates.val.length x) :
    blast.Gates.push g x ⦃ r => Grown g r.2 ∧ ∀ l, r.1 = .Ok l →
      r.2.gates.val = g.gates.val ++ [x] ∧ l.val = g.gates.val.length ⦄ := by
  unfold blast.Gates.push blast.MAX_VARS
  have hs := hg.small
  have h2 := hg.two
  step as ⟨v, hv⟩
  have hv : v.val = g.gates.val.length := by
    rw [hv, ScLrat.cast_usize_u32 _ (by scalar_tac)]; simp
  split
  · simp only [WP.spec_ok]; exact ⟨Grown.refl hg, by simp⟩
  step as ⟨w, hw⟩
  step as ⟨l, hl⟩
  have hl : l.val = g.gates.val.length := by
    rw [hl, cast_u32_i32 v (by scalar_tac), hv]
  refine ⟨⟨⟨?_, ?_, ?_, ?_, ?_⟩, ?_⟩, ?_⟩ <;> simp only [hw]
  · simp; omega
  · have : v.val ≤ 1073741824 := by scalar_tac
    simp; omega
  · rw [List.getElem?_append_left (by omega)]; exact hg.zero
  · rw [List.getElem?_append_left (by omega)]; exact hg.one
  · intro u y h
    rcases Nat.lt_trichotomy u g.gates.val.length with hu | hu | hu
    · exact hg.ops u y (by rwa [List.getElem?_append_left hu] at h)
    · subst hu; simp at h; exact h ▸ hx
    · rw [List.getElem?_eq_none (by simp; omega)] at h; simp at h
  · exact List.prefix_append _ _
  · rintro _ ⟨⟩; exact ⟨trivial, hl⟩

theorem push_gives (g : blast.Gates) (x : blast.Gate) (hg : Inv g.gates.val)
    (hx : Operands g.gates.val.length x) {f} (hf : ∀ a v, output a v x = f a) :
    blast.Gates.push g x ⦃ Gives g f ⦄ := by
  apply WP.spec_mono (push_spec g x hg hx)
  rintro ⟨r, g'⟩ ⟨h1, h2⟩
  refine ⟨h1, fun l hl => ?_⟩
  obtain ⟨h3, h4⟩ := h2 l hl
  have := hg.two
  refine ⟨⟨by omega, by simp only [h3]; simp; omega⟩, fun a ha => ?_⟩
  have := ha g.gates.val.length x (by simp only [h3]; simp)
  rw [hf] at this
  rw [← this, bit, ite_eq_left (by omega), h4, Int.natAbs_natCast]

theorem below_const {g} (h : Inv g) {l : I32} (hl : l.val = 1 ∨ l.val = -1) : Below g.length l :=
  ⟨by omega, by have := h.two; omega⟩

@[simp] theorem val_true : blast.TRUE.val = 1 := by simp [blast.TRUE]
@[simp] theorem val_false : blast.FALSE.val = -1 := by simp [blast.FALSE]

theorem bit_true {g a} (h : Fits g a) (hg : Inv g) : bit a blast.TRUE = true :=
  h.true hg val_true
theorem bit_false {g a} (h : Fits g a) (hg : Inv g) : bit a blast.FALSE = false :=
  h.false hg val_false

theorem Below.ne_min {g l} (hg : Inv g) (h : Below g.length l) : -2147483647 ≤ l.val := by
  have := hg.small; have := h.2; omega

/-- One branch: the call returned `l`, which has the value for each assignment that fits. -/
macro "leaf " hg:term ", " hl:term : tactic => `(tactic| (
  try simp only [WP.spec_ok]
  exact gives_same $hg $hl fun s hs => by simp [*, bit_true hs $hg, bit_false hs $hg]))

@[step]
theorem and_spec (g : blast.Gates) (a b : I32) (hg : Inv g.gates.val) :
    blast.Gates.and g a b ⦃ Gives g (fun s => bit s a && bit s b) ⦄ := by
  unfold blast.Gates.and
  step as ⟨b1, h1⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b2, h2⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  replace h1 := h1 ‹_›
  replace h2 := h2 ‹_›
  have f := below_const hg (l := blast.FALSE) (by simp)
  have m2 := h2.ne_min hg
  split; · leaf hg, f
  split; · leaf hg, f
  step as ⟨nb, hnb⟩
  have n2 := fun s => bit_neg s h2.1 hnb
  split; · leaf hg, f
  split; · leaf hg, h2
  split; · leaf hg, h2
  split; · leaf hg, h1
  exact push_gives g (.And a b) hg ⟨h1, h2⟩ fun _ _ => rfl

@[step]
theorem xor_spec (g : blast.Gates) (a b : I32) (hg : Inv g.gates.val) :
    blast.Gates.xor g a b ⦃ Gives g (fun s => bit s a ^^ bit s b) ⦄ := by
  unfold blast.Gates.xor
  step as ⟨b1, h1⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b2, h2⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  replace h1 := h1 ‹_›
  replace h2 := h2 ‹_›
  have f := below_const hg (l := blast.FALSE) (by simp)
  have t := below_const hg (l := blast.TRUE) (by simp)
  have m1 := h1.ne_min hg
  have m2 := h2.ne_min hg
  split; · leaf hg, h2
  split; · leaf hg, h1
  split
  · step as ⟨nb, hnb⟩
    have n2 := fun s => bit_neg s h2.1 hnb
    leaf hg, (h2.neg hnb)
  split
  · step as ⟨na, hna⟩
    have n1 := fun s => bit_neg s h1.1 hna
    leaf hg, (h1.neg hna)
  split; · leaf hg, f
  step as ⟨nb, hnb⟩
  have n2 := fun s => bit_neg s h2.1 hnb
  split; · leaf hg, t
  exact push_gives g (.Xor a b) hg ⟨h1, h2⟩ fun _ _ => rfl

theorem Gives.congr {g f f' r} (h : Gives g f r) (e : ∀ a, Fits g.gates.val a → f a = f' a) :
    Gives g f' r :=
  ⟨h.1, fun l hl => ⟨(h.2 l hl).1, fun a ha => by rw [(h.2 l hl).2 a ha, e a (h.1.fits ha)]⟩⟩

@[step]
theorem or_spec (g : blast.Gates) (a b : I32) (hg : Inv g.gates.val) :
    blast.Gates.or g a b ⦃ Gives g (fun s => bit s a || bit s b) ⦄ := by
  unfold blast.Gates.or
  step as ⟨b1, h1⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b2, h2⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  replace h1 := h1 ‹_›
  replace h2 := h2 ‹_›
  have m1 := h1.ne_min hg
  have m2 := h2.ne_min hg
  step as ⟨na, hna⟩
  step as ⟨nb, hnb⟩
  step as ⟨r, g', hr⟩
  obtain ⟨k, hr⟩ := hr
  cases r with
  | Err e =>
    simp [core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    exact gives_err k
  | Ok n =>
    obtain ⟨h3, h4⟩ := hr n rfl
    simp only [core.result.Result.Insts.CoreOpsTry.branch]
    have m3 := h3.ne_min k.inv
    step as ⟨l, hl⟩
    refine ⟨k, ?_⟩
    rintro _ ⟨⟩
    refine ⟨h3.neg hl, fun s hs => ?_⟩
    rw [bit_neg s h3.1 hl, h4 s hs]
    simp only
    rw [bit_neg s h1.1 hna, bit_neg s h2.1 hnb]
    simp

/-- The rest of the call is another gate function with the same value. -/
theorem gives_by {g f f'} {m : Result (Answer I32 × blast.Gates)} (h : m ⦃ Gives g f ⦄)
    (e : ∀ a, Fits g.gates.val a → f a = f' a) : m ⦃ Gives g f' ⦄ :=
  WP.spec_mono h fun _ h => h.congr e

@[step]
theorem ite_spec (g : blast.Gates) (c t e : I32) (hg : Inv g.gates.val) :
    blast.Gates.ite g c t e ⦃ Gives g (fun s => if bit s c then bit s t else bit s e) ⦄ := by
  unfold blast.Gates.ite
  step as ⟨b1, h1⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b2, h2⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b3, h3⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  replace h1 := h1 ‹_›
  replace h2 := h2 ‹_›
  replace h3 := h3 ‹_›
  have m1 := h1.ne_min hg
  split; · leaf hg, h2
  split; · leaf hg, h2
  split; · leaf hg, h3
  split
  · step as ⟨nc, hnc⟩
    exact gives_by (and_spec g nc e hg) fun s hs => by
      simp [*, bit_neg s h1.1 hnc, bit_false hs hg]
  split
  · exact gives_by (and_spec g c t hg) fun s hs => by
      simp [*, bit_false hs hg]
  split
  · exact gives_by (or_spec g c e hg) fun s hs => by
      simp [*, bit_true hs hg]
  split
  · step as ⟨nc, hnc⟩
    exact gives_by (or_spec g nc t hg) fun s hs => by
      simp [*, bit_neg s h1.1 hnc, bit_true hs hg]
  exact push_gives g (.Ite c t e) hg ⟨h1, h2, h3⟩ fun _ _ => rfl

@[step]
theorem maj_spec (g : blast.Gates) (a b c : I32) (hg : Inv g.gates.val) :
    blast.Gates.maj g a b c ⦃ Gives g (fun s =>
      bit s a && bit s b || bit s a && bit s c || bit s b && bit s c) ⦄ := by
  unfold blast.Gates.maj
  step as ⟨b1, h1⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b2, h2⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  step as ⟨b3, h3⟩
  split
  swap; · simp only [WP.spec_ok]; exact gives_err (Grown.refl hg)
  replace h1 := h1 ‹_›
  replace h2 := h2 ‹_›
  replace h3 := h3 ‹_›
  iterate 3
    split
    · simp only [WP.spec_ok]
      refine gives_same hg ‹_› fun s _ => ?_
      subst_vars
      cases bit s _ <;> cases bit s _ <;> rfl
  iterate 3
    split
    · refine gives_by (and_spec g _ _ hg) fun s hs => ?_
      subst_vars
      simp [bit_false hs hg]
  iterate 3
    split
    · refine gives_by (or_spec g _ _ hg) fun s hs => ?_
      subst_vars
      simp [bit_true hs hg]
      grind
  exact push_gives g (.Maj a b c) hg ⟨h1, h2, h3⟩ fun _ _ => rfl

end ScBlast
