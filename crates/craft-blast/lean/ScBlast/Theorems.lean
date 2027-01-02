import ScBlast.Division
import ScBlast.Clauses
import ScLrat.Theorems
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies of_spec returns)

/-! The theorems about the bit-blaster. `ScBlast/Spec.lean` defines every word in them. -/

namespace ScBlast

theorem new_spec : blast.Gates.new ⦃ g => Inv g.gates.val ⦄ := by
  unfold blast.Gates.new
  step as ⟨g, hg⟩
  step as ⟨g', hg'⟩
  have e : g'.val = [.Input, .True] := by rw [hg', hg]; simp
  simp only [e]
  refine ⟨by simp, by simp, rfl, rfl, fun v x h => ?_⟩
  match v, h with
  | 0, h => cases h; trivial
  | 1, h => cases h; trivial
  | v + 2, h => simp at h

theorem vars_spec (g : blast.Gates) (hg : Inv g.gates.val) :
    blast.Gates.vars g ⦃ r => r.val + 1 = g.gates.val.length ⦄ := by
  unfold blast.Gates.vars
  have h1 := hg.two
  have h2 := hg.small
  step as ⟨i, hi⟩
  rw [ScLrat.cast_usize_u32 _ (by scalar_tac)]
  scalar_tac

theorem input_spec (g : blast.Gates) (hg : Inv g.gates.val) :
    blast.Gates.input g ⦃ r => Grown g r.2 ∧ ∀ l, r.1 = .Ok l →
      r.2.gates.val = g.gates.val ++ [.Input] ∧ l.val = g.gates.val.length ⦄ := by
  unfold blast.Gates.input
  exact push_spec g .Input hg trivial

theorem word_eq (a : Assignment) {n v : Nat} {w : List I32} (h : value a w = v % 2 ^ n) :
    word a n w = BitVec.ofNat n v := by
  rw [word, h]; apply BitVec.eq_of_toNat_eq; simp

/-- A literal as a word with one bit. -/
theorem word_bit (a : Assignment) (c : I32) : word a 1 [c] = 1#1 ↔ bit a c = true := by
  simp only [word, value]
  cases bit a c <;> decide

theorem carry_word (n : Nat) (b : Bool) :
    (BitVec.ofBool b).setWidth n = BitVec.ofNat n b.toNat := by
  apply BitVec.eq_of_toNat_eq
  cases b <;> simp

theorem two_of_three (x y z : Bool) :
    (x && y || x && z || y && z) = decide (2 ≤ x.toNat + y.toNat + z.toNat) := by
  cases x <;> cases y <;> cases z <;> rfl

/-- The quotient and the remainder as bit vectors. -/
theorem divided (a : Assignment) {x y q0 r0 q m : List I32}
    (h : (y.length = x.length ∧ q0.length = x.length ∧ r0.length = x.length ∧
        q.length = x.length ∧ m.length = x.length) ∧
      value a q = (if value a y = 0 then value a q0 else value a x / value a y) ∧
      value a m = (if value a y = 0 then value a r0 else value a x % value a y)) :
    (y.length = x.length ∧ q0.length = x.length ∧ r0.length = x.length ∧
        q.length = x.length ∧ m.length = x.length) ∧
      let n := x.length
      word a n q = (if word a n y = 0#n then word a n q0 else word a n x / word a n y) ∧
      word a n m = (if word a n y = 0#n then word a n r0 else word a n x % word a n y) := by
  obtain ⟨len, hq, hm⟩ := h
  obtain ⟨l1, l2, l3, l4, l5⟩ := id len
  have zero : word a x.length y = 0#x.length ↔ value a y = 0 := by
    rw [← BitVec.toNat_inj, toNat_word a l1]; simp
  refine ⟨len, BitVec.eq_of_toNat_eq ?_, BitVec.eq_of_toNat_eq ?_⟩
  · rw [toNat_word a l4, hq]
    by_cases h : value a y = 0
    · simp [zero, h, toNat_word a l2]
    · simp [zero, h, toNat_word a l1, toNat_word a (rfl : x.length = _)]
  · rw [toNat_word a l5, hm]
    by_cases h : value a y = 0
    · simp [zero, h, toNat_word a l3]
    · simp [zero, h, toNat_word a l1, toNat_word a (rfl : x.length = _)]

theorem binary {r : Answer (alloc.vec.Vec I32) × blast.Gates} {g : blast.Gates} {x y : Slice I32}
    {f : (n : Nat) → BitVec n → BitVec n → BitVec n}
    (h : GivesWord g x.val.length (fun a z => y.val.length = x.val.length ∧ word a x.val.length z =
      f _ (word a x.val.length x.val) (word a x.val.length y.val)) r) :
    Grown g r.2 ∧ ∀ a, Fits r.2.gates.val a → Binary x y r.1 f a :=
  h.imp id fun h a ha z hz => ⟨(h z hz).1, (h z hz).2 a ha⟩

theorem compare {r : Answer I32 × blast.Gates} {g : blast.Gates} {x y : Slice I32}
    {f : (n : Nat) → BitVec n → BitVec n → Bool} (h : Tells g x y f r) :
    Grown g r.2 ∧ ∀ a, Fits r.2.gates.val a → Compare x y r.1 f a :=
  h.imp id fun h a ha l hl => ⟨(h l hl).1, (h l hl).2 a ha⟩

/-- Each operator keeps the gates in order, and does what it promises. -/
theorem Op.sound {g f g'} (h : Op g f g') (hg : Inv g.gates.val) :
    Grown g g' ∧ ∀ a, Fits g'.gates.val a → f a := by
  cases h with
  | and e => exact (of_spec (and_spec _ _ _ hg) e).imp id fun h a ha l hl => (h l hl).2 a ha
  | or e => exact (of_spec (or_spec _ _ _ hg) e).imp id fun h a ha l hl => (h l hl).2 a ha
  | xor e => exact (of_spec (xor_spec _ _ _ hg) e).imp id fun h a ha l hl => (h l hl).2 a ha
  | ite e => exact (of_spec (ite_spec _ _ _ _ hg) e).imp id fun h a ha l hl => (h l hl).2 a ha
  | maj e =>
    exact (of_spec (maj_spec _ _ _ _ hg) e).imp id fun h a ha l hl =>
      ((h l hl).2 a ha).trans (two_of_three _ _ _)
  | ite_word e =>
    refine (of_spec (ite_word_spec _ _ _ _ hg) e).imp id fun h a ha z hz => ?_
    obtain ⟨h1, h2⟩ := h z hz
    obtain ⟨h3, h4⟩ := h2 a ha
    refine ⟨h1, h3, ?_⟩
    simp only [word_bit]
    simp only [word, h4]; split <;> rfl
  | add_carry e =>
    refine (of_spec (add_carry_spec _ _ _ _ hg) e).imp id fun h a ha z hz => ?_
    obtain ⟨h1, h2⟩ := h z hz
    obtain ⟨h3, h4⟩ := h2 a ha
    refine ⟨h1, h3, ?_⟩
    rw [word_eq a h4, word, word, BitVec.ofNat_add, BitVec.ofNat_add]
    rw [carry_word]
  | add e =>
    refine (of_spec (add_spec _ _ _ hg) e).imp id fun h a ha z hz => ?_
    obtain ⟨h1, h2⟩ := h z hz
    obtain ⟨h3, h4⟩ := h2 a ha
    exact ⟨h1, h3, by rw [word_eq a h4, BitVec.ofNat_add]; rfl⟩
  | mul e =>
    refine (of_spec (mul_spec _ _ _ hg) e).imp id fun h a ha z hz => ?_
    obtain ⟨h1, h2⟩ := h z hz
    obtain ⟨h3, h4⟩ := h2 a ha
    exact ⟨h1, h3, by rw [word_eq a h4, BitVec.ofNat_mul]; rfl⟩
  | sub e => exact binary (f := fun _ a b => a - b) (of_spec (sub_spec _ _ _ hg) e)
  | and_word e => exact binary (f := fun _ a b => a &&& b) (of_spec (and_word_spec _ _ _ hg) e)
  | or_word e => exact binary (f := fun _ a b => a ||| b) (of_spec (or_word_spec _ _ _ hg) e)
  | xor_word e => exact binary (f := fun _ a b => a ^^^ b) (of_spec (xor_word_spec _ _ _ hg) e)
  | eq e => exact compare (of_spec (eq_word _ _ _ hg) e)
  | ult e => exact compare (of_spec (ult_word _ _ _ hg) e)
  | ule e => exact compare (of_spec (ule_word _ _ _ hg) e)
  | slt e => exact compare (of_spec (slt_word _ _ _ hg) e)
  | sle e => exact compare (of_spec (sle_word _ _ _ hg) e)
  | shl e =>
    exact (of_spec (shl_spec _ _ _ hg) e).imp id fun h a ha z hz => ⟨(h z hz).1, (h z hz).2 a ha⟩
  | lshr e =>
    exact (of_spec (lshr_spec _ _ _ hg) e).imp id fun h a ha z hz => ⟨(h z hz).1, (h z hz).2 a ha⟩
  | ashr e =>
    exact (of_spec (ashr_spec _ _ _ hg) e).imp id fun h a ha z hz => ⟨(h z hz).1, (h z hz).2 a ha⟩
  | udivrem e =>
    exact (of_spec (udivrem_spec _ _ _ _ _ hg) e).imp id
      fun h a ha q m hz => divided a (h q m hz a ha)
  | neg e =>
    exact (of_spec (neg_spec' _ _ hg) e).imp id fun h a ha z hz => ⟨(h z hz).1, (h z hz).2 a ha⟩
  | not_word e =>
    have h := of_spec (not_word_word _ _ hg) e
    exact ⟨Grown.refl hg, fun a _ z hz => ⟨(h z hz).1, (h z hz).2 a⟩⟩
  | concat e =>
    have h := of_spec (concat_spec _ _) e
    exact ⟨Grown.refl hg, fun a _ z hz => by
      rw [h z hz]; exact ⟨by simp [Nat.add_comm], concat_word a _ _⟩⟩
  | extract e =>
    have h := of_spec (extract_spec _ _ _) e
    refine ⟨Grown.refl hg, fun a _ z hz => ?_⟩
    obtain ⟨h1, h2⟩ := h z hz
    rw [h2]
    exact ⟨by simp; omega, h1, extract_word a _ _ _ h1⟩
  | zero_extend e =>
    have h := of_spec (extend_spec _ _ _) e
    refine ⟨Grown.refl hg, fun a ha z hz => ?_⟩
    obtain ⟨h1, h2⟩ := h z hz
    rw [h2]
    refine ⟨by simp; omega, h1, word_ext fun i hi => ?_⟩
    rw [extend_word a _ _ _ i hi, BitVec.getLsbD_setWidth, getLsbD_word, bit_false ha hg]
    split <;> simp [*]
  | sign_extend e =>
    have h := of_spec (sign_extend_spec _ _) e
    refine ⟨Grown.refl hg, fun a ha z hz => ?_⟩
    obtain ⟨t, ht, h1, h2⟩ := h z hz
    rw [h2]
    refine ⟨by simp; omega, h1, word_ext fun i hi => ?_⟩
    rw [extend_word a _ _ _ i hi, BitVec.getLsbD_signExtend, getLsbD_word, msb_word a ha hg ht]
    split <;> simp [*]

/-- What `Run` keeps. -/
structure Good (I : List I32) (W : List (List I32)) (P : List Fact) (g : blast.Gates) : Prop where
  inv : Inv g.gates.val
  inputs : ∀ l ∈ I, 0 < l.val ∧ g.gates.val[l.val.natAbs]? = some .Input
  distinct : I.Nodup
  clauses : ∀ k ∈ W, Follows g k
  facts : ∀ f ∈ P, ∀ a, Fits g.gates.val a → f a

theorem Grown.at {g g' : blast.Gates} (h : Grown g g') {v : Nat} {x : blast.Gate}
    (hv : g.gates.val[v]? = some x) :
    g'.gates.val[v]? = some x := by
  obtain ⟨t, ht⟩ := h.keep
  rw [← ht, List.getElem?_append_left (List.getElem?_eq_some_iff.1 hv).1]; exact hv

theorem Good.grow {I W P g g'} (h : Good I W P g) (k : Grown g g') : Good I W P g' :=
  ⟨k.inv, fun l hl => ⟨(h.inputs l hl).1, k.at (h.inputs l hl).2⟩, h.distinct,
    fun c hc a ha => h.clauses c hc a (k.fits ha), fun f hf a ha => h.facts f hf a (k.fits ha)⟩

theorem Run.good {I W P g} (h : Run I W P g) : Good I W P g := by
  induction h with
  | new e =>
    have := of_spec new_spec e
    exact ⟨this, by simp, by simp, by simp, by simp⟩
  | @input I W P g l g' _ e ih =>
    obtain ⟨k, h⟩ := of_spec (input_spec _ ih.inv) e
    obtain ⟨h1, h2⟩ := h l rfl
    have two := ih.inv.two
    have n := ih.grow k
    refine ⟨n.inv, ?_, ?_, n.clauses, n.facts⟩
    · intro m hm
      rcases List.mem_cons.1 hm with rfl | hm
      · simp only at h1
        exact ⟨by omega, by rw [h1, h2]; simp⟩
      · exact n.inputs m hm
    · refine List.nodup_cons.2 ⟨fun hl => ?_, ih.distinct⟩
      have := (List.getElem?_eq_some_iff.1 (ih.inputs l hl).2).1
      omega
  | input_refused _ e ih => exact ih.grow (of_spec (input_spec _ ih.inv) e).1
  | op _ o ih =>
    obtain ⟨k, h⟩ := o.sound ih.inv
    have n := ih.grow k
    exact ⟨n.inv, n.inputs, n.distinct, n.clauses, fun f hf => by
      rcases List.mem_cons.1 hf with rfl | hf
      · exact h
      · exact n.facts f hf⟩
  | clause _ e l ih =>
    obtain ⟨h1, _, h3⟩ := of_spec (clause_spec _ _ _ ih.inv) e _ rfl
    have h4 := of_spec (literals_spec _ h1) l
    exact ⟨ih.inv, ih.inputs, ih.distinct, fun k hk => by
      rcases List.mem_cons.1 hk with rfl | hk
      · rw [h4]; exact h3
      · exact ih.clauses k hk, ih.facts⟩

theorem Good.sound {I W P g} (h : Good I W P g) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a := by
  classical
  obtain ⟨a, h1, h2, _⟩ := exists_fits g.gates.val h.inv.ops fun v =>
    if e : ∃ l : I32, l.val = v then value e.choose else false
  refine ⟨a, fun l hl => ?_, fun k hk => h.clauses k hk a h1, fun f hf => h.facts f hf a h1⟩
  obtain ⟨h3, h4⟩ := h.inputs l hl
  have e : ∃ m : I32, m.val = (l.val.natAbs : Int) := ⟨l, by omega⟩
  rw [bit, ite_eq_left h3, h2 _ h4, dite_eq_left e]
  congr 1
  exact IScalar.eq_of_val_eq (by have := e.choose_spec; omega)

/-- For each value of the inputs there is an assignment that satisfies every clause written, and in
which the result of each operator has the value of the operator. -/
theorem blast_sound {I W P g} (h : Run I W P g) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ k ∈ W, Satisfies a k) ∧ ∀ f ∈ P, f a :=
  h.good.sound value

/-- The literals that `input` returns are different from each other, so `blast_sound` gives each
input any value. -/
theorem inputs_distinct {I W P g} (h : Run I W P g) : I.Nodup := h.good.distinct

/-- `write` returns when the sink does, and the clauses `K` that the sink got are clauses of the gates
as `clause` returns them, so `blast_sound` holds for them too. `R` says which states the sink can be
in. -/
theorem write_sound {S : Type} {T : blast.Sink S} {R : S → Prop}
    (hT : ∀ s k, R s → ∃ b s', T.clause s k = ok (b, s') ∧ R s')
    {I W P g} (h : Run I W P g) (vars : Slice U32) {s : S} (hs : R s) :
    ∃ r s' K, blast.Gates.write T g vars s = ok (r, s') ∧ R s' ∧ Given T s K s' ∧
      Run I (K ++ W) P g := by
  have keeps : Keeps T fun K t => R t ∧ Given T s K t := by
    rintro K t k ⟨h1, h2⟩
    obtain ⟨b, t', e, h3⟩ := hT t k h1
    rw [e]
    exact (WP.spec_ok _).2 ⟨h3, h2.clause e⟩
  have spec := write_spec T keeps g vars s h.good.inv ⟨[], ⟨hs, .none⟩, by simp⟩
  obtain ⟨⟨r, s'⟩, e⟩ := returns spec
  obtain ⟨K, ⟨h1, h2⟩, h3⟩ := of_spec spec e
  refine ⟨r, s', K, e, h1, h2, ?_⟩
  clear h2 e
  induction K with
  | nil => exact h
  | cons k K ih =>
    obtain ⟨v, j, c, l, e1, e2, rfl⟩ := h3 k (by simp)
    exact .clause (ih fun m hm => h3 m (by simp [hm])) e1 e2

/-- Each call returns, whatever its arguments are: no panic, no overflow, no endless loop. For `write`
see `write_sound`. -/
theorem calls_return {I W P g} (h : Run I W P g) :
    (∃ r, blast.Gates.input g = ok r) ∧
    (∀ a b, ∃ r, blast.Gates.and g a b = ok r) ∧
    (∀ a b, ∃ r, blast.Gates.or g a b = ok r) ∧
    (∀ a b, ∃ r, blast.Gates.xor g a b = ok r) ∧
    (∀ c t e, ∃ r, blast.Gates.ite g c t e = ok r) ∧
    (∀ a b c, ∃ r, blast.Gates.maj g a b c = ok r) ∧
    (∀ c t e, ∃ r, blast.Gates.ite_word g c t e = ok r) ∧
    (∀ x y c, ∃ r, blast.Gates.add_carry g x y c = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.add g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.sub g x y = ok r) ∧
    (∀ x, ∃ r, blast.Gates.neg g x = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.mul g x y = ok r) ∧
    (∀ x, ∃ r, blast.Gates.not_word g x = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.and_word g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.or_word g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.xor_word g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.eq g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.ult g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.ule g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.slt g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.sle g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.shl g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.lshr g x y = ok r) ∧
    (∀ x y, ∃ r, blast.Gates.ashr g x y = ok r) ∧
    (∀ x y q m, ∃ r, blast.Gates.udivrem g x y q m = ok r) ∧
    (∃ r, blast.Gates.vars g = ok r) ∧
    (∀ v k, ∃ r, blast.Gates.clause g v k = ok r ∧
      ∀ c, r = some c → ∃ s, blast.Clause.literals c = ok s) :=
  have i := h.good.inv
  ⟨returns (input_spec g i), fun a b => returns (and_spec g a b i),
    fun a b => returns (or_spec g a b i), fun a b => returns (xor_spec g a b i),
    fun c t e => returns (ite_spec g c t e i), fun a b c => returns (maj_spec g a b c i),
    fun c t e => returns (ite_word_spec g c t e i), fun x y c => returns (add_carry_spec g x y c i),
    fun x y => returns (add_spec g x y i), fun x y => returns (sub_spec g x y i),
    fun x => returns (neg_spec' g x i), fun x y => returns (mul_spec g x y i),
    fun x => returns (not_word_spec g x i), fun x y => returns (and_word_spec g x y i),
    fun x y => returns (or_word_spec g x y i), fun x y => returns (xor_word_spec g x y i),
    fun x y => returns (eq_spec g x y i), fun x y => returns (ult_word g x y i),
    fun x y => returns (ule_word g x y i), fun x y => returns (slt_word g x y i),
    fun x y => returns (sle_word g x y i), fun x y => returns (shl_spec g x y i),
    fun x y => returns (lshr_spec g x y i), fun x y => returns (ashr_spec g x y i),
    fun x y q m => returns (udivrem_spec g x y q m i),
    returns (vars_spec g i), fun v k => by
      obtain ⟨r, e⟩ := returns (clause_spec g v k i)
      exact ⟨r, e, fun c hc => returns (literals_spec c (of_spec (clause_spec g v k i) e c hc).1)⟩⟩

/-- The functions without gates return. -/
theorem wires_return :
    (∀ x y, ∃ r, blast.concat x y = ok r) ∧ (∀ x l n, ∃ r, blast.extract x l n = ok r) ∧
    (∀ x n, ∃ r, blast.zero_extend x n = ok r) ∧ (∀ x n, ∃ r, blast.sign_extend x n = ok r) :=
  ⟨fun x y => returns (concat_spec x y), fun x l n => returns (extract_spec x l n),
    fun x n => returns (extend_spec x n _), fun x n => returns (sign_extend_spec x n)⟩

/-- `Gates.new` returns. -/
theorem new_returns : ∃ g, blast.Gates.new = ok g := returns new_spec

/-- With the checker of `craft-lrat` as the sink: `write` returns, the checker comes from a `Run` of its
own, and each clause `K'` that it took as one of the problem is a clause of the gates. -/
theorem write_problem {F A c I W P g} (hc : ScLrat.Run F A c) (hg : Run I W P g)
    (vars : Slice U32) :
    ∃ r c' K K', blast.Gates.write problem g vars c = ok (r, c') ∧
      ScLrat.Run (K' ++ F) A c' ∧ Run I (K ++ W) P g ∧ K' ⊆ K := by
  have step : ∀ d k, (∃ F, ScLrat.Run F A d) →
      ∃ b d', problem.clause d k = ok (b, d') ∧ ∃ F, ScLrat.Run F A d' := by
    rintro d k ⟨F, h⟩
    obtain ⟨⟨r, d'⟩, e⟩ := (ScLrat.calls_return h).1 k
    cases r with
    | Ok u => exact ⟨true, d', by simp [problem, e], _, h.add_problem e⟩
    | Err _ => exact ⟨false, d', by simp [problem, e], _, h.add_problem_refused e⟩
  obtain ⟨r, c', K, e, st, given, run⟩ := write_sound step hg vars ⟨F, hc⟩
  suffices ∃ K', ScLrat.Run (K' ++ F) A c' ∧ K' ⊆ K by
    obtain ⟨K', h1, h2⟩ := this
    exact ⟨r, c', K, K', e, h1, run, h2⟩
  clear e run st
  induction given with
  | none => exact ⟨[], hc, by simp⟩
  | @clause W d k b d' _ e ih =>
    obtain ⟨K', h1, h2⟩ := ih
    obtain ⟨⟨r, d''⟩, e'⟩ := (ScLrat.calls_return h1).1 k
    cases r with
    | Ok u =>
      simp [problem, e'] at e
      obtain ⟨_, rfl⟩ := e
      exact ⟨k.val :: K', h1.add_problem e', List.cons_subset_cons _ h2⟩
    | Err _ =>
      simp [problem, e'] at e
      obtain ⟨_, rfl⟩ := e
      exact ⟨K', h1.add_problem_refused e', fun _ h => List.mem_cons_of_mem _ (h2 h)⟩

/-- The use of both crates. The checker says that the problem is refuted, and each clause of the
problem is one of the gates or the unit clause of a root. Then for each value of the inputs there is
an assignment in which each operator has its value and a root is false: the roots are never true
together. -/
theorem refuted_roots {F A c I W P g} (hc : ScLrat.Run F A c)
    (r : proved.Checker.is_refuted c = ok true) (hg : Run I W P g) (roots : List I32)
    (hF : ∀ k ∈ F, k ∈ W ∨ ∃ l ∈ roots, k = [l]) (value : I32 → Bool) :
    ∃ a, (∀ l ∈ I, bit a l = value l) ∧ (∀ f ∈ P, f a) ∧ ∃ l ∈ roots, bit a l = false := by
  obtain ⟨a, h1, h2, h3⟩ := blast_sound hg value
  refine ⟨a, h1, h3, Classical.byContradiction fun no => ScLrat.refuted_sound hc r ⟨a, ?_⟩⟩
  intro k hk
  rcases hF k hk with h | ⟨l, hl, rfl⟩
  · exact h2 k h
  · rw [satisfies_iff]
    refine ⟨l, by simp, ?_⟩
    cases e : bit a l with
    | true => rfl
    | false => exact absurd ⟨l, hl, e⟩ no

end ScBlast

/-! The axioms are the three of Lean. The build fails when one of these messages changes. -/

/-- info: 'ScBlast.blast_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.blast_sound

/-- info: 'ScBlast.inputs_distinct' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.inputs_distinct

/-- info: 'ScBlast.calls_return' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.calls_return

/-- info: 'ScBlast.new_returns' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.new_returns

/-- info: 'ScBlast.write_sound' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.write_sound

/-- info: 'ScBlast.write_problem' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.write_problem

/-- info: 'ScBlast.refuted_roots' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.refuted_roots

/-- info: 'ScBlast.wires_return' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms ScBlast.wires_return
