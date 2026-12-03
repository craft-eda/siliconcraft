//! The choice between the two forms of a select over `n` entries: the decoded form (an AND-OR
//! over the hits of a decode) or the tree of `mux` ops. The count of AND nodes of each, the rule
//! of the lowering of the frontend and of the pass `expand_array_get`.

/// The nodes of the decode of `k` distinct positions of `l` bits that the lowering builds: the
/// position is compared with each constant as a balanced AND of its bits (the list cut in the
/// middle, the first half the smaller), so terms over the low half of the bits are shared by
/// all that have them. A literal costs nothing.
#[must_use]
pub fn decode_nodes(l: u32, k: u64) -> u64 {
    if l <= 1 {
        return 0;
    }
    let a = l / 2;
    let b = l - a;
    decode_nodes(a, k.min(1u64 << a)) + decode_nodes(b, k.div_ceil(1u64 << a)) + k
}

/// Whether the decoded form of `n` entries of `w` bits has fewer AND nodes than the tree of
/// `mux` ops. A `mux` is three ANDs, so the tree costs `3 (n - 1)` a bit. The decoded form costs
/// `n` ANDs of the hits with the entries and `n - 1` ORs a bit, `2n - 1`, plus the decode once
/// for all bits, [`decode_nodes`]. It is smaller when `w (n - 2) > decode_nodes`. The tree is
/// an upper bound for a count that is no power of two, and the folding of constant entries
/// (a table) is not counted for either form.
#[must_use]
pub fn decoded_is_smaller(n: u64, w: u32) -> bool {
    let l = 64 - n.saturating_sub(1).leading_zeros();
    n >= 3 && u64::from(w) * (n - 2) > decode_nodes(l, n)
}

/// The most bits of the value below the affine form of a computed start that a tree of selects
/// reads. A tree has one leaf for each value of those bits, so this bounds the work of one op; it
/// is no quality threshold.
pub const TREE_BITS: u32 = 16;

/// Whether the tree of a select of `n` bits over a start that is an affine form of `xw` bits is
/// smaller than the shift of the padded value of `pw` bits. The tree has one leaf of `n` bits for
/// each of the `2^xw` values of the form; the shift is a barrel shifter of `pw` bits by
/// `bit_len(pw)` stages. The tree wins when `2^xw * n < pw * bit_len(pw)`: `v[8*i +: 8]` of a
/// 256-bit `v` with a 5-bit `i` is a tree of 31 selects of 8 bits, not a shift of 263 bits by 9.
/// `xw` above [`TREE_BITS`] is never a tree. This is the one definition: the frontend (a select of
/// single bits) and the pass `expand_shiftx` call it.
#[must_use]
pub fn tree_is_smaller(xw: u32, n: u32, pw: u32) -> bool {
    if xw > TREE_BITS {
        return false;
    }
    let stages = u64::from((32 - pw.leading_zeros()).max(1));
    (1u64 << xw) * u64::from(n) < u64::from(pw) * stages
}
