import ScLrat.Literals
open Aeneas Aeneas.Std Result

/-! What holds between two calls, and the loop that moves the clauses to a new arena. -/

namespace ScLrat

/-- The words at `p` are a clause that follows from `F`, over codes below `n`. -/
def Good (F : List (List I32)) (n : Nat) (w : List U32) (p : Nat) : Prop :=
  Fits w p ∧ InRange n (clauseAt w p) ∧ ∀ a, Models a F → ∃ x ∈ clauseAt w p, CodeHolds a x

/-- What holds for a checker that was given the problem `F`, before and after each call. -/
structure Inv (F : List (List I32)) (c : proved.Checker) : Prop where
  vars : c.vars.val ≤ 1073741824
  marks : c.false_in.val.length = 2 * c.vars.val + 2
  old : ∀ x ∈ c.false_in.val, x.val ≤ c.step.val
  arena : c.arena.val.length ≤ 4294967280
  start : c.start.val.length ≤ 4294967280
  good : ∀ p ∈ c.start.val, p.val ≠ 0 → Good F (2 * c.vars.val + 2) c.arena.val p.val
  live : c.live.val = words c.arena.val c.start.val
  room : c.live.val + 1 ≤ c.arena.val.length
  refuted : c.refuted = true → Unsatisfiable F

theorem Good.append {F n w p} (w' : List U32) (h : Good F n w p) : Good F n (w ++ w') p := by
  obtain ⟨h1, h2, h3⟩ := h
  refine ⟨fits_append w' h1, ?_, ?_⟩ <;> rw [clauseAt_append w' h1] <;> assumption

theorem usize_ge : 4294967295 ≤ Usize.max := by scalar_tac

theorem cast_u64 (x : Usize) : (UScalar.cast .U64 x).val = x.val := by
  simp

theorem cast_u64_usize (x : U64) (h : x.val ≤ Usize.max) : (UScalar.cast .Usize x).val = x.val := by
  simpa [lift] using UScalar.cast_inBounds_spec .Usize x (by scalar_tac)

theorem cast_usize_u32 (x : Usize) (h : x.val ≤ U32.max) : (UScalar.cast .U32 x).val = x.val := by
  simpa [lift] using UScalar.cast_inBounds_spec .U32 x (by simpa using h)

@[step]
theorem new_spec (vars : U32) :
    proved.Checker.new vars ⦃ r => match r with | .Ok c => Inv [] c | .Err _ => True ⦄ := by
  unfold proved.Checker.new proved.MAX_VARS
  have := usize_ge
  step*
  have hi : i.val = vars.val := by rw [i_post, cast_usize]
  have hn : vars.val ≤ 1073741824 := by clear v_post v_post1; scalar_tac
  have ha : arena.val = [0#u32] := by rw [arena_post]; simp
  constructor <;> simp only [ha, v_post]
  · exact hn
  · rw [List.length_replicate]; omega
  · intro x hx
    rw [List.eq_of_mem_replicate hx]
  · rw [List.length_singleton]; omega
  · rw [List.length_singleton]; omega
  · simp
  · simp [words]
  · simp
  · simp

@[step]
theorem find_spec (c : proved.Checker) (id : U64) :
    proved.Checker.find c id ⦃ r => match r with
      | .Ok p => id.val < c.start.val.length ∧ p.val ≠ 0 ∧ c.start.val[id.val]!.val = p.val
      | .Err _ => True ⦄ := by
  unfold proved.Checker.find
  have hl : id.val < c.start.val.length → (UScalar.cast .Usize id).val = id.val := 
    fun h => cast_u64_usize id (by have := c.start.property; omega)
  have hc := cast_u64 c.start.len
  step*
  · have h1 : id.val < c.start.val.length := by scalar_tac
    have h2 := hl h1
    have h3 : i2.val = id.val := by rw [i2_post, h2]
    refine ⟨h1, ?_, ?_⟩
    · rw [i3_post, cast_usize]; scalar_tac
    · rw [i3_post, cast_usize, at_post]; simp [h3, h1]

/-- The state of the loop of `compact`: the clauses before `id` are in the new arena `w`, the
others are still in the old one. -/
structure Moved (F : List (List I32)) (n : Nat) (old start : List U32)
    (t w : List U32) (id : Nat) : Prop where
  id_le : id ≤ start.length
  length : t.length = start.length
  rest : t.drop id = start.drop id
  good : ∀ p ∈ t.take id, p.val ≠ 0 → Good F n w p.val
  filled : w.length = 1 + words w (t.take id)
  total : words w (t.take id) + words old (start.drop id) = words old start

theorem take_set_succ (t : List U32) (i : Nat) (x : U32) (h : i < t.length) :
    (t.set i x).take (i + 1) = t.take i ++ [x] := by
  rw [List.take_add_one, List.getElem?_set_self h, List.take_set_of_le (Nat.le_refl i)]
  rfl

theorem take_succ (t : List U32) (i : Nat) (h : i < t.length) :
    t.take (i + 1) = t.take i ++ [t[i]!] := by
  rw [List.take_add_one, List.getElem?_eq_getElem h]
  simp [h]

theorem Moved.skip {F n old start t w id} (m : Moved F n old start t w id)
    (h : id < start.length) (h0 : start[id]!.val = 0) :
    Moved F n old start t w (id + 1) := by
  have hl : id < t.length := by rw [m.length]; exact h
  have e : t[id]! = start[id]! := by
    have := congrArg (fun l => l[0]?) m.rest
    simp only [List.getElem?_drop, Nat.add_zero] at this
    simp only [List.getElem!_eq_getElem?_getD, this]
  have hs := words_split old start id h
  rw [ite_eq_left h0] at hs
  have hw : words w (t.take (id + 1)) = words w (t.take id) := by
    rw [take_succ t id hl, words_concat, e, ite_eq_left h0]; rfl
  refine ⟨h, m.length, ?_, ?_, ?_, ?_⟩
  · rw [← List.drop_drop, m.rest, List.drop_drop]
  · intro p hp hp0
    rw [take_succ t id hl, List.mem_append, List.mem_singleton, e] at hp
    rcases hp with hp | hp
    · exact m.good p hp hp0
    · exact absurd (hp ▸ h0) hp0
  · rw [hw]; exact m.filled
  · rw [hw]; have := m.total; omega

theorem Moved.move {F n old start t w id} {q : U32} (m : Moved F n old start t w id)
    (h : id < start.length) (h0 : start[id]!.val ≠ 0) (g : Good F n old start[id]!.val)
    (hq : q.val = w.length) :
    Moved F n old start (t.set id q)
      (w ++ old.slice start[id]!.val (start[id]!.val + size old start[id]!.val)) (id + 1) := by
  have hl : id < t.length := by rw [m.length]; exact h
  have hw0 : 0 < w.length := by rw [m.filled]; omega
  obtain ⟨c1, c2, c3⟩ := copied w g.1
  generalize hb : old.slice start[id]!.val (start[id]!.val + size old start[id]!.val) = b at *
  have hlen : (w ++ b).length = w.length + size old start[id]!.val := by
    rw [List.length_append, ← hb, List.slice_length]; have := g.1.2; omega
  have hs := words_split old start id h
  rw [ite_eq_right h0] at hs
  have hold : words (w ++ b) (t.take id) = words w (t.take id) :=
    words_append b (fun p hp hp0 => (m.good p hp hp0).1.1)
  have hw : words (w ++ b) ((t.set id q).take (id + 1)) =
      words w (t.take id) + size old start[id]!.val := by
    rw [take_set_succ t id q hl, words_concat, hold, ite_eq_right (by omega), hq, c2]
  refine ⟨h, by rw [List.length_set, m.length], ?_, ?_, ?_, ?_⟩
  · rw [List.drop_set_of_lt (by omega), ← List.drop_drop, m.rest, List.drop_drop]
  · intro p hp hp0
    rw [take_set_succ t id q hl, List.mem_append, List.mem_singleton] at hp
    rcases hp with hp | hp
    · exact (m.good p hp hp0).append b
    · rw [hp, hq]
      exact ⟨c1, by rw [c3]; exact g.2.1, by rw [c3]; exact g.2.2⟩
  · rw [hw, hlen, m.filled]; omega
  · rw [hw]; have := m.total; omega

@[step]
theorem extend_spec (w : alloc.vec.Vec U32) (s : Slice U32)
    (h : w.val.length + s.val.length ≤ Usize.max) :
    alloc.vec.Vec.extend_from_slice core.clone.CloneU32 w s ⦃ r => r.val = w.val ++ s.val ⦄ := by
  unfold alloc.vec.Vec.extend_from_slice
  rw [dite_eq_left h]
  apply WP.spec_bind (List.clone_spec (clone := core.clone.CloneU32.clone) (l := s.val) (by simp))
  intro l hl
  simp [hl.1]

theorem compact_loop_spec {F n} (v t0 w0 : alloc.vec.Vec U32)
    (hg : ∀ p ∈ t0.val, p.val ≠ 0 → Good F n v.val p.val)
    (hv : words v.val t0.val + 1 ≤ 4294967280) (hw : w0.val = [0#u32]) :
    proved.Checker.compact_loop v t0 w0 0#usize ⦃ r =>
      Moved F n v.val t0.val r.1.val r.2.val t0.val.length ⦄ := by
  unfold proved.Checker.compact_loop
  have hu := usize_ge
  apply loop.spec_decr_nat (measure := fun (_, _, i) => t0.val.length - i.val)
    (inv := fun (t, w, i) => Moved F n v.val t0.val t.val w.val i.val)
  · rintro ⟨t, w, id⟩ m
    simp only at m ⊢
    unfold proved.Checker.compact_loop.body
    have hlen : t.val.length = t0.val.length := m.length
    dsimp only
    split
    · have hi : id.val < t0.val.length := by scalar_tac
      have e : t.val[id.val]! = t0.val[id.val]! := by
        have := congrArg (fun l => l[0]?) m.rest
        simp only [List.getElem?_drop, Nat.add_zero] at this
        simp only [List.getElem!_eq_getElem?_getD, this]
      have hmem : t0.val[id.val]! ∈ t0.val := by simp [hi]
      step as ⟨i1, i1_post⟩
      step as ⟨at', at_post⟩
      have e1 : at'.val = t0.val[id.val]!.val := by
        rw [at_post, cast_usize, i1_post, ← e]; simp [hlen, hi]
      split
      · have h0 : t0.val[id.val]!.val ≠ 0 := by rw [← e1]; scalar_tac
        have g := hg _ hmem h0
        have hs := words_split v.val t0.val id.val hi
        rw [ite_eq_right h0] at hs
        have hm := fun q => m.move hi h0 g (q := q)
        have ht := m.total
        have hf := m.filled
        have fit := g.1.2
        have hsz : size v.val t0.val[id.val]!.val = 1 + v.val[at'.val]!.val := by rw [← e1]; rfl
        have at_lt : at'.val < v.val.length := by rw [e1]; exact g.1.1
        have v_le := v.property
        step as ⟨i2, p2⟩
        step as ⟨i3, p3⟩
        step as ⟨i4, p4⟩
        have v4 : i4.val = v.val[at'.val]!.val := by rw [p4, cast_usize, p3]; simp [at_lt]
        step as ⟨stop, pstop⟩
        have hstop : stop.val = at'.val + size v.val t0.val[id.val]!.val := by omega
        step as ⟨x, px, pback⟩
        obtain ⟨x1, back⟩ := x
        simp only at px pback ⊢
        step as ⟨i6, p6⟩
        step as ⟨s, ps, ls⟩
        have lw : w.val.length + size v.val t0.val[id.val]!.val ≤ 4294967280 := by omega
        have ls' : s.val.length = size v.val t0.val[id.val]!.val := by
          have : s.val.length = stop.val - at'.val := ls
          omega
        step as ⟨arena2, parena⟩
        step as ⟨id1, pid⟩
        have h6 : i6.val = w.val.length := by
          rw [p6, cast_usize_u32 _ (by scalar_tac)]; simp
        have hm := hm i6 h6
        rw [pback, pid, parena, ps]
        simp only [hstop, e1, alloc.vec.Vec.set_val_eq]
        exact ⟨hm, by omega⟩
      · have h0 : t0.val[id.val]!.val = 0 := by rw [← e1]; scalar_tac
        have hm := m.skip hi h0
        step as ⟨id1, pid⟩
        rw [pid]
        exact ⟨hm, by omega⟩
    · have : id.val = t0.val.length := by have := m.id_le; scalar_tac
      simp only [WP.spec_ok]
      rw [← this]; exact m
  · refine ⟨Nat.zero_le _, rfl, rfl, by simp, by simp [hw, words], by simp [words]⟩

end ScLrat
