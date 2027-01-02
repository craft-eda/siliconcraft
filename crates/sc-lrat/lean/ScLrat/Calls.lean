import ScLrat.Invariant
open Aeneas Aeneas.Std Result

/-! Each call returns and keeps the invariant. `m ⦃ r => P r ⦄` says that `m` returns a value `r`
with `P r`: no panic, no overflow and no endless loop. -/

namespace ScLrat

@[step]
theorem compact_spec {F} (c : proved.Checker) (hc : Inv F c) :
    proved.Checker.compact c ⦃ c' => Inv F c' ∧ c'.vars = c.vars ∧ c'.step = c.step ∧
      c'.false_in = c.false_in ∧ c'.live = c.live ∧ c'.refuted = c.refuted ∧
      c'.start.val.length = c.start.val.length ⦄ := by
  unfold proved.Checker.compact
  have hu := usize_ge
  have hr := hc.room
  have hl := hc.live
  have ha := hc.arena
  step as ⟨i, pi⟩
  step as ⟨w0, p0⟩
  · simp only [alloc.vec.Vec.with_capacity, alloc.vec.Vec.from_val, List.length_nil]; omega
  have hw0 : w0.val = [0#u32] := by
    rw [p0]; simp [alloc.vec.Vec.with_capacity]
  step with compact_loop_spec (F := F) (n := 2 * c.vars.val + 2) as ⟨t, w, m⟩
  · exact hc.good
  have h1 : t.val.take c.start.val.length = t.val := List.take_of_length_le (by rw [m.length])
  have h2 := m.total
  have h3 := m.filled
  have h4 := m.good
  rw [h1] at h2 h3 h4
  rw [List.drop_length] at h2
  have h5 : words c.arena.val [] = 0 := rfl
  refine ⟨⟨hc.vars, hc.marks, hc.old, ?_, ?_, h4, ?_, ?_, hc.refuted⟩, m.length⟩ <;> simp only
  · omega
  · rw [m.length]; exact hc.start
  · omega
  · omega

/-- The loop of `store` wrote the codes `cs` of the literals `k` after the words `w0`. -/
structure Written (n : Nat) (s : U32) (w0 : List U32) (k : List I32) (f w cs : List U32) :
    Prop where
  marks : f.length = n
  old : ∀ x ∈ f, x.val ≤ s.val
  arena : w = w0 ++ cs
  length : cs.length = k.length
  range : InRange n cs
  same : ∀ a, (∃ x ∈ cs, CodeHolds a x) ↔ Satisfies a k
  marked : ∀ x : U32, f[x.val]! = s → x ∈ cs

theorem store_loop_spec (v s : U32) (f0 w0 : alloc.vec.Vec U32) (k : Slice I32) (p : Usize)
    (hv : v.val ≤ 1073741824) (hf : f0.val.length = 2 * v.val + 2)
    (hs : ∀ x ∈ f0.val, x.val < s.val) (h0 : 0 < s.val)
    (hw : w0.val.length + k.val.length ≤ 4294967280) :
    proved.Checker.store_loop v f0 s w0 k p 0#usize ⦃ r =>
      ∃ m cs, Written (2 * v.val + 2) s w0.val (k.val.take m) r.2.1.val r.2.2.val cs ∧
        match r.1 with
        | .Ok q => q = p ∧ m = k.val.length
        | .Err _ => True ⦄ := by
  unfold proved.Checker.store_loop
  have hu := usize_ge
  apply loop.spec_decr_nat (measure := fun (_, _, i) => k.val.length - i.val)
    (inv := fun (f, w, i) => i.val ≤ k.val.length ∧
      ∃ cs, Written (2 * v.val + 2) s w0.val (k.val.take i.val) f.val w.val cs)
  · rintro ⟨f, w, i⟩ ⟨hi, cs, m⟩
    simp only at m hi ⊢
    unfold proved.Checker.store_loop.body
    dsimp only
    split
    · have hlt : i.val < k.val.length := by scalar_tac
      step as ⟨l, pl⟩
      step as ⟨code, pcode⟩
      split
      · simp only [WP.spec_ok]
        exact ⟨i.val, cs, m, trivial⟩
      · have hne : code.val ≠ 0 := by scalar_tac
        obtain ⟨c1, c2, c3⟩ := pcode.resolve_left hne
        step as ⟨j, pj⟩
        have hj : j.val = code.val := by rw [pj, cast_usize]
        have hjf : j.val < f.val.length := by rw [m.marks, hj]; exact c2
        step as ⟨x, back, px, pback⟩
        have hlen : w.val.length = w0.val.length + i.val := by
          rw [m.arena, List.length_append, m.length, List.length_take]; omega
        step as ⟨w', pw⟩
        step as ⟨i', pi⟩
        refine ⟨by omega, ⟨cs ++ [code], ?_⟩, by omega⟩
        rw [pback, pi, pw, alloc.vec.Vec.set_val_eq]
        have htake : k.val.take (i.val + 1) = k.val.take i.val ++ [l] := by
          rw [List.take_add_one, List.getElem?_eq_getElem hlt, pl]; rfl
        constructor
        · rw [List.length_set]; exact m.marks
        · intro y hy
          rcases List.mem_or_eq_of_mem_set hy with hy | hy
          · exact m.old y hy
          · rw [hy]
        · rw [m.arena, List.append_assoc]
        · rw [htake, List.length_append, List.length_append, m.length]; rfl
        · intro y hy
          rcases List.mem_append.1 hy with hy | hy
          · exact m.range y hy
          · rw [List.mem_singleton.1 hy]; exact ⟨c1, c2⟩
        · intro a
          rw [htake]
          have := m.same a
          simp only [Satisfies, List.mem_append, List.mem_singleton, or_and_right, exists_or,
            exists_eq_left] at this ⊢
          rw [this, c3 a]
        · intro y hy
          rw [List.mem_append, List.mem_singleton]
          by_cases hyj : y.val = j.val
          · right; apply UScalar.eq_of_val_eq; rw [hyj, hj]
          · left
            apply m.marked
            rw [← hy]
            simp only [List.getElem!_eq_getElem?_getD]
            rw [List.getElem?_set_ne (fun h => hyj h.symm)]
    · have hlt : i.val = k.val.length := by scalar_tac
      simp only [WP.spec_ok]
      exact ⟨i.val, cs, m, trivial, hlt⟩
  · refine ⟨Nat.zero_le _, [], hf, fun x hx => Nat.le_of_lt (hs x hx), by simp, by simp, ?_, ?_, ?_⟩
    · intro x hx; simp at hx
    · intro a; simp [Satisfies]
    · intro x hx
      exfalso
      by_cases hb : x.val < f0.val.length
      · have := hs _ (List.getElem_mem hb)
        simp only [List.getElem!_eq_getElem?_getD, List.getElem?_eq_getElem hb, Option.getD_some] at hx
        rw [hx] at this; omega
      · simp only [List.getElem!_eq_getElem?_getD] at hx
        rw [List.getElem?_eq_none (by omega)] at hx
        have : (default : U32).val = s.val := by rw [← hx]; rfl
        have : (default : U32).val = 0 := rfl
        omega

/-- The clause `k` is at `p` in the arena, and no identifier names it. -/
structure Stored (c : proved.Checker) (k : List I32) (p : Nat) : Prop where
  pos : p ≠ 0
  fits : Fits c.arena.val p
  size : size c.arena.val p = 1 + k.length
  range : InRange (2 * c.vars.val + 2) (clauseAt c.arena.val p)
  same : ∀ a, (∃ x ∈ clauseAt c.arena.val p, CodeHolds a x) ↔ Satisfies a k
  room : c.live.val + 1 + (1 + k.length) ≤ c.arena.val.length
  small : p ≤ 4294967280
  start : c.start.val.length < 4294967280

/-- Each literal that is marked as false is one of the clause at `p`. -/
def Marked (c : proved.Checker) (p : Nat) : Prop :=
  ∀ x : U32, c.false_in.val[x.val]! = c.step → x ∈ clauseAt c.arena.val p

theorem clauseAt_end (w cs : List U32) (h : U32) (hh : h.val = cs.length) :
    Fits (w ++ h :: cs) w.length ∧ size (w ++ h :: cs) w.length = 1 + cs.length ∧
      clauseAt (w ++ h :: cs) w.length = cs := by
  have h1 : (w ++ h :: cs)[w.length]! = h := by simp
  have h2 : size (w ++ h :: cs) w.length = 1 + cs.length := by simp only [size, h1, hh]
  refine ⟨⟨by simp, by rw [h2]; simp; omega⟩, h2, ?_⟩
  simp only [clauseAt, h2, List.slice]
  rw [List.drop_append, List.drop_eq_nil_of_le (by omega), List.nil_append]
  have : w.length + 1 - w.length = 1 := by omega
  rw [this]
  simp
  omega

@[step]
theorem store_spec {F} (c : proved.Checker) (k : Slice I32) (hc : Inv F c) :
    proved.Checker.store c k ⦃ r => Inv F r.2 ∧ r.2.start.val.length = c.start.val.length ∧
      match r.1 with
      | .Ok p => Stored r.2 k.val p.val ∧ Marked r.2 p.val
      | .Err _ => True ⦄ := by
  unfold proved.Checker.store proved.MAX_WORDS
  have hu := usize_ge
  dsimp only
  step as ⟨half, phalf⟩
  apply WP.spec_bind (Pₘ := fun d => Inv F d ∧ d.start.val.length = c.start.val.length)
  · split
    · step as ⟨i1, p1⟩
      split
      · step as ⟨d, h1, h2, h3, h4, h5, h6, h7⟩
        exact ⟨h1, h7⟩
      · simp only [WP.spec_ok]; exact ⟨hc, trivial⟩
    · simp only [WP.spec_ok]; exact ⟨hc, trivial⟩
  · rintro d ⟨hd, hds⟩
    split
    · simp only [WP.spec_ok]; exact ⟨hd, hds, trivial⟩
    rename_i hmax
    split
    · simp only [WP.spec_ok]; exact ⟨hd, hds, trivial⟩
    step as ⟨i6, p6⟩
    split
    · simp only [WP.spec_ok]; exact ⟨hd, hds, trivial⟩
    split
    · simp only [WP.spec_ok]; exact ⟨hd, hds, trivial⟩
    have hne : d.step.val ≠ 4294967295 := by
      exact fun e => hmax (UScalar.eq_of_val_eq (by rw [e]; simp [core.num.U32.MAX, U32.rMax]))
    have hda := hd.arena
    step as ⟨i8, p8⟩
    step as ⟨i10, p10⟩
    step as ⟨v, pv⟩
    have hk : k.val.length + d.arena.val.length + 1 ≤ 4294967280 := by scalar_tac
    have hst : d.start.val.length < 4294967280 := by scalar_tac
    have hsz : i10.val = k.val.length := by
      rw [p10, cast_usize_u32 _ (by scalar_tac)]; simp
    have hv : v.val.length = d.arena.val.length + 1 := by rw [pv]; simp
    step with store_loop_spec as ⟨r, f, w, m, cs, wr, hr⟩
    · exact hd.vars
    · exact hd.marks
    · intro x hx; have := hd.old x hx; omega
    have hw : w.val = d.arena.val ++ i10 :: cs := by
      rw [wr.arena, pv, List.append_assoc]; rfl
    have hcs : cs.length ≤ k.val.length := by
      rw [wr.length, List.length_take]; exact Nat.min_le_right _ _
    have hwl : w.val.length = d.arena.val.length + 1 + cs.length := by rw [hw]; simp; omega
    have hlt : ∀ p ∈ d.start.val, p.val ≠ 0 → p.val < d.arena.val.length :=
      fun p hp h0 => (hd.good p hp h0).1.1
    have hroom := hd.room
    refine ⟨⟨hd.vars, wr.marks, wr.old, ?_, hd.start, ?_, ?_, ?_, hd.refuted⟩, hds, ?_⟩
    · simp only; omega
    · intro p hp h0
      simp only [hw]
      exact (hd.good p hp h0).append _
    · simp only [hw]; rw [words_append _ hlt]; exact hd.live
    · simp only; omega
    · cases r with
      | Err e => trivial
      | Ok q =>
        simp only at hr ⊢
        obtain ⟨hq, hm⟩ := hr
        subst hm
        have hlen : cs.length = k.val.length := by rw [wr.length, List.take_length]
        obtain ⟨e1, e2, e3⟩ := clauseAt_end d.arena.val cs i10 (by omega)
        have hqv : q.val = d.arena.val.length := by rw [hq]; simp
        refine ⟨?_, by simp only [Marked, hqv, hw]; rw [e3]; exact wr.marked⟩
        constructor <;> simp only [hqv, hw]
        · omega
        · exact e1
        · rw [e2, hlen]
        · rw [e3]; exact wr.range
        · intro a; rw [e3, wr.same a, List.take_length]
        · simp; omega
        · omega
        · exact hst

theorem models_cons {a k F} : Models a (k :: F) ↔ Satisfies a k ∧ Models a F := by
  simp [Models]

/-- With more clauses in the problem, each clause still follows. -/
theorem Inv.cons {F c} (k : List I32) (h : Inv F c) : Inv (k :: F) c where
  vars := h.vars
  marks := h.marks
  old := h.old
  arena := h.arena
  start := h.start
  good := fun p hp h0 =>
    ⟨(h.good p hp h0).1, (h.good p hp h0).2.1, fun a ha => (h.good p hp h0).2.2 a (models_cons.1 ha).2⟩
  live := h.live
  room := h.room
  refuted := fun hr ⟨a, ha⟩ => h.refuted hr ⟨a, (models_cons.1 ha).2⟩

@[step]
theorem publish_spec {F} (c : proved.Checker) (k : Slice I32) (p : Usize) (hc : Inv F c)
    (hs : Stored c k.val p.val) (hf : Implies F k.val) :
    proved.Checker.publish c p k.len ⦃ c' => Inv F c' ⦄ := by
  unfold proved.Checker.publish
  have hu := usize_ge
  have hlen : k.len.val = k.val.length := by simp
  have hroom := hs.room
  have harena := hc.arena
  have hstart := hs.start
  have hsmall := hs.small
  step as ⟨i, pi⟩
  step as ⟨v, pv⟩
  step as ⟨i1, p1⟩
  step as ⟨i2, p2⟩
  have hi : i.val = p.val := by rw [pi, cast_usize_u32 _ (by scalar_tac)]
  have good : ∀ q ∈ v.val, q.val ≠ 0 → Good F (2 * c.vars.val + 2) c.arena.val q.val := by
    intro q hq h0
    rw [pv, List.mem_append, List.mem_singleton] at hq
    rcases hq with hq | hq
    · exact hc.good q hq h0
    · rw [hq, hi]
      exact ⟨hs.fits, hs.range, fun a ha => (hs.same a).2 (hf a ha)⟩
  have live : i2.val = words c.arena.val v.val := by
    rw [pv, words_concat, ite_eq_right (by rw [hi]; exact hs.pos), hi, hs.size, ← hc.live]
    omega
  have hvl : v.val.length = c.start.val.length + 1 := by rw [pv]; simp
  split
  · rename_i h0
    simp only [WP.spec_ok]
    refine ⟨hc.vars, hc.marks, hc.old, hc.arena, ?_, good, live, ?_, ?_⟩
    · simp only; omega
    · simp only; omega
    · rintro _ ⟨a, ha⟩
      obtain ⟨l, hl, _⟩ := hf a ha
      have : k.val.length = 0 := by rw [← hlen, h0]; rfl
      rw [List.eq_nil_of_length_eq_zero this] at hl
      exact absurd hl (by simp)
  · simp only [WP.spec_ok]
    refine ⟨hc.vars, hc.marks, hc.old, hc.arena, ?_, good, live, ?_, hc.refuted⟩
    · simp only; omega
    · simp only; omega

/-- The hints refute every assignment in `P`, when those are models for which each marked literal
is false. -/
theorem propagate_spec {F} (P : Assignment → Prop) (c : proved.Checker) (hints : Slice U64)
    (hc : Inv F c) (hm : ∀ a, P a → Models a F)
    (hp : ∀ a, P a → ∀ x : U32, c.false_in.val[x.val]! = c.step → ¬ CodeHolds a x) :
    proved.Checker.propagate c hints ⦃ r => Inv F r.2 ∧ (∃ f, r.2 = { c with false_in := f }) ∧
      (r.1 = .Ok () → ∀ a, ¬ P a) ⦄ := by
  unfold proved.Checker.propagate proved.Checker.propagate_loop
  have hu := usize_ge
  apply loop.spec_decr_nat (measure := fun (_, i) => hints.val.length - i.val)
    (inv := fun (d, i) => i.val ≤ hints.val.length ∧ Inv F d ∧
      (∃ f, d = { c with false_in := f }) ∧
      ∀ a, P a → ∀ x : U32, d.false_in.val[x.val]! = d.step → ¬ CodeHolds a x)
  · rintro ⟨d, i⟩ ⟨hi, hd, hsame, hmark⟩
    simp only at hi hd hsame hmark ⊢
    unfold proved.Checker.propagate_loop.body
    dsimp only
    split
    · have hlt := ‹i < _›
      replace hlt : i.val < hints.val.length := by scalar_tac
      step as ⟨id, pid⟩
      step as ⟨r, hr⟩
      cases r with
      | Err e =>
        simp [core.result.Result.Insts.CoreOpsTry.branch,
          core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
        exact ⟨hd, hsame⟩
      | Ok p =>
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        simp only at hr
        obtain ⟨hid, hp0, hpe⟩ := hr
        have hmem : d.start.val[id.val]! ∈ d.start.val := by simp [hid]
        have good := hd.good _ hmem (by rw [hpe]; exact hp0)
        rw [hpe] at good
        obtain ⟨⟨fit1, fit2⟩, hrange, himp⟩ := good
        have harena := hd.arena
        have hsz : size d.arena.val p.val = 1 + d.arena.val[p.val]!.val := rfl
        step as ⟨i3, p3⟩
        step as ⟨i4, p4⟩
        step as ⟨i5, p5⟩
        have h5 : i5.val = d.arena.val[p.val]!.val := by rw [p5, cast_usize, p4]; simp [fit1]
        step as ⟨stop, pstop⟩
        step as ⟨s, ps, ls⟩
        have hs : s.val = clauseAt d.arena.val p.val := by
          rw [ps]; simp only [clauseAt, p3, pstop, hsz, h5, Nat.add_assoc]
        have hfl : (alloc.vec.Vec.deref d.false_in).length = 2 * d.vars.val + 2 := by
          simpa [alloc.vec.Vec.deref] using hd.marks
        have hfv : (alloc.vec.Vec.deref d.false_in).val = d.false_in.val := by
          simp [alloc.vec.Vec.deref]
        have hpre : InRange (alloc.vec.Vec.deref d.false_in).length s.val := by
          rw [hs, hfl]; exact hrange
        step as ⟨r, pr⟩
        rw [hfv, hs] at pr
        cases r with
        | Conflict =>
          simp only [WP.spec_ok] at pr ⊢
          refine ⟨hd, hsame, fun _ a ha => ?_⟩
          obtain ⟨x, hx, hxa⟩ := himp a (hm a ha)
          exact hmark a ha x (pr x hx) hxa
        | Open => 
          simp only [WP.spec_ok]
          exact ⟨hd, hsame, by simp⟩
        | Unit u =>
          simp only at pr ⊢
          obtain ⟨hu1, hu2⟩ := pr
          obtain ⟨u1, u2⟩ := hrange u hu1
          step as ⟨i6, p6⟩
          step as ⟨i7, p7⟩
          have h7 : i7.val = i6.val := by rw [p7, cast_usize]
          have h6 : i6.val < 2 * (d.vars.val + 1) := by
            rw [p6]; exact xor_one_lt (by omega)
          have hmarks := hd.marks
          step as ⟨x, back, px, pback⟩
          step as ⟨i8, p8⟩
          refine ⟨by omega, ?_, ?_, ?_, by omega⟩
          · refine ⟨hd.vars, ?_, ?_, hd.arena, hd.start, hd.good, hd.live, hd.room, hd.refuted⟩
            · simp only [pback, alloc.vec.Vec.set_val_eq, List.length_set]; exact hd.marks
            · simp only [pback, alloc.vec.Vec.set_val_eq]
              intro y hy
              rcases List.mem_or_eq_of_mem_set hy with hy | hy
              · exact hd.old y hy
              · rw [hy]
          · obtain ⟨f, hf⟩ := hsame
            exact ⟨back d.step, by rw [hf]⟩
          · intro a ha y hy
            simp only [pback, alloc.vec.Vec.set_val_eq] at hy
            have hau : CodeHolds a u := by
              obtain ⟨z, hz, hza⟩ := himp a (hm a ha)
              rcases hu2 z hz with h | h
              · exact h ▸ hza
              · exact absurd hza (hmark a ha z h)
            by_cases hyi : y.val = i7.val
            · have : y.val = u.val ^^^ 1 := by rw [hyi, h7, p6]
              rw [codeHolds_xor a u y this]
              exact fun h => h hau
            · apply hmark a ha y
              rw [← hy]
              simp only [List.getElem!_eq_getElem?_getD]
              rw [List.getElem?_set_ne (fun h => hyi h.symm)]
    · simp only [WP.spec_ok]
      exact ⟨hd, hsame, by simp⟩
  · exact ⟨Nat.zero_le _, hc, ⟨_, rfl⟩, hp⟩

theorem delete_spec {F} (c : proved.Checker) (ids : Slice U64) (hc : Inv F c) :
    proved.Checker.delete c ids ⦃ r => Inv F r.2 ⦄ := by
  unfold proved.Checker.delete proved.Checker.delete_loop
  have hu := usize_ge
  apply loop.spec_decr_nat (measure := fun (_, i) => ids.val.length - i.val)
    (inv := fun (d, i) => i.val ≤ ids.val.length ∧ Inv F d)
  · rintro ⟨d, i⟩ ⟨hi, hd⟩
    simp only at hi hd ⊢
    unfold proved.Checker.delete_loop.body
    dsimp only
    split
    · have hlt := ‹i < _›
      replace hlt : i.val < ids.val.length := by scalar_tac
      step as ⟨id, pid⟩
      step as ⟨r, hr⟩
      cases r with
      | Err e =>
        simp [core.result.Result.Insts.CoreOpsTry.branch,
          core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
        exact hd
      | Ok p =>
        simp only [core.result.Result.Insts.CoreOpsTry.branch]
        simp only at hr
        obtain ⟨hid, hp0, hpe⟩ := hr
        have hmem : d.start.val[id.val]! ∈ d.start.val := by simp [hid]
        have good := hd.good _ hmem (by rw [hpe]; exact hp0)
        rw [hpe] at good
        obtain ⟨⟨fit1, fit2⟩, _⟩ := good
        have harena := hd.arena
        have hroom := hd.room
        have hsz : size d.arena.val p.val = 1 + d.arena.val[p.val]!.val := rfl
        have hw := words_set d.arena.val d.start.val id.val hid 0#u32 rfl (by rw [hpe]; exact hp0)
        rw [hpe, ← hd.live] at hw
        have hidu : (UScalar.cast .Usize id).val = id.val :=
          cast_u64_usize id (by have := d.start.property; omega)
        step as ⟨i3, p3⟩
        step as ⟨i4, p4⟩
        have h4 : i4.val = d.arena.val[p.val]!.val := by rw [p4, cast_usize, p3]; simp [fit1]
        step as ⟨i5, p5⟩
        step as ⟨i6, p6⟩
        step as ⟨i7, p7⟩
        step as ⟨x, back, px, pback⟩
        step as ⟨i8, p8⟩
        have h7 : i7.val = id.val := by rw [p7, hidu]
        refine ⟨by omega, ?_, by omega⟩
        refine ⟨hd.vars, hd.marks, hd.old, hd.arena, ?_, ?_, ?_, ?_, hd.refuted⟩
        · simp only [pback, alloc.vec.Vec.set_val_eq, List.length_set]; exact hd.start
        · simp only [pback, alloc.vec.Vec.set_val_eq]
          intro q hq h0
          rcases List.mem_or_eq_of_mem_set hq with hq | hq
          · exact hd.good q hq h0
          · exact absurd (by rw [hq]; rfl) h0
        · simp only [pback, alloc.vec.Vec.set_val_eq, h7]; omega
        · simp only; omega
    · simp only [WP.spec_ok]
      exact hd
  · exact ⟨Nat.zero_le _, hc⟩

/-- After `store`, the marked literals are false in each model that does not satisfy the clause. -/
theorem Stored.false {c k p} (h : Stored c k p) (hm : Marked c p) (a : Assignment) (ha : ¬ Satisfies a k) (x : U32)
    (hx : c.false_in.val[x.val]! = c.step) : ¬ CodeHolds a x :=
  fun hxa => ha ((h.same a).1 ⟨x, hm x hx, hxa⟩)

theorem add_problem_spec {F} (c : proved.Checker) (k : Slice I32) (hc : Inv F c) :
    proved.Checker.add_problem c k ⦃ r => match r.1 with
      | .Ok _ => Inv (k.val :: F) r.2
      | .Err _ => Inv F r.2 ⦄ := by
  unfold proved.Checker.add_problem
  step as ⟨r, d, hd, _, hr⟩
  cases r with
  | Err e =>
    simp [core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    exact hd
  | Ok p =>
    simp only [core.result.Result.Insts.CoreOpsTry.branch]
    simp only at hr
    have hs := hr.1
    step with publish_spec (F := k.val :: F) as ⟨c', h⟩
    · exact hd.cons _
    · exact fun a ha => (models_cons.1 ha).1
    exact h

theorem follows_spec {F} (c : proved.Checker) (k : Slice I32) (hints : Slice U64) (hc : Inv F c) :
    proved.Checker.follows c k hints ⦃ r => Inv F r.2 ∧ (r.1 = .Ok () → Implies F k.val) ⦄ := by
  unfold proved.Checker.follows
  step as ⟨r, d, hd, _, hr⟩
  cases r with
  | Err e =>
    simp [core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    exact hd
  | Ok p =>
    simp only [core.result.Result.Insts.CoreOpsTry.branch]
    simp only at hr
    step with propagate_spec (F := F) (fun a => Models a F ∧ ¬ Satisfies a k.val)
      as ⟨r, h1, f, hsame, h2⟩
    · exact fun a ha x hx => hr.1.false hr.2 a ha.2 x hx
    exact ⟨h1, fun e a ha => Classical.byContradiction fun hn => h2 e a ⟨ha, hn⟩⟩

@[step]
theorem next_id_spec (c : proved.Checker) :
    proved.Checker.next_id c ⦃ r => r.val = c.start.val.length ⦄ := by
  unfold proved.Checker.next_id
  simp only [WP.spec_ok]
  exact cast_u64 c.start.len

theorem add_derived_spec {F} (c : proved.Checker) (id : U64) (k : Slice I32) (hints : Slice U64)
    (hc : Inv F c) :
    proved.Checker.add_derived c id k hints ⦃ r =>
      Inv F r.2 ∧ (r.1 = .Ok () → Implies F k.val) ⦄ := by
  unfold proved.Checker.add_derived
  step as ⟨n, pn⟩
  split
  · simp only [WP.spec_ok]; exact ⟨hc, by simp⟩
  step as ⟨r, d, hd, _, hr⟩
  cases r with
  | Err e =>
    simp [core.result.Result.Insts.CoreOpsTry.branch,
      core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
    exact hd
  | Ok p =>
    simp only [core.result.Result.Insts.CoreOpsTry.branch]
    simp only at hr
    step with propagate_spec (F := F) (fun a => Models a F ∧ ¬ Satisfies a k.val)
      as ⟨r, d', h1, f, hsame, h2⟩
    · exact fun a ha x hx => hr.1.false hr.2 a ha.2 x hx
    cases r with
    | Err e =>
      simp [core.result.Result.Insts.CoreOpsTry_traitFromResidualResult.from_residual]
      exact h1
    | Ok _ =>
      simp only
      have hf : Implies F k.val :=
        fun a ha => Classical.byContradiction fun hn => h2 rfl a ⟨ha, hn⟩
      subst hsame
      have hs : Stored { d with false_in := f } k.val p.val :=
        ⟨hr.1.pos, hr.1.fits, hr.1.size, hr.1.range, hr.1.same, hr.1.room, hr.1.small, hr.1.start⟩
      step with publish_spec (F := F) as ⟨c', h⟩
      exact ⟨h, fun _ => hf⟩

end ScLrat
