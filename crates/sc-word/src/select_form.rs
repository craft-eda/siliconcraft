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
