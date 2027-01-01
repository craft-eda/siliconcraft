import ScLrat.Proved
open Aeneas Aeneas.Std Result

/-! What the theorems of `ScLrat/Theorems.lean` are about. Everything that a reader has to check is
in this file and in the statements there. -/

namespace ScLrat

/-- An assignment gives a truth value to each variable. -/
abbrev Assignment := Nat → Bool

/-- A literal is a signed number: `v` says that the variable `v` is true, `-v` that it is false. -/
def Holds (a : Assignment) (l : I32) : Prop :=
  if 0 < l.val then a l.val.natAbs = true else a l.val.natAbs = false

/-- A clause holds when one of its literals does. -/
def Satisfies (a : Assignment) (c : List I32) : Prop := ∃ l ∈ c, Holds a l

/-- A model of a problem satisfies each of its clauses. -/
def Models (a : Assignment) (F : List (List I32)) : Prop := ∀ c ∈ F, Satisfies a c

/-- The problem has no model. -/
def Unsatisfiable (F : List (List I32)) : Prop := ¬ ∃ a, Models a F

/-- Each model of the problem satisfies the clause. -/
def Implies (F : List (List I32)) (c : List I32) : Prop := ∀ a, Models a F → Satisfies a c

/-- `Run F A c`: the checker `c` comes from `Checker.new` by calls of its public functions. `F` are
the clauses that `add_problem` took and `A` those that `add_derived` took. The functions are the ones
that Aeneas made from `src/proved.rs`; `ok` says that the call returns. -/
inductive Run : List (List I32) → List (List I32) → proved.Checker → Prop
  | new {vars c} :
      proved.Checker.new vars = ok (.Ok c) → Run [] [] c
  | add_problem {F A c k c'} : Run F A c →
      proved.Checker.add_problem c k = ok (.Ok (), c') → Run (k.val :: F) A c'
  | add_problem_refused {F A c k e c'} : Run F A c →
      proved.Checker.add_problem c k = ok (.Err e, c') → Run F A c'
  | add_derived {F A c id k hints c'} : Run F A c →
      proved.Checker.add_derived c id k hints = ok (.Ok (), c') → Run F (k.val :: A) c'
  | add_derived_refused {F A c id k hints e c'} : Run F A c →
      proved.Checker.add_derived c id k hints = ok (.Err e, c') → Run F A c'
  | follows {F A c k hints r c'} : Run F A c →
      proved.Checker.follows c k hints = ok (r, c') → Run F A c'
  | delete {F A c ids r c'} : Run F A c →
      proved.Checker.delete c ids = ok (r, c') → Run F A c'

end ScLrat
