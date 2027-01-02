import ScBlast.Proved
import ScLrat.Spec
open Aeneas Aeneas.Std Result
open ScLrat (Assignment Holds Satisfies)

/-! What the theorems of `ScBlast/Theorems.lean` are about. Everything that a reader has to check is
in this file, in the statements there and in `ScLrat/Spec.lean`, which defines assignments, literals
and clauses. -/

namespace ScBlast

/-- The value of a literal: whether `Holds a l`. -/
def bit (a : Assignment) (l : I32) : Bool := if 0 < l.val then a l.val.natAbs else !a l.val.natAbs

/-- The number that a word stands for, the lowest bit first. -/
def value (a : Assignment) : List I32 → Nat
  | [] => 0
  | l :: w => (bit a l).toNat + 2 * value a w

/-- The same as a bit vector with `n` bits. -/
def word (a : Assignment) (n : Nat) (w : List I32) : BitVec n := BitVec.ofNat n (value a w)

/-- What a call says about the literals that it returned. -/
abbrev Fact := Assignment → Prop

/-- The result `r` of an operator with two operands of the same width: the word has the value `f`. -/
def Binary (x y : Slice I32) (r : core.result.Result (alloc.vec.Vec I32) blast.BlastError)
    (f : (n : Nat) → BitVec n → BitVec n → BitVec n) : Fact := fun s =>
  ∀ z, r = .Ok z → z.val.length = x.val.length ∧ y.val.length = x.val.length ∧
    word s x.val.length z.val = f _ (word s x.val.length x.val) (word s x.val.length y.val)

/-- The same for a shift, whose second operand has a width of its own. -/
def Shift (x y : Slice I32) (r : core.result.Result (alloc.vec.Vec I32) blast.BlastError)
    (f : (n m : Nat) → BitVec n → BitVec m → BitVec n) : Fact := fun s =>
  ∀ z, r = .Ok z → z.val.length = x.val.length ∧
    word s x.val.length z.val = f _ _ (word s x.val.length x.val) (word s y.val.length y.val)

/-- The same for an operator whose result is one bit. -/
def Compare (x y : Slice I32) (r : core.result.Result I32 blast.BlastError)
    (f : (n : Nat) → BitVec n → BitVec n → Bool) : Fact := fun s =>
  ∀ l, r = .Ok l → y.val.length = x.val.length ∧
    bit s l = f _ (word s x.val.length x.val) (word s x.val.length y.val)

/-- `Op g f g'`: a call of an operator changed `g` to `g'`, and `f` is what it promises. A call that
was refused promises nothing: `r` is no `Ok` then. The operators on words are those of `BitVec` in Lean. The functions are the ones that Aeneas made from
`src/proved.rs`; `ok` says that the call returns. -/
inductive Op : blast.Gates → Fact → blast.Gates → Prop
  | and {g a b r g'} : blast.Gates.and g a b = ok (r, g') →
      Op g (fun s => ∀ l, r = .Ok l → bit s l = (bit s a && bit s b)) g'
  | or {g a b r g'} : blast.Gates.or g a b = ok (r, g') →
      Op g (fun s => ∀ l, r = .Ok l → bit s l = (bit s a || bit s b)) g'
  | xor {g a b r g'} : blast.Gates.xor g a b = ok (r, g') →
      Op g (fun s => ∀ l, r = .Ok l → bit s l = (bit s a ^^ bit s b)) g'
  | ite {g c t e r g'} : blast.Gates.ite g c t e = ok (r, g') →
      Op g (fun s => ∀ l, r = .Ok l → bit s l = if bit s c then bit s t else bit s e) g'
  | maj {g a b c r g'} : blast.Gates.maj g a b c = ok (r, g') →
      Op g (fun s => ∀ l, r = .Ok l →
        bit s l = decide (2 ≤ (bit s a).toNat + (bit s b).toNat + (bit s c).toNat)) g'
  | ite_word {g c t e r g'} : blast.Gates.ite_word g c t e = ok (r, g') →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = t.val.length ∧ e.val.length = t.val.length ∧
        word s t.val.length z.val =
          if word s 1 [c] = 1#1 then word s t.val.length t.val else word s t.val.length e.val) g'
  | add_carry {g x y c r g'} : blast.Gates.add_carry g x y c = ok (r, g') →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = x.val.length ∧ y.val.length = x.val.length ∧
        word s x.val.length z.val =
          word s x.val.length x.val + word s x.val.length y.val +
            (BitVec.ofBool (bit s c)).setWidth x.val.length) g'
  | add {g x y r g'} : blast.Gates.add g x y = ok (r, g') → Op g (Binary x y r fun _ a b => a + b) g'
  | sub {g x y r g'} : blast.Gates.sub g x y = ok (r, g') → Op g (Binary x y r fun _ a b => a - b) g'
  | mul {g x y r g'} : blast.Gates.mul g x y = ok (r, g') → Op g (Binary x y r fun _ a b => a * b) g'
  | and_word {g x y r g'} : blast.Gates.and_word g x y = ok (r, g') →
      Op g (Binary x y r fun _ a b => a &&& b) g'
  | or_word {g x y r g'} : blast.Gates.or_word g x y = ok (r, g') →
      Op g (Binary x y r fun _ a b => a ||| b) g'
  | xor_word {g x y r g'} : blast.Gates.xor_word g x y = ok (r, g') →
      Op g (Binary x y r fun _ a b => a ^^^ b) g'
  | eq {g x y r g'} : blast.Gates.eq g x y = ok (r, g') → Op g (Compare x y r fun _ a b => a == b) g'
  | ult {g x y r g'} : blast.Gates.ult g x y = ok (r, g') →
      Op g (Compare x y r fun _ a b => a.ult b) g'
  | ule {g x y r g'} : blast.Gates.ule g x y = ok (r, g') →
      Op g (Compare x y r fun _ a b => a.ule b) g'
  | slt {g x y r g'} : blast.Gates.slt g x y = ok (r, g') →
      Op g (Compare x y r fun _ a b => a.slt b) g'
  | sle {g x y r g'} : blast.Gates.sle g x y = ok (r, g') →
      Op g (Compare x y r fun _ a b => a.sle b) g'
  | shl {g x y r g'} : blast.Gates.shl g x y = ok (r, g') →
      Op g (Shift x y r fun _ _ a b => a <<< b) g'
  | lshr {g x y r g'} : blast.Gates.lshr g x y = ok (r, g') →
      Op g (Shift x y r fun _ _ a b => a >>> b) g'
  | ashr {g x y r g'} : blast.Gates.ashr g x y = ok (r, g') →
      Op g (Shift x y r fun _ _ a b => a.sshiftRight b.toNat) g'
  | udivrem {g x y q0 r0 r g'} : blast.Gates.udivrem g x y q0 r0 = ok (r, g') →
      Op g (fun s => ∀ q m, r = .Ok (q, m) →
        (y.val.length = x.val.length ∧ q0.val.length = x.val.length ∧
          r0.val.length = x.val.length ∧ q.val.length = x.val.length ∧
          m.val.length = x.val.length) ∧
        let n := x.val.length
        word s n q.val = (if word s n y.val = 0#n then word s n q0.val
          else word s n x.val / word s n y.val) ∧
        word s n m.val = (if word s n y.val = 0#n then word s n r0.val
          else word s n x.val % word s n y.val)) g'
  | neg {g x r g'} : blast.Gates.neg g x = ok (r, g') →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = x.val.length ∧
        word s x.val.length z.val = -word s x.val.length x.val) g'
  | not_word {g x r} : blast.Gates.not_word g x = ok r →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = x.val.length ∧
        word s x.val.length z.val = ~~~word s x.val.length x.val) g
  | concat {g x y r} : blast.concat x y = ok r →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = x.val.length + y.val.length ∧
        word s (x.val.length + y.val.length) z.val =
          word s x.val.length x.val ++ word s y.val.length y.val) g
  | extract {g x l n r} : blast.extract x l n = ok r →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = n.val ∧ l.val + n.val ≤ x.val.length ∧
        word s n.val z.val = (word s x.val.length x.val).extractLsb' l.val n.val) g
  | zero_extend {g x n r} : blast.zero_extend x n = ok r →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = n.val ∧ x.val.length ≤ n.val ∧
        word s n.val z.val = (word s x.val.length x.val).setWidth n.val) g
  | sign_extend {g x n r} : blast.sign_extend x n = ok r →
      Op g (fun s => ∀ z, r = .Ok z → z.val.length = n.val ∧ x.val.length ≤ n.val ∧
        word s n.val z.val = (word s x.val.length x.val).signExtend n.val) g

/-- `Run I W P g`: the gates `g` come from `Gates.new` by calls of its public functions, in any
order. `I` are the literals that `input` returned, `W` the clauses that `clause` returned, and `P` what
the operators promise. -/
inductive Run : List I32 → List (List I32) → List Fact → blast.Gates → Prop
  | new {g} : blast.Gates.new = ok g → Run [] [] [] g
  | input {I W P g l g'} : Run I W P g →
      blast.Gates.input g = ok (.Ok l, g') → Run (l :: I) W P g'
  | input_refused {I W P g e g'} : Run I W P g →
      blast.Gates.input g = ok (.Err e, g') → Run I W P g'
  | op {I W P g f g'} : Run I W P g → Op g f g' → Run I W (f :: P) g'
  | clause {I W P g v k c s} : Run I W P g →
      blast.Gates.clause g v k = ok (some c) → blast.Clause.literals c = ok s →
      Run I (s.val :: W) P g

/-- `Given T s W s'`: the sink `T` went from `s` to `s'` by taking or refusing each clause of `W`, the
last one first. -/
inductive Given {S : Type} (T : blast.Sink S) (s : S) : List (List I32) → S → Prop
  | none : Given T s [] s
  | clause {W s' k b s''} : Given T s W s' → T.clause s' k = ok (b, s'') →
      Given T s (k.val :: W) s''

/-- `Checker.add_problem` of `craft-lrat` as a sink. This is what a caller writes in Rust:
`impl Sink for Problem { fn clause(&mut self, k: &[i32]) -> bool { self.0.add_problem(k).is_ok() } }`. -/
def problem : blast.Sink proved.Checker where
  clause c k := do
    let (r, c') ← proved.Checker.add_problem c k
    ok (match r with | .Ok _ => true | .Err _ => false, c')

end ScBlast
