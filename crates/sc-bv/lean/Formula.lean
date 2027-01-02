import Wide

/-!
# `simplify.rs` and `cases.rs`: statements about models

The terms here have operators `F` and values `V` that are left open: `F` is an operator of
`src/term.rs` with its widths, `V` the values of all widths, and `ap` is `eval::apply`. A term has
three operands, as a row of the code; an operator with fewer does not look at the others.

`mk` is the constructor of the rewriter. All that is used of it is `MkSound`, the contract of each
`mk_*`: the value of the result is that of the operator on the operands.

An unsatisfiable answer needs one direction: when the new formula has no model, the old one has
none. Each such theorem says that a model of the old formula is a model of the new one. It needs no
order of the definitions and no check for cycles. The theorems with `SAT` are the other direction
where the code relies on a side condition for it.
-/

namespace ScBv

/-! ## Terms and the rebuilding of them -/

inductive Tm (F V : Type) where
  | var (v : Nat)
  | const (c : V)
  | app (f : F) (a b c : Tm F V)
deriving DecidableEq

namespace Tm
variable {F V : Type}

def eval (ap : F → V → V → V → V) (ρ : Nat → V) : Tm F V → V
  | var v => ρ v
  | const c => c
  | app f a b c => ap f (a.eval ap ρ) (b.eval ap ρ) (c.eval ap ρ)

/-- The contract of the constructors `mk_*`. -/
def MkSound (ap : F → V → V → V → V) (mk : F → Tm F V → Tm F V → Tm F V → Tm F V) : Prop :=
  ∀ ρ f a b c, (mk f a b c).eval ap ρ = ap f (a.eval ap ρ) (b.eval ap ρ) (c.eval ap ρ)

/-- `rebuild`: a term of the map is replaced, any other is made again from its operands. -/
def rebuild (mk : F → Tm F V → Tm F V → Tm F V → Tm F V) (map : Tm F V → Option (Tm F V)) :
    Tm F V → Tm F V
  | var v => (map (var v)).getD (var v)
  | const c => (map (const c)).getD (const c)
  | app f a b c =>
    (map (app f a b c)).getD (mk f (a.rebuild mk map) (b.rebuild mk map) (c.rebuild mk map))

/-- `remake`: only the operands are rebuilt. -/
def remake (mk : F → Tm F V → Tm F V → Tm F V → Tm F V) (map : Tm F V → Option (Tm F V)) :
    Tm F V → Tm F V
  | var v => var v
  | const c => const c
  | app f a b c => mk f (a.rebuild mk map) (b.rebuild mk map) (c.rebuild mk map)

/-- `s` is `t` or below it. -/
def Has : Tm F V → Tm F V → Prop
  | var v, s => s = var v
  | const c, s => s = const c
  | app f a b c, s => s = app f a b c ∨ a.Has s ∨ b.Has s ∨ c.Has s

def size : Tm F V → Nat
  | var _ => 1
  | const _ => 1
  | app _ a b c => a.size + b.size + c.size + 1

theorem has_self (t : Tm F V) : t.Has t := by cases t <;> simp [Has]

theorem has_size {t s : Tm F V} (h : t.Has s) : s.size ≤ t.size := by
  induction t with
  | var v => rw [show s = var v from h]; exact Nat.le_refl _
  | const c => rw [show s = const c from h]; exact Nat.le_refl _
  | app f a b c ha hb hc =>
    rcases h with rfl | h | h | h
    · exact Nat.le_refl _
    · have := ha h; simp only [size]; omega
    · have := hb h; simp only [size]; omega
    · have := hc h; simp only [size]; omega

variable {ap : F → V → V → V → V} {mk : F → Tm F V → Tm F V → Tm F V → Tm F V}

/-- Where each term of the map that occurs in `t` has the value of its replacement, `t` keeps its
value. -/
theorem rebuild_eval (hmk : MkSound ap mk) (map : Tm F V → Option (Tm F V)) (ρ : Nat → V)
    (t : Tm F V)
    (h : ∀ s r, t.Has s → map s = some r → r.eval ap ρ = s.eval ap ρ) :
    (t.rebuild mk map).eval ap ρ = t.eval ap ρ := by
  induction t with
  | var v =>
    unfold rebuild
    cases e : map (var v) with
    | none => rfl
    | some r => exact h _ r rfl e
  | const c =>
    unfold rebuild
    cases e : map (const c) with
    | none => rfl
    | some r => exact h _ r rfl e
  | app f a b c ha hb hc =>
    unfold rebuild
    cases e : map (app f a b c) with
    | some r => exact h _ r (.inl rfl) e
    | none =>
      rw [Option.getD_none, hmk, eval,
        ha fun s r hs => h s r (.inr (.inl hs)),
        hb fun s r hs => h s r (.inr (.inr (.inl hs))),
        hc fun s r hs => h s r (.inr (.inr (.inr hs)))]

/-- The same for `remake`, where only the terms strictly inside `t` matter. -/
theorem remake_eval (hmk : MkSound ap mk) (map : Tm F V → Option (Tm F V)) (ρ : Nat → V)
    (t : Tm F V)
    (h : ∀ s r, t.Has s → s.size < t.size → map s = some r → r.eval ap ρ = s.eval ap ρ) :
    (t.remake mk map).eval ap ρ = t.eval ap ρ := by
  cases t with
  | var v => rfl
  | const c => rfl
  | app f a b c =>
    unfold remake
    rw [hmk, eval,
      rebuild_eval hmk map ρ a fun s r hs => h s r (.inr (.inl hs)) (by
        have := has_size hs; simp only [size]; omega),
      rebuild_eval hmk map ρ b fun s r hs => h s r (.inr (.inr (.inl hs))) (by
        have := has_size hs; simp only [size]; omega),
      rebuild_eval hmk map ρ c fun s r hs => h s r (.inr (.inr (.inr hs))) (by
        have := has_size hs; simp only [size]; omega)]

/-- The value of a term depends on its variables only. -/
theorem eval_congr (ρ σ : Nat → V) (t : Tm F V) (h : ∀ v, t.Has (var v) → ρ v = σ v) :
    t.eval ap ρ = t.eval ap σ := by
  induction t with
  | var v => exact h v rfl
  | const c => rfl
  | app f a b c ha hb hc =>
    rw [eval, eval, ha fun v hv => h v (.inr (.inl hv)), hb fun v hv => h v (.inr (.inr (.inl hv))),
      hc fun v hv => h v (.inr (.inr (.inr hv)))]

end Tm

open Tm

variable {F V : Type} {ap : F → V → V → V → V} {mk : F → Tm F V → Tm F V → Tm F V → Tm F V}

/-- `ρ` gives each assertion the value `one`. -/
def Model (ap : F → V → V → V → V) (one : V) (ρ : Nat → V) (l : List (Tm F V)) : Prop :=
  ∀ t ∈ l, t.eval ap ρ = one

/-- From models to answers. -/
theorem no_model {one : V} {old new : List (Tm F V)}
    (h : ∀ ρ, Model ap one ρ old → Model ap one ρ new) (hn : ¬∃ ρ, Model ap one ρ new) :
    ¬∃ ρ, Model ap one ρ old := fun ⟨ρ, hρ⟩ => hn ⟨ρ, h ρ hρ⟩

/-! ## `flatten` -/

/-- A conjunction of two assertions is both; `hand` is `and_one` for the operator. -/
theorem FLATTEN_AND {one : V} {f : F} (hand : ∀ x y z, ap f x y z = one ↔ x = one ∧ y = one)
    (ρ : Nat → V) (a b c : Tm F V) (l : List (Tm F V)) :
    Model ap one ρ (app f a b c :: l) ↔ Model ap one ρ (a :: b :: l) := by
  simp only [Model, List.forall_mem_cons, eval, hand, and_assoc]

/-- Repeats and the constant 1 are dropped: the lists have the same other members. -/
theorem FLATTEN_DROP {one : V} (ρ : Nat → V) (old new : List (Tm F V))
    (h : ∀ t, t ∈ new ∨ t = const one ↔ t ∈ old ∨ t = const one) :
    Model ap one ρ old ↔ Model ap one ρ new := by
  constructor <;> intro m t ht
  · rcases (h t).1 (.inl ht) with h | rfl
    · exact m t h
    · rfl
  · rcases (h t).2 (.inl ht) with h | rfl
    · exact m t h
    · rfl

/-- A constant that is not 1 among the assertions: no model. -/
theorem FLATTEN_FALSE {one zero : V} (hz : zero ≠ one) (l : List (Tm F V))
    (h : const zero ∈ l) : ¬∃ ρ, Model ap one ρ l := fun ⟨_, m⟩ => hz (m _ h)

/-! ## `normalize`: a term of the map has the value of its replacement in every model -/

theorem NORMALIZE {one : V} (hmk : MkSound ap mk) (map : Tm F V → Option (Tm F V))
    (h : ∀ ρ s r, map s = some r → r.eval ap ρ = s.eval ap ρ) (ρ : Nat → V) (l : List (Tm F V)) :
    Model ap one ρ (l.map (rebuild mk map)) ↔ Model ap one ρ l := by
  simp only [Model, List.forall_mem_map]
  constructor <;> intro m t ht
  · rw [← m t ht, rebuild_eval hmk map ρ t fun s r _ => h ρ s r]
  · rw [← m t ht, rebuild_eval hmk map ρ t fun s r _ => h ρ s r]

/-! ## `definition`: what an assertion says about a variable -/

section
variable {w : Nat}

/-- The forms of `definition`. An assertion that is a variable says `v = 1` as it stands. -/
theorem DEFINITION_NOT_VAR (v : BitVec 1) : ~~~v = 1#1 ↔ v = 0#1 := by revert v; decide
/-- A complemented exclusive or is an equality of truth values. -/
theorem DEFINITION_XNOR (x y : BitVec 1) :
    (~~~(x ^^^ y) = 1#1 ↔ x = y) ∧ (~~~(x ^^^ y) = 1#1 ↔ y = x) := by revert x y; decide
theorem DEFINITION_XOR (x y : BitVec 1) :
    (x ^^^ y = 1#1 ↔ x = ~~~y) ∧ (x ^^^ y = 1#1 ↔ y = ~~~x) := by revert x y; decide
theorem DEFINITION_EQ (x y : BitVec w) : (eq x y = 1#1 ↔ x = y) ∧ (eq x y = 1#1 ↔ y = x) :=
  ⟨eq_one x y, (eq_one x y).trans eq_comm⟩
/-- An equality that `solve` turns into `v = root` (`SOLVE`): its complement holds for
`v = 1 + root`. A term has at least one bit. -/
theorem DEFINITION_NEQ (x y v root : BitVec w) (hw : 0 < w) (hs : x = y ↔ v = root)
    (hv : v = 1#w + root) : ~~~eq x y = 1#1 := by
  rw [not_one, eq_one, hs, hv]
  intro e
  have := congrArg BitVec.toNat (BitVec.add_left_eq_self.1 e)
  have p : 1 < 2 ^ w := Nat.one_lt_two_pow (by omega)
  rw [BitVec.toNat_ofNat, Nat.mod_eq_of_lt p] at this
  simp at this
end

/-! ## `substitute` -/

/-- The map after the definitions in `order`: each is rebuilt with the ones before it. -/
def defs [DecidableEq F] [DecidableEq V] (mk : F → Tm F V → Tm F V → Tm F V → Tm F V) :
    List (Nat × Tm F V) → (Tm F V → Option (Tm F V)) → Tm F V → Option (Tm F V)
  | [], map => map
  | (v, d) :: l, map =>
    defs mk l fun s => if s = var v then some (d.rebuild mk map) else map s

/-- The invariant: the map gives only values that are right in `ρ`, except for the variables `bad`,
which no definition uses. -/
theorem defs_eval [DecidableEq F] [DecidableEq V] (hmk : MkSound ap mk) (ρ : Nat → V)
    (bad : Nat → Prop) (order : List (Nat × Tm F V)) (map : Tm F V → Option (Tm F V))
    (hm : ∀ s r, map s = some r → (∃ v, s = var v ∧ bad v) ∨ r.eval ap ρ = s.eval ap ρ)
    (hd : ∀ e ∈ order, (∀ v, bad v → ¬e.2.Has (var v)) ∧ (bad e.1 ∨ ρ e.1 = e.2.eval ap ρ)) :
    ∀ s r, defs mk order map s = some r →
      (∃ v, s = var v ∧ bad v) ∨ r.eval ap ρ = s.eval ap ρ := by
  induction order generalizing map with
  | nil => exact hm
  | cons e order ih =>
    obtain ⟨v, d⟩ := e
    obtain ⟨h1, h2⟩ := hd (v, d) List.mem_cons_self
    refine ih _ ?_ fun e he => hd e (List.mem_cons_of_mem _ he)
    intro s r h
    split at h
    · rename_i hs
      subst hs
      rcases h2 with h2 | h2
      · exact .inl ⟨v, rfl, h2⟩
      · right
        cases h
        rw [rebuild_eval hmk map ρ d, ← h2]; rfl
        intro s r hs hr
        rcases hm s r hr with ⟨u, rfl, hu⟩ | h
        · exact absurd hs (h1 u hu)
        · exact h
    · exact hm s r h

/-- `substitute`. `order` has the definitions that are used, `keep` the assertions that stay. A
definition `v = d` comes from an assertion that says so (`DEFINITION_*`, `SOLVE`), or from a
disequality (`neq`); then no other assertion uses `v`, so neither a kept one nor a definition does.
A model of the old assertions is one of the new ones. Nothing is asked of the order. -/
theorem SUBSTITUTE [DecidableEq F] [DecidableEq V] {one : V} (hmk : MkSound ap mk)
    (old keep : List (Tm F V)) (order : List (Nat × Tm F V)) (neq : Nat → Prop)
    (hk : ∀ t ∈ keep, t ∈ old ∧ ∀ v, neq v → ¬t.Has (var v))
    (hd : ∀ e ∈ order, (∀ v, neq v → ¬e.2.Has (var v)) ∧
      (neq e.1 ∨ ∀ ρ, Model ap one ρ old → ρ e.1 = e.2.eval ap ρ))
    (ρ : Nat → V) (m : Model ap one ρ old) :
    Model ap one ρ (keep.map (rebuild mk (defs mk order fun _ => none))) := by
  intro t ht
  obtain ⟨u, hu, rfl⟩ := List.mem_map.1 ht
  obtain ⟨h1, h2⟩ := hk u hu
  have inv := defs_eval hmk ρ neq order (fun _ => none) (by intro s r h; cases h)
    fun e he => ⟨(hd e he).1, (hd e he).2.imp id fun h => h ρ m⟩
  rw [rebuild_eval hmk _ ρ u, m u h1]
  intro s r hs hr
  rcases inv s r hr with ⟨v, rfl, hv⟩ | h
  · exact absurd hs (h2 v hv)
  · exact h

theorem SUBSTITUTE_UNSAT [DecidableEq F] [DecidableEq V] {one : V} (hmk : MkSound ap mk)
    (old keep : List (Tm F V)) (order : List (Nat × Tm F V)) (neq : Nat → Prop)
    (hk : ∀ t ∈ keep, t ∈ old ∧ ∀ v, neq v → ¬t.Has (var v))
    (hd : ∀ e ∈ order, (∀ v, neq v → ¬e.2.Has (var v)) ∧
      (neq e.1 ∨ ∀ ρ, Model ap one ρ old → ρ e.1 = e.2.eval ap ρ))
    (hn : ¬∃ ρ, Model ap one ρ (keep.map (rebuild mk (defs mk order fun _ => none)))) :
    ¬∃ ρ, Model ap one ρ old :=
  no_model (SUBSTITUTE hmk old keep order neq hk hd) hn

/-- The disequality rule by itself: the assertion `t` is dropped. -/
theorem DISEQUALITY_UNSAT {one : V} (t : Tm F V) (rest : List (Tm F V))
    (hn : ¬∃ ρ, Model ap one ρ rest) : ¬∃ ρ, Model ap one ρ (t :: rest) :=
  no_model (fun _ m s hs => m s (List.mem_cons_of_mem _ hs)) hn

/-- The other direction, which needs that only `t` uses `v` and that `d` does not: a model of the
rest with the value of `d` for `v` is a model of all. `ht` is `DEFINITION_NEQ`. -/
theorem DISEQUALITY_SAT {one : V} (t : Tm F V) (rest : List (Tm F V)) (v : Nat) (d : Tm F V)
    (ht : ∀ ρ, ρ v = d.eval ap ρ → t.eval ap ρ = one) (hr : ∀ s ∈ rest, ¬s.Has (var v))
    (hd : ¬d.Has (var v)) (ρ : Nat → V) (m : Model ap one ρ rest) :
    Model ap one (fun u => if u = v then d.eval ap ρ else ρ u) (t :: rest) := by
  have same : ∀ s : Tm F V, ¬s.Has (var v) →
      s.eval ap (fun u => if u = v then d.eval ap ρ else ρ u) = s.eval ap ρ := by
    intro s hs
    refine eval_congr _ _ s fun u hu => ?_
    have : u ≠ v := by rintro rfl; exact hs hu
    simp [this]
  intro s hs
  rcases List.mem_cons.1 hs with rfl | hs
  · exact ht _ (by rw [same d hd]; simp)
  · rw [same s (hr s hs)]; exact m s hs

/-! ## `embed`

An assertion is a term `p` with the value that it has in a model: 1, or 0 for the complement of `p`.
The map has the value of the assertions; a term that comes twice has one of them. -/

abbrev Claims (ap : F → V → V → V → V) (ρ : Nat → V) (l : List (Tm F V × V)) : Prop :=
  ∀ e ∈ l, e.1.eval ap ρ = e.2

def embedded (mk : F → Tm F V → Tm F V → Tm F V → Tm F V) (map : Tm F V → Option V)
    (l : List (Tm F V × V)) : List (Tm F V × V) :=
  l.map fun e => (e.1.remake mk fun s => (map s).map const, e.2)

/-- A model of the old assertions is one of the new ones. That an assertion changes only by others
strictly inside it is not needed here. -/
theorem EMBED (hmk : MkSound ap mk) (map : Tm F V → Option V) (l : List (Tm F V × V))
    (hm : ∀ s c, map s = some c → (s, c) ∈ l) (ρ : Nat → V) (m : Claims ap ρ l) :
    Claims ap ρ (embedded mk map l) := by
  intro e he
  obtain ⟨o, ho, rfl⟩ := List.mem_map.1 he
  simp only
  rw [remake_eval hmk _ ρ o.1, m o ho]
  intro s r _ _ hr
  obtain ⟨c, hc, rfl⟩ := Option.map_eq_some_iff.1 hr
  exact (m _ (hm s c hc)).symm

theorem EMBED_UNSAT (hmk : MkSound ap mk) (map : Tm F V → Option V) (l : List (Tm F V × V))
    (hm : ∀ s c, map s = some c → (s, c) ∈ l)
    (hn : ¬∃ ρ, Claims ap ρ (embedded mk map l)) : ¬∃ ρ, Claims ap ρ l :=
  fun ⟨ρ, h⟩ => hn ⟨ρ, EMBED hmk map l hm ρ h⟩

/-- The other direction, by induction over the size: an assertion changes only by assertions that
are strictly inside it, and these hold already. -/
theorem EMBED_SAT (hmk : MkSound ap mk) (map : Tm F V → Option V) (l : List (Tm F V × V))
    (hm : ∀ s c, map s = some c → (s, c) ∈ l) (ρ : Nat → V)
    (m : Claims ap ρ (embedded mk map l)) : Claims ap ρ l := by
  have : ∀ n, ∀ e ∈ l, e.1.size = n → e.1.eval ap ρ = e.2 := by
    intro n
    induction n using Nat.strongRecOn with
    | ind n ih =>
      intro e he hn
      have := m _ (List.mem_map_of_mem he)
      simp only at this
      rw [← this, remake_eval hmk _ ρ e.1]
      intro s r _ hs hr
      obtain ⟨c, hc, rfl⟩ := Option.map_eq_some_iff.1 hr
      exact (ih s.size (by omega) (s, c) (hm s c hc) rfl).symm
  exact fun e he => this _ e he rfl

/-! ## `cases.rs` -/

/-- The map of one case: each leaf gets its truth value. -/
def caseMap [DecidableEq F] [DecidableEq V] (bit : Bool → V) (leaves : List (Tm F V))
    (case : List Bool) (t : Tm F V) : Option (Tm F V) :=
  ((leaves.zip case).lookup t).map fun b => const (bit b)

/-- For each assignment there is a case in which the rebuilt terms have the values of the terms. -/
theorem case_of [DecidableEq F] [DecidableEq V] (hmk : MkSound ap mk) (bit : Bool → V)
    (leaves : List (Tm F V)) (ρ : Nat → V)
    (hl : ∀ l ∈ leaves, ∃ b, l.eval ap ρ = bit b) :
    ∃ case : List Bool, case.length = leaves.length ∧
      ∀ t : Tm F V, (t.rebuild mk (caseMap bit leaves case)).eval ap ρ = t.eval ap ρ := by
  have : ∃ case : List Bool, case.length = leaves.length ∧
      ∀ s b, (leaves.zip case).lookup s = some b → s.eval ap ρ = bit b := by
    clear hmk
    induction leaves with
    | nil => exact ⟨[], rfl, by intro s b h; simp at h⟩
    | cons l leaves ih =>
      obtain ⟨case, h1, h2⟩ := ih fun l hl' => hl l (List.mem_cons_of_mem _ hl')
      obtain ⟨b, hb⟩ := hl l List.mem_cons_self
      refine ⟨b :: case, by simp [h1], ?_⟩
      intro s b' h
      rw [List.zip_cons_cons, List.lookup_cons] at h
      split at h
      · rename_i e
        rw [eq_of_beq e, hb]; cases h; rfl
      · exact h2 s b' h
  obtain ⟨case, h1, h2⟩ := this
  refine ⟨case, h1, fun t => rebuild_eval hmk _ ρ t ?_⟩
  intro s r _ hr
  obtain ⟨b, hb, rfl⟩ := Option.map_eq_some_iff.1 hr
  exact (h2 s b hb).symm

/-- `by_cases`: the rebuilt terms are equal in each case, for all values of the variables. The
leaves are truth values (`hl`). The number of leaves is free; the code stops at `MAX_LEAVES`. -/
theorem CASES_EQUAL [DecidableEq F] [DecidableEq V] (hmk : MkSound ap mk) (bit : Bool → V)
    (leaves : List (Tm F V)) (x y : Tm F V)
    (hl : ∀ l ∈ leaves, ∀ ρ, ∃ b, l.eval ap ρ = bit b)
    (h : ∀ case : List Bool, case.length = leaves.length → ∀ ρ,
      (x.rebuild mk (caseMap bit leaves case)).eval ap ρ =
        (y.rebuild mk (caseMap bit leaves case)).eval ap ρ)
    (ρ : Nat → V) : x.eval ap ρ = y.eval ap ρ := by
  obtain ⟨case, h1, h2⟩ := case_of hmk bit leaves ρ fun l h => hl l h ρ
  rw [← h2 x, ← h2 y, h case h1 ρ]

/-- The rebuilt terms differ in each case. -/
theorem CASES_DIFFERENT [DecidableEq F] [DecidableEq V] (hmk : MkSound ap mk) (bit : Bool → V)
    (leaves : List (Tm F V)) (x y : Tm F V)
    (hl : ∀ l ∈ leaves, ∀ ρ, ∃ b, l.eval ap ρ = bit b)
    (h : ∀ case : List Bool, case.length = leaves.length → ∀ ρ,
      (x.rebuild mk (caseMap bit leaves case)).eval ap ρ ≠
        (y.rebuild mk (caseMap bit leaves case)).eval ap ρ)
    (ρ : Nat → V) : x.eval ap ρ ≠ y.eval ap ρ := by
  obtain ⟨case, h1, h2⟩ := case_of hmk bit leaves ρ fun l h => hl l h ρ
  rw [← h2 x, ← h2 y]
  exact h case h1 ρ

end ScBv
