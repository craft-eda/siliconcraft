import ScLrat.Spec
open Aeneas Aeneas.Std

/-! Clauses in a list of words: the number of codes, then the codes. -/

namespace ScLrat


def CodeHolds (a : Assignment) (x : U32) : Prop := a (x.val / 2) = decide (x.val % 2 = 0)

def size (w : List U32) (p : Nat) : Nat := 1 + w[p]!.val
def clauseAt (w : List U32) (p : Nat) : List U32 := w.slice (p + 1) (p + size w p)

def Fits (w : List U32) (p : Nat) : Prop := p < w.length ∧ p + size w p ≤ w.length

theorem getElem!_append_left' (w w' : List U32) (p : Nat) (h : p < w.length) :
    (w ++ w')[p]! = w[p]! := by
  simp [List.getElem!_eq_getElem?_getD, List.getElem?_append_left h]

theorem size_append {w : List U32} (w' : List U32) {p : Nat} (h : p < w.length) :
    size (w ++ w') p = size w p := by
  simp only [size, getElem!_append_left' _ _ _ h]

theorem clauseAt_append {w : List U32} (w' : List U32) {p : Nat} (h : Fits w p) :
    clauseAt (w ++ w') p = clauseAt w p := by
  obtain ⟨h1, h2⟩ := h
  have hpos : 0 < size w p := by simp only [size]; omega
  simp only [clauseAt, size_append w' h1, List.slice]
  rw [List.drop_append_of_le_length (by omega), List.take_append_of_le_length]
  rw [List.length_drop]; omega

theorem fits_append {w : List U32} (w' : List U32) {p : Nat} (h : Fits w p) :
    Fits (w ++ w') p := by
  obtain ⟨h1, h2⟩ := h
  constructor
  · simp; omega
  · rw [size_append w' h1]; simp; omega

/-- A block copied to the end of another list is the same clause there. -/
theorem copied {w : List U32} (v : List U32) {p : Nat} (h : Fits w p) :
    Fits (v ++ w.slice p (p + size w p)) v.length ∧
    size (v ++ w.slice p (p + size w p)) v.length = size w p ∧
    clauseAt (v ++ w.slice p (p + size w p)) v.length = clauseAt w p := by
  obtain ⟨h1, h2⟩ := h
  have hlen : (w.slice p (p + size w p)).length = size w p := by
    rw [List.slice_length]; omega
  have hpos : 0 < size w p := by simp only [size]; omega
  have hhead : (v ++ w.slice p (p + size w p))[v.length]! = w[p]! := by
    simp only [List.getElem!_eq_getElem?_getD]
    rw [List.getElem?_append_right (Nat.le_refl _), List.getElem?_slice]
    · simp
    omega
  have hsize : size (v ++ w.slice p (p + size w p)) v.length = size w p := by
    simp only [size] at *
    rw [hhead]
  refine ⟨⟨by simp; omega, by rw [hsize]; simp; omega⟩, hsize, ?_⟩
  simp only [clauseAt, hsize]
  simp only [List.slice]
  rw [List.drop_append, List.drop_eq_nil_of_le (by omega), List.nil_append, List.drop_take,
    List.drop_drop, List.take_take]
  congr 1 <;> [skip; congr 1] <;> omega

/-- The words that the clauses of a table of positions take. -/
def words (w : List U32) (t : List U32) : Nat :=
  (t.map fun p => if p.val = 0 then 0 else size w p.val).sum

theorem words_append {w : List U32} (w' : List U32) {t : List U32}
    (h : ∀ p ∈ t, p.val ≠ 0 → p.val < w.length) : words (w ++ w') t = words w t := by
  unfold words
  congr 1
  apply List.map_congr_left
  intro p hp
  by_cases h0 : p.val = 0
  · simp [h0]
  · simp only [h0, ite_false]; exact size_append w' (h p hp h0)

theorem words_cons (w : List U32) (p : U32) (t : List U32) :
    words w (p :: t) = (if p.val = 0 then 0 else size w p.val) + words w t := by
  simp [words]

theorem words_concat (w : List U32) (t : List U32) (p : U32) :
    words w (t ++ [p]) = words w t + (if p.val = 0 then 0 else size w p.val) := by
  simp [words]

theorem words_set (w : List U32) (t : List U32) (i : Nat) (h : i < t.length) (z : U32)
    (hz : z.val = 0) (hp : t[i]!.val ≠ 0) :
    words w (t.set i z) + size w t[i]!.val = words w t := by
  induction t generalizing i with
  | nil => simp at h
  | cons q t ih =>
    cases i with
    | zero =>
      simp at hp
      simp [words_cons, hz, hp]
      omega
    | succ i =>
      simp at h hp
      have := ih i h (by simpa using hp)
      simp only [List.set_cons_succ, words_cons]
      simp at this ⊢
      omega

theorem words_split (w : List U32) (t : List U32) (i : Nat) (h : i < t.length) :
    words w (t.drop i) =
      (if t[i]!.val = 0 then 0 else size w t[i]!.val) + words w (t.drop (i + 1)) := by
  rw [List.drop_eq_getElem_cons h, words_cons]
  simp [h]

theorem codeHolds_xor (a : Assignment) (x y : U32) (h : y.val = x.val ^^^ 1) :
    CodeHolds a y ↔ ¬ CodeHolds a x := by
  have h1 : y.val / 2 = x.val / 2 := by rw [h, Nat.xor_div_two]; simp
  have h2 : y.val % 2 = (x.val + 1) % 2 := by rw [h]; exact Nat.xor_mod_two_eq
  unfold CodeHolds
  rw [h1]
  rcases Nat.mod_two_eq_zero_or_one x.val with h3 | h3
  · have : y.val % 2 = 1 := by omega
    simp [h3, this]
  · have : y.val % 2 = 0 := by omega
    simp [h3, this]

theorem xor_one_lt {x n : Nat} (h : x < 2 * n) : x ^^^ 1 < 2 * n := by
  have h1 : (x ^^^ 1) / 2 = x / 2 := by rw [Nat.xor_div_two]; simp
  omega

theorem xor_one_ge {x : Nat} (h : 2 ≤ x) : 2 ≤ x ^^^ 1 := by
  have h1 : (x ^^^ 1) / 2 = x / 2 := by rw [Nat.xor_div_two]; simp
  omega

end ScLrat
