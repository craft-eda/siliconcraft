import ScWord.Attr

/-!
# Semantics of the SiliconCraft Word IR ops

One definition per op of the Word IR text form (`docs/site/src/content/docs/formats/word-text.md`,
`sc.word 1`). This file is the trusted part of the Lean export: each definition is small and
reads as the "Value" column of the page. Only Lean core (`BitVec`) is used.

Conventions:

* A value of type `iW` is a `BitVec W`. An array `!array<N x iW>` is the flat `BitVec (N * W)`
  of the page: element `k` is bits `k * W` to `k * W + W - 1`, element 0 lowest. `bitcast`
  is the identity on these bits.
* A width is always an explicit leading argument, so an exported design has literal widths.
* A free value (page section "Free values and don't-care") is an explicit argument of the op
  that can make one; the exporter passes a field of the `Free` structure there, so a proof
  quantifies over every choice.
* An index or address is a `BitVec m` of any width; `u(a)` is `a.toNat`.
-/

namespace ScWord

/-! ## Ports and constants -/

/-- `op.const`: the constant `H`, which fits `W` bits. -/
@[sc_ops] def const (w : Nat) (h : Nat) : BitVec w := BitVec.ofNat w h

/-! ## Arithmetic -/

/-- `op.add` (two operands; more operands are folded): sum modulo 2^W. -/
@[sc_ops] def add (_w : Nat) (a b : BitVec _w) : BitVec _w := a + b

/-- `op.sub`: `a - b` modulo 2^W. -/
@[sc_ops] def sub (_w : Nat) (a b : BitVec _w) : BitVec _w := a - b

/-- `op.mul`: the low `W` bits of the product. -/
@[sc_ops] def mul (_w : Nat) (a b : BitVec _w) : BitVec _w := a * b

/-- `op.neg`: `-a` modulo 2^W. -/
@[sc_ops] def neg (_w : Nat) (a : BitVec _w) : BitVec _w := -a

/-- `op.divu`: `u(a) / u(b)` rounded down; a free value `fr` if `b` is 0. -/
@[sc_ops] def divu (_w : Nat) (a b fr : BitVec _w) : BitVec _w := if b = 0 then fr else a / b

/-- `op.modu`: `u(a)` modulo `u(b)`; a free value `fr` if `b` is 0. -/
@[sc_ops] def modu (_w : Nat) (a b fr : BitVec _w) : BitVec _w := if b = 0 then fr else a % b

/-- `op.divs`: `s(a) / s(b)` truncated toward zero, modulo 2^W (the most negative value divided
by -1 is the most negative value); a free value `fr` if `b` is 0. -/
@[sc_ops] def divs (_w : Nat) (a b fr : BitVec _w) : BitVec _w := if b = 0 then fr else BitVec.sdiv a b

/-- `op.mods`: `s(a) - s(b) * trunc(s(a) / s(b))`, the sign of the dividend; a free value `fr`
if `b` is 0. -/
@[sc_ops] def mods (_w : Nat) (a b fr : BitVec _w) : BitVec _w := if b = 0 then fr else BitVec.srem a b

/-! ## Bitwise and reductions -/

/-- `op.and` (two operands; more operands are folded). -/
@[sc_ops] def and (_w : Nat) (a b : BitVec _w) : BitVec _w := a &&& b

/-- `op.or` (two operands). -/
@[sc_ops] def or (_w : Nat) (a b : BitVec _w) : BitVec _w := a ||| b

/-- `op.xor` (two operands). -/
@[sc_ops] def xor (_w : Nat) (a b : BitVec _w) : BitVec _w := a ^^^ b

/-- `op.not`: bitwise not. -/
@[sc_ops] def not (_w : Nat) (a : BitVec _w) : BitVec _w := ~~~a

/-- `op.and_r`: 1 if all bits of `a` are 1. -/
@[sc_ops] def andR (w : Nat) (a : BitVec w) : BitVec 1 := BitVec.ofBool (a == BitVec.allOnes w)

/-- `op.or_r`: 1 if some bit of `a` is 1. -/
@[sc_ops] def orR (w : Nat) (a : BitVec w) : BitVec 1 := BitVec.ofBool (a != 0)

/-- `op.xor_r`: 1 if the number of 1 bits of `a` is odd. -/
@[sc_ops] def xorR (w : Nat) (a : BitVec w) : BitVec 1 :=
  BitVec.ofBool ((List.range w).foldl (fun acc i => acc ^^ a.getLsbD i) false)

/-! ## Comparison and shifts -/

/-- `op.icmp.eq`. -/
@[sc_ops] def icmpEq (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a == b)
/-- `op.icmp.ne`. -/
@[sc_ops] def icmpNe (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a != b)
/-- `op.icmp.ult`: `u(a) < u(b)`. -/
@[sc_ops] def icmpUlt (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a.ult b)
/-- `op.icmp.ule`: `u(a) <= u(b)`. -/
@[sc_ops] def icmpUle (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a.ule b)
/-- `op.icmp.ugt`: `u(a) > u(b)`. -/
@[sc_ops] def icmpUgt (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (b.ult a)
/-- `op.icmp.uge`: `u(a) >= u(b)`. -/
@[sc_ops] def icmpUge (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (b.ule a)
/-- `op.icmp.slt`: `s(a) < s(b)`. -/
@[sc_ops] def icmpSlt (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a.slt b)
/-- `op.icmp.sle`: `s(a) <= s(b)`. -/
@[sc_ops] def icmpSle (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (a.sle b)
/-- `op.icmp.sgt`: `s(a) > s(b)`. -/
@[sc_ops] def icmpSgt (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (b.slt a)
/-- `op.icmp.sge`: `s(a) >= s(b)`. -/
@[sc_ops] def icmpSge (w : Nat) (a b : BitVec w) : BitVec 1 := BitVec.ofBool (b.sle a)

/-- `op.shl`: `a` shifted left by `u(b)` bits, zero fill; 0 if `u(b) >= W`. -/
@[sc_ops] def shl (_w : Nat) (a b : BitVec _w) : BitVec _w :=
  -- `_w < 2 ^ _w`, so the constant does not wrap. The guard also keeps the runtime from
  -- shifting a `Nat` by a huge amount.
  if b.ult (BitVec.ofNat _w _w) then a <<< b else 0

/-- `op.shru`: logical shift right by `u(b)`, zero fill; 0 if `u(b) >= W`. -/
@[sc_ops] def shru (_w : Nat) (a b : BitVec _w) : BitVec _w :=
  if b.ult (BitVec.ofNat _w _w) then a >>> b else 0

/-- `op.shrs`: arithmetic shift right by `u(b)`; every bit is the sign bit if `u(b) >= W`. -/
@[sc_ops] def shrs (_w : Nat) (a b : BitVec _w) : BitVec _w := BitVec.sshiftRight a b.toNat

/-! ## Bit selection and extension -/

/-- `op.extract`: bits `L` to `L + R - 1` of `a`. -/
@[sc_ops] def extract (_w : Nat) (r : Nat) (a : BitVec _w) (l : Nat) : BitVec r := BitVec.extractLsb' l r a

/-- `op.shiftx`: bit `i` of the result is bit `u(s) + i` of `a` when `u(s) + i < W`; every
other bit is the same bit of the free value `fr`. -/
@[sc_ops] def shiftx (w r : Nat) {m : Nat} (a : BitVec w) (s : BitVec m) (fr : BitVec r) : BitVec r :=
  let k := s.toNat
  let valid : BitVec r := BitVec.ofNat r (2 ^ (w - k) - 1)
  let sh : BitVec r := BitVec.setWidth r ((BitVec.setWidth (r + w) a) >>> k)
  (sh &&& valid) ||| (fr &&& ~~~valid)

/-- `op.concat` (two operands; more operands are folded left): the first operand is the most
significant. -/
@[sc_ops] def concat (wa wb : Nat) (a : BitVec wa) (b : BitVec wb) : BitVec (wa + wb) := a ++ b

/-- `op.replicate`: `n` copies of `a`. -/
@[sc_ops] def replicate (w : Nat) (n : Nat) (a : BitVec w) : BitVec (w * n) := BitVec.replicate n a

/-- `op.zext`: `a` with zero bits above, to `r` bits. -/
@[sc_ops] def zext (_w : Nat) (r : Nat) (a : BitVec _w) : BitVec r := BitVec.setWidth r a

/-- `op.sext`: `a` with copies of its top bit above, to `r` bits. -/
@[sc_ops] def sext (_w : Nat) (r : Nat) (a : BitVec _w) : BitVec r := BitVec.signExtend r a

/-! ## Arrays and fixed values -/

/-- `op.array_create`, one element at a time: the array `lo` of `k` elements with `e` as a new
element above them. `array_create e0, e1, ..., eN-1` is `arrayCons e(N-1) (... (arrayCons e1 e0))`,
where `e0` is the array of one element. -/
@[sc_ops] def arrayCons (w lo : Nat) (e : BitVec w) (acc : BitVec lo) : BitVec (w + lo) := e ++ acc

/-- `op.array_get`: element `u(i)` of `a`; the free value `fr` if `u(i) >= N`. -/
@[sc_ops] def arrayGet (n w : Nat) {m : Nat} (a : BitVec (n * w)) (i : BitVec m) (fr : BitVec w) :
    BitVec w :=
  if i.toNat < n then BitVec.setWidth w (a >>> (i.toNat * w)) else fr

/-- `op.array_inject`: `a` with element `u(i)` set to `e`; `a` if `u(i) >= N`. -/
@[sc_ops] def arrayInject (n w : Nat) {m : Nat} (a : BitVec (n * w)) (i : BitVec m) (e : BitVec w) :
    BitVec (n * w) :=
  if i.toNat < n then
    let slot : BitVec (n * w) := BitVec.ofNat (n * w) (2 ^ w - 1) <<< (i.toNat * w)
    (a &&& ~~~slot) ||| (BitVec.setWidth (n * w) e <<< (i.toNat * w))
  else a

/-- `op.bitcast`: the same bits in another type of the same width (the exporter writes the
same `BitVec n` on both sides). -/
@[sc_ops] def bitcast (n : Nat) (a : BitVec n) : BitVec n := a

/-- `op.freeze`: the value of `a`. Free values are explicit fields of the `Free` structure, so
each is one value that every reader sees, and `freeze` is the identity. -/
@[sc_ops] def freeze (n : Nat) (a : BitVec n) : BitVec n := a

/-! ## Memories -/

/-- `op.read_port`: row `u(a)` of the contents `mem` of `n` rows of `w` bits; the free value
`fr` if `u(a) >= N`. -/
@[sc_ops] def readPort (n w : Nat) {m : Nat} (mem : BitVec (n * w)) (a : BitVec m) (fr : BitVec w) :
    BitVec w :=
  arrayGet n w mem a fr

/-- `op.write_port`, the contents after the edge for one port: when `en` is 1 and `u(a) < N`,
the bits of row `u(a)` where `k` is 1 take the bits of `d`. The exporter applies the ports of a
memory in order of their priority, the lowest first, so the higher priority wins. -/
@[sc_ops] def writePort (n w : Nat) {m : Nat} (mem : BitVec (n * w)) (a : BitVec m) (en : BitVec 1)
    (d k : BitVec w) : BitVec (n * w) :=
  if en = 1 ∧ a.toNat < n then
    let row : BitVec w := BitVec.setWidth w (mem >>> (a.toNat * w))
    arrayInject n w mem a ((row &&& ~~~k) ||| (d &&& k))
  else mem

/-! ## Selection and tri-state -/

/-- `op.mux`: `t` if `s` is 1, else `f`. -/
@[sc_ops] def mux (_w : Nat) (s : BitVec 1) (t f : BitVec _w) : BitVec _w := if s = 1 then t else f

/-- `op.onehot_mux`, one data value at a time: `d` if the select `sel` of `n` bits is exactly
`1 <<< i` (bit `i` is the only bit set), else `acc`. The exporter chains it over the data
values `d0, ..., dN-1` starting from the free value `fr` of the op: the result is `d_i` if
exactly one bit of the select is set and it is bit `i`, else the free value. -/
@[sc_ops] def onehotCase (n w : Nat) (sel : BitVec n) (i : Nat) (d acc : BitVec w) : BitVec w :=
  if sel = (1#n <<< i) then d else acc

/-- `op.tristate`: `d` if `e` is 1, else the free value `fr`. -/
@[sc_ops] def tristate (_w : Nat) (e : BitVec 1) (d fr : BitVec _w) : BitVec _w := if e = 1 then d else fr

/-! ## State -/

/-- `reg.plain` next state: `d`. -/
@[sc_ops] def regNext (_w : Nat) (_q d : BitVec _w) : BitVec _w := d
/-- `reg.en` next state: `d` if `en` is 1, else `state`. -/
@[sc_ops] def regNextEn (_w : Nat) (q d : BitVec _w) (e : BitVec 1) : BitVec _w := if e = 1 then d else q
/-- `reg.sync` and `reg.async` next state: `r ? rv : d`. -/
@[sc_ops] def regNextRst (_w : Nat) (_q d : BitVec _w) (r : BitVec 1) (rv : BitVec _w) : BitVec _w :=
  if r = 1 then rv else d
/-- `reg.en.sync` and `reg.en.async` next state: `r ? rv : (en ? d : state)`. -/
@[sc_ops] def regNextEnRst (_w : Nat) (q d : BitVec _w) (e r : BitVec 1) (rv : BitVec _w) : BitVec _w :=
  if r = 1 then rv else if e = 1 then d else q
/-- `reg.en.sync_en` next state: `en ? (r ? rv : d) : state`. -/
@[sc_ops] def regNextEnRstEn (_w : Nat) (q d : BitVec _w) (e r : BitVec 1) (rv : BitVec _w) : BitVec _w :=
  if e = 1 then (if r = 1 then rv else d) else q
/-- The output of a `reg` with `rst async`: `r ? rv : state`. -/
@[sc_ops] def regAsyncOut (_w : Nat) (q : BitVec _w) (r : BitVec 1) (rv : BitVec _w) : BitVec _w :=
  if r = 1 then rv else q
/-- `latch`: the output, and the next state, is `en ? d : state`. -/
@[sc_ops] def latch (_w : Nat) (q : BitVec _w) (e : BitVec 1) (d : BitVec _w) : BitVec _w :=
  if e = 1 then d else q

end ScWord
