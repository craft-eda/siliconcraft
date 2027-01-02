//! Candidate pairs between gold register bits and netlist flops, by name.
//!
//! The name of a netlist flop is its instance path when the instance has the form
//! `<register>_reg[<bit>]`, else the declared name of the net bit that its output drives (the
//! model reads both from the netlist, see `flop_net_names` in `craft-model`), such as
//! `u0.q[3]`; synthesis names the flop itself `<register>_reg[<bit>]` (a
//! scalar `<register>_reg`, an array element `m_reg[e][i]`), the rule of `craft_core::reg_name`
//! that synthesis, the netlist reader and `bench sec` share (the name is only a hint here, see
//! below). Both are read: the name without `_reg`, then, for the clash name `foo__reg` of a
//! register `foo_`, without the `_` too, and the name as it stands. When the design has a register for
//! more than one of these, most flops with one reading say which comes first, and a flop takes the first that
//! no other flop needs (`one_reading`). A scalar flop name that matches no gold bit pairs with
//! `<name>[0]` when that is the only gold bit of `<name>` (a register one bit wide, declared as
//! a vector, which synthesis names as a scalar). Gold names are the declared bit names of the mapping
//! (`u0.q[3]`, `rf[5][7]`, `st.f[2]`); a struct field is a dotted piece like an instance, so
//! both sides compare the whole dotted path with the indices after it. A gold bit of a register
//! of a packed struct type also pairs by the name of its bit in the packed vector
//! (`NameTable::flat`: `s_q[6]` for `s_q[31:0].cause[6]`), which is how synthesis names its
//! flops (`s_q_reg[6]`). Backslash quotes are removed on both sides, so `a\.b` and `a.b` read
//! the same.
//!
//! The name is a hint: a wrong pair gives a claim that does not hold, a missing pair is left to the
//! record and the samples, and neither proves a wrong netlist. A name that more
//! than one bit claims on either side gives no pair, never a guess. One hash lookup per entry:
//! `O(bits)` expected, no pass over pairs of names.

use std::collections::{BTreeMap, HashMap};

use craft_core::reg_name::{Key, keys as flop_keys, split};
use craft_model_aig::{Aig, LatchId, NameTable, Side};

use crate::candidate::Candidate;
use crate::names::label_name;

/// The keys of a gold bit: its declared name, then its name in the table, then the name of the bit in the
/// packed vector of its register when it has one.
///
/// The declared name is the label of the latch. It is not the name in the table for a register of one bit
/// in a module of its own, which the table calls by the net that it drives, as a flop of a library: in the
/// RTL such a module is a flop of the source, and synthesis names its flop by the declared name. The label of
/// a bit of a wider register ends in the range and the position, which is no key.
///
/// The bit in the packed vector is `NameTable::flat` (a register of a packed struct type or of two
/// or more packed ranges (`mem_q[1][381]` is `mem_q[822]`),
/// whose flops synthesis names by vector bit: `s_q_reg[6]` for `s_q[31:0].cause[6]`).
pub(crate) fn gold_keys(aig: &Aig, names: &NameTable, id: LatchId, name: &str) -> Vec<Key> {
    let label = aig.latch(id).and_then(|l| split(&label_name(&l.name)));
    let mut keys: Vec<Key> = Vec::new();
    for k in [label, split(name), names.flat(id).and_then(split)] {
        keys.extend(k.filter(|k| !keys.contains(k)));
    }
    keys
}

/// The pairs of gold register bits and netlist flops by name.
///
/// `inverted` says, for an impl latch, whether it stores the complement of the register bit
/// (`Some(true)`: a flop that holds the inverted value), the plain value (`Some(false)`), or
/// is not known (`None`: both `Equal` and `Inverse` are proposed). The order is the creation order of the gold latches, `Equal` before `Inverse`.
#[must_use]
pub fn register_pairs(
    aig: &Aig,
    names: &NameTable,
    inverted: &dyn Fn(LatchId) -> Option<bool>,
) -> Vec<Candidate> {
    // key -> (count, first gold latch)
    let mut gold: HashMap<Key, (u32, LatchId)> = HashMap::new();
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        let keys = gold_keys(aig, names, id, name);
        for k in keys {
            gold.entry(k).or_insert((0, id)).0 += 1;
        }
    }
    // stem -> the number of gold bit keys under it.
    let mut stem_bits: HashMap<&str, usize> = HashMap::new();
    for (stem, _) in gold.keys() {
        *stem_bits.entry(stem.as_str()).or_default() += 1;
    }
    // The flops with the gold keys that they can stand for.
    let mut readings: Vec<(LatchId, Vec<Key>)> = Vec::new();
    // The flops with one reading only: those that have a register of their name, and those of the form `x_reg`.
    let [mut plain, mut of_form] = [0usize; 2];
    // The flops with a register of their name and another one, by position.
    let mut both: Vec<usize> = Vec::new();
    for (id, side, name) in names.iter() {
        if side != Side::Impl {
            continue;
        }
        let Some(split_name) = split(name) else {
            continue;
        };
        let mut own: Vec<Key> = flop_keys(&split_name)
            .filter(|k| gold.contains_key(k))
            .collect();
        // The name as it stands is the first key when it is one.
        match (own.first() == Some(&split_name), own.len()) {
            (true, 1) => plain += 1,
            (true, _) => both.push(readings.len()),
            (false, n) => of_form += n.min(1),
        }
        if own.is_empty() {
            // A scalar flop of a register that is one bit wide: the gold name is `name[0]`.
            own.extend(
                flop_keys(&split_name)
                    .filter(|(_, idx)| idx.is_empty())
                    .map(|(stem, _)| (stem, vec![0]))
                    .find(|k| gold.contains_key(k) && stem_bits.get(k.0.as_str()) == Some(&1)),
            );
        }
        readings.push((id, own));
    }
    // The others are read as most of these are: in a netlist of synthesis `x_reg` is a flop of `x`, and in the
    // Word IR the register `x_reg`.
    if of_form >= plain {
        for i in both {
            readings[i].1.rotate_left(1);
        }
    }
    // gold key -> (count, first impl latch); each flop resolves to one gold key or none.
    let mut flops: HashMap<Key, (u32, LatchId)> = HashMap::new();
    for (id, key) in one_reading(readings, &|k| gold[k].1) {
        flops.entry(key).or_insert((0, id)).0 += 1;
    }
    let mut out = Vec::new();
    let lit = |id: LatchId| aig.latch_lit(id);
    for (id, side, name) in names.iter() {
        if side != Side::Gold {
            continue;
        }
        let keys = gold_keys(aig, names, id, name);
        let Some((key, &(inn, impl_id))) = keys.iter().find_map(|k| flops.get(k).map(|f| (k, f)))
        else {
            continue;
        };
        let (gn, _) = gold[key];
        if gn != 1 || inn != 1 {
            continue;
        }
        let (Some(g), Some(i)) = (lit(id), lit(impl_id)) else {
            continue;
        };
        match inverted(impl_id) {
            Some(false) => out.push(Candidate::Equal(g, i)),
            Some(true) => out.push(Candidate::Inverse(g, i)),
            None => {
                out.push(Candidate::Equal(g, i));
                out.push(Candidate::Inverse(g, i));
            }
        }
    }
    out
}

/// Takes one of the gold keys of each flop, the first one that no other flop needs. A flop needs the bit of
/// its key (`bit`) when it has no other key: with the registers `x` and `x_reg` the flop `x_reg` is one of
/// `x`, unless there is a flop `x` too.
fn one_reading(
    mut flops: Vec<(LatchId, Vec<Key>)>,
    bit: &dyn Fn(&Key) -> LatchId,
) -> Vec<(LatchId, Key)> {
    // The flops with a choice, by gold bit.
    let mut choice: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, (_, keys)) in flops.iter().enumerate().filter(|f| f.1.1.len() > 1) {
        for k in keys {
            choice.entry(bit(k).index()).or_default().push(i);
        }
    }
    let mut sure: Vec<usize> = (0..flops.len())
        .filter(|i| flops[*i].1.len() == 1)
        .collect();
    while let Some(i) = sure.pop() {
        let taken = bit(&flops[i].1[0]);
        for other in choice.remove(&taken.index()).unwrap_or_default() {
            let keys = &mut flops[other].1;
            if other != i && keys.len() > 1 {
                keys.retain(|k| bit(k) != taken);
                if keys.len() == 1 {
                    sure.push(other);
                }
            }
        }
    }
    let first = |(id, keys): (LatchId, Vec<Key>)| Some((id, keys.into_iter().next()?));
    flops.into_iter().filter_map(first).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_model_aig::Init;

    struct D {
        aig: Aig,
        ids: Vec<LatchId>,
    }

    /// `n` latches that hold their reset value (latch `i` starts at `init[i]`).
    fn design(init: &[bool]) -> D {
        let mut b = Aig::builder();
        let ids: Vec<_> = init
            .iter()
            .enumerate()
            .map(|(i, &v)| b.latch(format!("l{i}"), if v { Init::One } else { Init::Zero }))
            .collect();
        for &id in &ids {
            let l = b.latch_lit(id);
            b.set_next(id, l);
        }
        b.bad("never", craft_model_aig::Lit::FALSE);
        D {
            aig: b.finish().unwrap_or_else(|e| panic!("{e}")),
            ids,
        }
    }

    fn table(d: &D, entries: &[(usize, Side, &str)]) -> NameTable {
        let mut t = NameTable::new();
        for &(i, s, n) in entries {
            t.insert(d.ids[i], s, n);
        }
        t
    }

    fn eq(d: &D, g: usize, i: usize) -> Candidate {
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        Candidate::Equal(l(g), l(i))
    }

    fn inv(d: &D, g: usize, i: usize) -> Candidate {
        let l = |k: usize| d.aig.latch_lit(d.ids[k]).unwrap_or_else(|| panic!("latch"));
        Candidate::Inverse(l(g), l(i))
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the type of the polarity argument"
    )]
    fn plain(_: LatchId) -> Option<bool> {
        Some(false)
    }

    use Side::{Gold as G, Impl as I};

    #[test]
    fn pairs_through_hierarchy() {
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "u0.q[3]"),
                (1, I, "u0.q_reg[3]"),
                (2, G, "u0.u1.q[0]"),
                (3, I, "u1.u1.q_reg[0]"),
                (4, I, "u0.u1.q_reg[0]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1), eq(&d, 2, 4)]);
    }

    /// A flop of the source that is a module of its own is in the table under the name of the net that it
    /// drives. Its declared name, the name of the latch, comes first: a flop of that name is its partner, also
    /// when another one has the name of the net.
    #[test]
    fn a_register_pairs_by_the_declared_name_of_its_latch() {
        let labels = [
            "imm/StallReg/q[0:0]",
            "imm/StallReg/q_reg[0]/IQ",
            "imm/StallQ_reg/IQ",
            "u/s_q[7:0][3]",
            "u/s_q_reg[3]/IQ",
        ];
        let mut b = Aig::builder();
        let ids: Vec<_> = labels.iter().map(|l| b.latch(*l, Init::Zero)).collect();
        for &id in &ids {
            let l = b.latch_lit(id);
            b.set_next(id, l);
        }
        let d = D {
            aig: b.finish().unwrap_or_else(|e| panic!("{e}")),
            ids,
        };
        let names = [
            (0, G, "imm.StallQ"),
            (2, I, "imm.StallQ_reg"),
            (3, G, "u.s_q[7:0].f"),
            (4, I, "u.s_q_reg[3]"),
        ];
        let mut t = table(&d, &names);
        // Without a flop of the declared name the name of the net pairs. A label with the range of a wider
        // register is no name of a bit.
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 2)]);
        t.insert(d.ids[1], I, "imm.StallReg.q_reg[0]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    /// A design can have the registers `x` and `x_reg`. The flop `x_reg` is one of `x`, also when `x_reg` has no
    /// flop because nothing reads it. A netlist that names its flops after the nets has a flop `x`.
    #[test]
    fn a_register_with_the_name_of_a_flop_takes_none_of_another_one() {
        let d = design(&[false; 4]);
        let all = |a: &str, b: &str| {
            let names = [(0, G, "u.x[2]"), (1, G, "u.x_reg[2]"), (2, I, a), (3, I, b)];
            register_pairs(&d.aig, &table(&d, &names), &plain)
        };
        let straight = vec![eq(&d, 0, 2), eq(&d, 1, 3)];
        assert_eq!(all("u.x_reg[2]", "u.x_reg_reg[2]"), straight);
        assert_eq!(all("u.x[2]", "u.x_reg[2]"), straight);
        assert_eq!(all("u.x_reg[2]", "u.other"), vec![eq(&d, 0, 2)]);
        let crossed = vec![eq(&d, 0, 3), eq(&d, 1, 2)];
        assert_eq!(all("u.x_reg_reg[2]", "u.x_reg[2]"), crossed);
        assert_eq!(all("u.x_reg[2]", "u.x[2]"), crossed);

        // A netlist of synthesis in which the flop of `x` has the name of its net: `x_reg` is not one of `x` then.
        let d8 = design(&[false; 8]);
        let names = [
            (0, G, "u.x[2]"),
            (1, G, "u.x_reg[2]"),
            (2, G, "u.y"),
            (3, G, "u.z"),
            (4, I, "u.x_reg[2]"),
            (5, I, "u.x[2]"),
            (6, I, "u.y_reg"),
            (7, I, "u.z_reg"),
        ];
        let r = register_pairs(&d8.aig, &table(&d8, &names), &plain);
        let own = [(0, 5), (1, 4), (2, 6), (3, 7)].map(|(g, i)| eq(&d8, g, i));
        assert_eq!(r, own);

        // The Word IR has the names as they stand.
        let d5 = design(&[false; 5]);
        let names = [
            (0, G, "u.x[2]"),
            (1, G, "u.x_reg[2]"),
            (2, G, "u.y"),
            (3, I, "u.x_reg[2]"),
            (4, I, "u.y"),
        ];
        let r = register_pairs(&d5.aig, &table(&d5, &names), &plain);
        assert_eq!(r, vec![eq(&d5, 1, 3), eq(&d5, 2, 4)]);

        // The bit of an array has the name of its place in the vector too, which is that of a flop of `x`.
        let names = [
            (0, G, "u.x[2]"),
            (1, G, "u.x_reg[0][2]"),
            (2, I, "u.x_reg[2]"),
            (3, I, "u.x_reg_reg[0][2]"),
        ];
        let mut t = table(&d, &names);
        t.insert_flat(d.ids[1], "u.x_reg[2]");
        assert_eq!(register_pairs(&d.aig, &t, &plain), straight);
    }

    #[test]
    fn scalar_and_vector_do_not_mix() {
        // `v` is two bits wide, so the scalar `v_reg` is neither bit.
        let d = design(&[false; 7]);
        let t = table(
            &d,
            &[
                (0, G, "en"),
                (1, I, "en_reg"),
                (2, G, "v[0]"),
                (3, I, "v_reg"),
                (4, G, "w"),
                (5, I, "w_reg[0]"),
                (6, G, "v[1]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn array_elements_pair_by_both_indices() {
        let d = design(&[false; 6]);
        let t = table(
            &d,
            &[
                (0, G, "rf[2][5]"),
                (1, I, "rf_reg[2][5]"),
                (2, G, "rf[5][2]"),
                (3, I, "rf_reg[2][5]"),
                (4, G, "m[1]"),
                (5, I, "m_reg[0][1]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        // rf[2][5] has two flops of one name: ambiguous. m[1] is a vector bit, not an element.
        assert_eq!(r, Vec::new());

        let t = table(
            &d,
            &[
                (0, G, "rf[2][5]"),
                (1, I, "rf_reg[2][5]"),
                (2, G, "rf[5][2]"),
                (3, I, "rf_reg[5][2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1), eq(&d, 2, 3)]);
    }

    #[test]
    fn struct_fields_are_dotted_pieces() {
        let d = design(&[false; 3]);
        let t = table(
            &d,
            &[
                (0, G, "u0.st.f[2]"),
                (1, I, "u0.st.f_reg[2]"),
                (2, I, "u0.st_f_reg[2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    /// A register of a packed struct type: gold names its bits by member
    /// (`dcsr_q[31:0].cause[6]`, the CSR `dcsr_q` of cv32e40p), synthesis names its flops by
    /// vector bit (`dcsr_q_reg[6]`). The flat name of the table pairs them; without it the bits
    /// stay unpaired.
    #[test]
    fn struct_registers_pair_by_their_vector_bit() {
        let d = design(&[false; 6]);
        let names = [
            (0, G, "cs.dcsr_q[31:0].cause[6]"),
            (1, I, "cs.dcsr_q_reg[6]"),
            (2, G, "cs.dcsr_q[31:0].step"),
            (3, I, "cs.dcsr_q_reg[2]"),
            (4, G, "cs.dcsr_q[31:0].prv[0]"),
            (5, I, "cs.dcsr_q_reg[0]"),
        ];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());

        for (k, flat) in [
            (0, "cs.dcsr_q[6]"),
            (2, "cs.dcsr_q[2]"),
            (4, "cs.dcsr_q[0]"),
        ] {
            t.insert_flat(d.ids[k], flat);
        }
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1), eq(&d, 2, 3), eq(&d, 4, 5)]);
    }

    /// A register of two packed ranges (`mem_q[7:0][440:0]`): gold names a bit by one index per
    /// range, synthesis by the flat vector bit (`mem_q_reg[822]`). The flat name pairs them; the
    /// leading unpacked indexes of `btb_q[3][1][33]` pair by the name itself.
    #[test]
    fn packed_range_registers_pair_by_their_flat_bit() {
        let d = design(&[false; 6]);
        let names = [
            (0, G, "u.mem_q[1][381]"),
            (1, I, "u.mem_q_reg[822]"),
            (2, G, "u.issue_q[0][7]"),
            (3, I, "u.issue_q_reg[7]"),
            (4, G, "btb_q[3][1][33]"),
            (5, I, "btb_q_reg[3][1][33]"),
        ];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 4, 5)]);

        t.insert_flat(d.ids[0], "u.mem_q[822]");
        t.insert_flat(d.ids[2], "u.issue_q[7]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1), eq(&d, 2, 3), eq(&d, 4, 5)]);
    }

    /// One element of an unpacked array is left (`out_q[1][63]`, flop `out_q_reg[63]`): the
    /// flat name pairs them. With both elements kept the flops keep their indexes and the two
    /// gold bits do not claim one name; two gold registers that claim `out_q[63]` and one flop
    /// of that name are ambiguous: no pair.
    #[test]
    fn one_element_of_an_unpacked_array_pairs_by_the_range_index() {
        let d = design(&[false; 2]);
        let names = [(0, G, "u.out_q[1][63]"), (1, I, "u.out_q_reg[63]")];
        let mut t = table(&d, &names);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
        t.insert_flat(d.ids[0], "u.out_q[63]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);

        // Both elements kept: the flops carry the element index and pair by name.
        let d = design(&[false; 4]);
        let mut t = table(
            &d,
            &[
                (0, G, "o[0][5]"),
                (1, G, "o[1][5]"),
                (2, I, "o_reg[0][5]"),
                (3, I, "o_reg[1][5]"),
            ],
        );
        t.insert_flat(d.ids[0], "o[5]");
        t.insert_flat(d.ids[1], "o[5]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 2), eq(&d, 1, 3)]);

        // Two elements claim `o[5]` and one flop `o_reg[5]` names it: ambiguous, no pair.
        let d = design(&[false; 3]);
        let mut t = table(
            &d,
            &[(0, G, "o[0][5]"), (1, G, "o[1][5]"), (2, I, "o_reg[5]")],
        );
        t.insert_flat(d.ids[0], "o[5]");
        t.insert_flat(d.ids[1], "o[5]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
    }

    /// A flat name that another gold bit holds as its own name is two claims on one key: no
    /// pair, never a guess.
    #[test]
    fn a_flat_name_that_clashes_is_ambiguous() {
        let d = design(&[false; 3]);
        let mut t = table(
            &d,
            &[(0, G, "s_q[1:0].a"), (1, G, "s_q[1]"), (2, I, "s_q_reg[1]")],
        );
        t.insert_flat(d.ids[0], "s_q[1]");
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
    }

    #[test]
    fn a_renamed_flop_gets_no_pair() {
        // The flop `q_r0` is another register: no pair.
        let d = design(&[false, true, true]);
        let t = table(&d, &[(0, G, "q[0]"), (1, I, "q_r0[0]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
        let t = table(&d, &[(0, G, "q[0]"), (2, I, "q_reg[0]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 2)]);
    }

    #[test]
    fn inverted_flop_carries_polarity() {
        let d = design(&[false, true]);
        let t = table(&d, &[(0, G, "q"), (1, I, "q_reg")]);
        let r = register_pairs(&d.aig, &t, &|_| Some(true));
        assert_eq!(r, vec![inv(&d, 0, 1)]);
        let r = register_pairs(&d.aig, &t, &|_| Some(false));
        assert_eq!(r, vec![eq(&d, 0, 1)]);
        // Unknown polarity: both are proposed.
        let r = register_pairs(&d.aig, &t, &|_| None);
        assert_eq!(r, vec![eq(&d, 0, 1), inv(&d, 0, 1)]);
    }

    #[test]
    fn ambiguous_names_give_no_pair() {
        let d = design(&[false; 7]);
        // Two flops claim `foo`: `foo_reg` and `foo__reg` (the clash name) with no gold `foo_`.
        let t = table(&d, &[(0, G, "foo"), (1, I, "foo_reg"), (2, I, "foo__reg")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
        // Two gold bits of one name.
        let t = table(&d, &[(0, G, "bar"), (1, G, "bar"), (2, I, "bar_reg")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
        // With both `foo` and `foo_` in gold, each flop takes its own register.
        let t = table(
            &d,
            &[
                (0, G, "foo"),
                (1, G, "foo_"),
                (2, I, "foo_reg"),
                (3, I, "foo__reg"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 2), eq(&d, 1, 3)]);
    }

    #[test]
    fn one_bit_vector_pairs_with_a_scalar_flop() {
        // `st[0]` is the only bit of `st`: the scalar flop `st_reg` is that bit. `w` has two
        // bits, so the scalar `w_reg` names neither.
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "u0.st[0]"),
                (1, I, "u0.st_reg"),
                (2, G, "u0.w[0]"),
                (3, G, "u0.w[1]"),
                (4, I, "u0.w_reg"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn clash_name_falls_back_without_underscore() {
        let d = design(&[false; 2]);
        let t = table(&d, &[(0, G, "u0.foo[1]"), (1, I, "u0.foo__reg[1]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn escaped_netlist_names_read_like_plain_ones() {
        let d = design(&[false; 2]);
        let t = table(&d, &[(0, G, "u0.q[3]"), (1, I, "u0.q_reg\\[3\\]")]);
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1)]);
    }

    #[test]
    fn unreadable_names_give_no_pair() {
        let d = design(&[false; 5]);
        let t = table(
            &d,
            &[
                (0, G, "q[7:0]"),
                (1, G, "u0."),
                (2, I, "_reg[1]"),
                (3, I, "q_reg[x]"),
                (4, I, "clkgate"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, Vec::new());
    }

    #[test]
    fn net_names_pair_as_they_stand_and_through_escapes() {
        let d = design(&[false; 4]);
        let t = table(
            &d,
            &[
                (0, G, "u_core.csr.mtvec[8]"),
                (1, I, "u_core\\.csr\\.mtvec[8]"),
                (2, G, "u_core.fetch_q[2]"),
                (3, I, "u_core.fetch_q[2]"),
            ],
        );
        let r = register_pairs(&d.aig, &t, &plain);
        assert_eq!(r, vec![eq(&d, 0, 1), eq(&d, 2, 3)]);
    }
}
