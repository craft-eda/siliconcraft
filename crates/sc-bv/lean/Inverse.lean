import Ops

/-!
# `inverse` of `normalize.rs`: the inverse of an odd value modulo `2^w`

The loop of the code: `bits` low bits of `c * x` are those of 1, and each step doubles `bits`.
-/

namespace ScBv

variable {w : Nat}

/-- The loop `while bits < w` of `inverse`. -/
def inverseLoop (c x : BitVec w) (bits : Nat) (h : 0 < bits) : BitVec w :=
  if bits < w then inverseLoop c (x * (2#w - c * x)) (bits * 2) (by omega) else x
termination_by w - bits

def inverse (c : BitVec w) : BitVec w := inverseLoop c c 3 (by decide)

/-- `2^n` modulo `2^w`. -/
abbrev pow2 (w n : Nat) : BitVec w := BitVec.ofNat w (2 ^ n)

theorem pow2_add (w a b : Nat) : pow2 w a * pow2 w b = pow2 w (a + b) := by
  rw [pow2, pow2, pow2, ← BitVec.ofNat_mul, Nat.pow_add]

theorem pow2_far {w n : Nat} (h : w ≤ n) : pow2 w n = 0#w := by
  apply BitVec.eq_of_toNat_eq
  rw [BitVec.toNat_ofNat, BitVec.toNat_ofNat, Nat.zero_mod]
  exact Nat.mod_eq_zero_of_dvd (Nat.pow_dvd_pow 2 h)

theorem inverseLoop_spec (c x : BitVec w) (bits : Nat) (h : 0 < bits)
    (e : BitVec w) (he : c * x = 1#w + e * pow2 w bits) : c * inverseLoop c x bits h = 1#w := by
  unfold inverseLoop
  split
  · refine inverseLoop_spec c _ (bits * 2) (by omega) (-(e * e)) ?_
    have p := pow2_add w bits bits
    rw [show bits * 2 = bits + bits by omega, ← p]
    generalize pow2 w bits = q at he
    have two : 2#w = 1#w + 1#w := by rw [← BitVec.ofNat_add]
    rw [two, ← BitVec.mul_assoc, he]
    grind
  · rename_i hw
    rw [he, pow2_far (by omega)]; simp
termination_by w - bits

/-- An odd value is its own inverse to 3 bits. -/
theorem odd_square (n : Nat) (h : n % 2 = 1) : ∃ k, n * n = 1 + k * 8 := by
  obtain ⟨a, rfl⟩ : ∃ a, n = 2 * a + 1 := ⟨n / 2, by omega⟩
  have e : ∃ j, a * (a + 1) = 2 * j := by
    rcases Nat.mod_two_eq_zero_or_one a with h | h
    · exact ⟨a / 2 * (a + 1), by rw [← Nat.mul_assoc]; congr 1; omega⟩
    · exact ⟨a * ((a + 1) / 2), by rw [Nat.mul_left_comm]; congr 1; omega⟩
  obtain ⟨j, hj⟩ := e
  exact ⟨j, by grind⟩

/-- `c.bit(0)` is the condition of the code. -/
theorem inverse_mul (c : BitVec w) (h : c.getLsbD 0 = true) : c * inverse c = 1#w := by
  have h : c.toNat % 2 = 1 := by
    rw [BitVec.getLsbD, Nat.testBit_zero] at h; simpa using h
  obtain ⟨k, hk⟩ := odd_square _ h
  refine inverseLoop_spec c c 3 (by decide) (BitVec.ofNat w k) ?_
  rw [pow2, ← BitVec.ofNat_mul, ← BitVec.ofNat_add, ← hk, BitVec.ofNat_mul, BitVec.ofNat_toNat,
    BitVec.setWidth_eq]

/-- An equation times an odd value is the same equation. -/
theorem odd_cancel (c x y : BitVec w) (h : c.getLsbD 0 = true) : c * x = c * y ↔ x = y := by
  constructor
  · intro e
    have i := inverse_mul c h
    have := congrArg (inverse c * ·) e
    simp only [← BitVec.mul_assoc, BitVec.mul_comm (inverse c) c, i, BitVec.one_mul] at this
    exact this
  · rintro rfl; rfl

end ScBv
