//! The names of registers: the one rule that turns a register of the Bit IR into the name of its
//! flop, latch or clock gate and back, and that reads the name of a flop instance or of a net bit
//! as a stem with indices.
//!
//! Synthesis writes a flop, latch or clock gate called `name` in the Bit IR as `name` with `_reg`
//! after its base and before its trailing selectors ([`make`]): `q` is `q_reg`, `q[5]` is
//! `q_reg[5]`, `mem[3][5]` is `mem_reg[3][5]` and `g[1].c[3]` is `g[1].c_reg[3]`. A name that
//! clashes with another gets `_` after `_reg` and before its trailing selectors ([`clash`]) and
//! [`element`] undoes both (the instance clash forms `q_reg_` and `q_reg_[5]`, `_` after `_reg`).
//! Instance paths are built by [`crate::hier_name`]; the last segment is the one this module reads.
//!
//! A name read from a file has more forms, and all of them are read the same way
//! ([`split`], [`keys`]):
//!
//! - Backslash quotes are removed on both sides, so `a\.b` and `a.b` and `a\[3\]` and `a[3]`
//!   read the same ([`unescape`]).
//! - A bus bit, an array element and a generate scope are trailing integer indices
//!   (`rf_reg[5][7]`, `g_rf_flops[10].rf_reg_q_reg[0]`); an index inside a dotted scope
//!   (`g_rf_flops[10].`) belongs to the stem.
//! - The stem of a flop is tried as it stands, then without `_reg`, then without `_reg` and one
//!   more `_` ([`keys`]: the name of a Bit IR register `q_` that clashes, `q__reg`). The instance
//!   clash forms `q_reg_` and `q_reg_[5]` are read by [`element`] only; [`is_instance`], [`is_flop_path`] and
//!   [`keys`] do not read them, so such a flop is no pair (a count in the replay, a candidate
//!   less in the equivalence pairing).
//!
//! The rule is a hint. Whoever pairs names with it treats a pair as a candidate and checks it:
//! the equivalence check drops a wrong pair by simulation or induction, and a replay takes a
//! missing pair as a count. A name that more than one bit claims gives no pair.

use std::fmt::Write as _;

/// A bit name split into the dotted path with the register stem, and the bit indices.
pub type Key = (String, Vec<i64>);

/// The instance name of a flop, latch or clock gate called `name` in the Bit IR: the name with
/// `_reg` after it with its trailing selectors cut off, then the selectors again.
///
/// `q` is `q_reg`, `q[5]` is `q_reg[5]`, `mem[3][5]` is `mem_reg[3][5]` and `g[1].c[3]` is
/// `g[1].c_reg[3]`. A bracket quoted with a backslash is no selector.
#[must_use]
pub fn make(name: &str) -> String {
    let (base, selectors) = split_selectors(name);
    format!("{base}_reg{selectors}")
}

/// `inst` with one clash underscore inserted after its base and before its trailing selectors:
/// `q_reg` becomes `q_reg_`, `q_reg[5]` becomes `q_reg_[5]`, and `g[1].c_reg[3]` becomes
/// `g[1].c_reg_[3]`.
#[must_use]
pub fn clash(inst: &str) -> String {
    let (base, selectors) = split_selectors(inst);
    format!("{base}_{selectors}")
}

/// The name without its trailing selectors, and the selectors. A bracket quoted with a backslash
/// is no selector, and the content of a selector is not read.
#[must_use]
pub fn split_selectors(name: &str) -> (&str, &str) {
    let bytes = name.as_bytes();
    let quoted = |i: usize| bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 1;
    let mut end = name.len();
    loop {
        if end == 0 || bytes[end - 1] != b']' || quoted(end - 1) {
            break;
        }
        let Some(open) = (0..end - 1).rev().find(|&i| bytes[i] == b'[' && !quoted(i)) else {
            break;
        };
        end = open;
    }
    name.split_at(end)
}

/// The element name of a flop, latch or clock gate instance written by [`make`]: `_reg` and the
/// `_` after it are cut from the name before its trailing selectors. `None` for any other name.
#[must_use]
pub fn element(inst: &str) -> Option<String> {
    let (base, selectors) = split_selectors(inst);
    let core = base.trim_end_matches('_').strip_suffix("_reg")?;
    (!core.is_empty()).then(|| format!("{core}{selectors}"))
}

/// Whether the last segment `name` of an instance path has the form `<register>_reg` followed by
/// integer indices only (`rdata_q_reg[0]`, `m_reg[2][7]`, an escaped `\x_reg`). The clash name
/// `q_reg_` is no such form.
#[must_use]
pub fn is_instance(name: &str) -> bool {
    let name = name.strip_prefix('\\').unwrap_or(name);
    let (stem, rest) = name.split_once('[').map_or((name, ""), |(a, b)| (a, b));
    let indices_only = rest.is_empty()
        || format!("[{rest}").split_inclusive(']').all(|s| {
            s.starts_with('[')
                && s.ends_with(']')
                && s[1..s.len() - 1].bytes().all(|b| b.is_ascii_digit())
                && s.len() > 2
        });
    stem.ends_with("_reg") && stem.len() > 4 && indices_only
}

/// Whether the flat instance path `path` (`/` between instances, see [`crate::hier_name`]) names
/// a flop of the form `<register>_reg` with integer indices: its last segment after the scopes
/// of generate blocks inside it (`g_rf_flops[10].rf_reg_q_reg[0]`), tested with [`is_instance`].
/// A bracket before a dot belongs to the scope, so `g[1].c_reg[3]` is one.
#[must_use]
pub fn is_flop_path(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or(path);
    let mut depth = 0u32;
    let mut cut = 0;
    for (i, c) in last.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '.' if depth == 0 => cut = i + 1,
            _ => {}
        }
    }
    is_instance(&last[cut..])
}

/// Removes the backslash quotes: `a\[3\]` and `a[3]` read the same.
#[must_use]
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(n) => out.push(n),
                None => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The stem and the trailing integer indices of a name as it stands (no quote is removed): the
/// indices in order, outermost first. `None` when a trailing selector is not one integer.
#[must_use]
pub fn indices(name: &str) -> Option<(&str, Vec<i64>)> {
    let mut rest = name;
    let mut idx = Vec::new();
    while let Some(head) = rest.strip_suffix(']') {
        let open = head.rfind('[')?;
        idx.push(head[open + 1..].parse::<i64>().ok()?);
        rest = &head[..open];
    }
    idx.reverse();
    Some((rest, idx))
}

/// The stem and the trailing indices of a name, quotes removed; `None` when a trailing selector
/// is not one integer index or no identifier is left (an empty stem, a stem that ends in `.`).
#[must_use]
pub fn split(name: &str) -> Option<Key> {
    let name = unescape(name);
    let (stem, idx) = indices(&name)?;
    if stem.is_empty() || stem.ends_with('.') {
        return None;
    }
    Some((stem.to_owned(), idx))
}

/// The text of a key: the stem and its indices.
#[must_use]
pub fn key_name((stem, idx): &Key) -> String {
    let mut s = stem.clone();
    for i in idx {
        let _ = write!(s, "[{i}]");
    }
    s
}

/// The keys a flop name may stand for, in the order they are tried: the name itself, without
/// `_reg`, and without `_reg` and one more `_` (the clash name).
pub fn keys((stem, idx): &Key) -> impl Iterator<Item = Key> + '_ {
    let reg = stem
        .strip_suffix("_reg")
        .filter(|r| !r.is_empty() && !r.ends_with('.'));
    let clash = reg
        .and_then(|r| r.strip_suffix('_'))
        .filter(|r| !r.is_empty() && !r.ends_with('.'));
    [Some(stem.as_str()), reg, clash]
        .into_iter()
        .flatten()
        .map(|s| (s.to_owned(), idx.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(stem: &str, idx: &[i64]) -> Key {
        (stem.to_owned(), idx.to_vec())
    }

    #[test]
    fn make_puts_reg_before_the_trailing_selectors() {
        for (name, inst) in [
            ("q", "q_reg"),
            ("q[5]", "q_reg[5]"),
            ("mem[3][5]", "mem_reg[3][5]"),
            ("g[1].c[3]", "g[1].c_reg[3]"),
            ("a\\[3\\]", "a\\[3\\]_reg"),
            (
                "g_rf_flops[10].rf_reg_q[0]",
                "g_rf_flops[10].rf_reg_q_reg[0]",
            ),
        ] {
            assert_eq!(make(name), inst, "{name}");
        }
    }

    #[test]
    fn clash_puts_underscore_after_reg_before_the_trailing_selectors() {
        for (name, clashed, twice) in [
            ("q", "q_reg_", "q_reg__"),
            ("q[5]", "q_reg_[5]", "q_reg__[5]"),
            ("mem[3][5]", "mem_reg_[3][5]", "mem_reg__[3][5]"),
            ("g[1].c[3]", "g[1].c_reg_[3]", "g[1].c_reg__[3]"),
            ("a\\[3\\]", "a\\[3\\]_reg_", "a\\[3\\]_reg__"),
            ("a\\[3\\][0]", "a\\[3\\]_reg_[0]", "a\\[3\\]_reg__[0]"),
            ("state_reg[0]", "state_reg_reg_[0]", "state_reg_reg__[0]"),
            ("q_", "q__reg_", "q__reg__"),
        ] {
            let one = clash(&make(name));
            assert_eq!(one, clashed, "{name}");
            assert_eq!(element(&one).as_deref(), Some(name), "{name}");
            let two = clash(&one);
            assert_eq!(two, twice, "{name}");
            assert_eq!(element(&two).as_deref(), Some(name), "{name}");
        }
    }

    #[test]
    fn element_undoes_make_and_the_clash_underscores() {
        for name in [
            "q",
            "q[5]",
            "mem[3][5]",
            "g[1].c[3]",
            "g[1].c",
            "q_reg",
            "a_",
            "a\\[3\\]",
        ] {
            assert_eq!(element(&make(name)).as_deref(), Some(name), "{name}");
        }
        for (inst, e) in [
            ("q_reg_", "q"),
            ("q_reg__", "q"),
            ("g[1].c_reg_[3]", "g[1].c[3]"),
        ] {
            assert_eq!(element(inst).as_deref(), Some(e), "{inst}");
        }
        for inst in ["q", "u_icg", "_reg", "_reg_", "g0", "reg", "q_reg[5]x"] {
            assert_eq!(element(inst), None, "{inst}");
        }
    }

    #[test]
    fn the_instance_form_has_reg_and_integer_indices_only() {
        for yes in ["rdata_q_reg[0]", "m_reg[2][7]", "st_reg", "\\x_reg"] {
            assert!(is_instance(yes), "{yes}");
        }
        // A scope with an index is part of the segment, so the whole segment fails.
        for no in [
            "g[1].c_reg[3]",
            "f0",
            "_reg",
            "q_reg_x",
            "q_reg[a]",
            "q_reg[]",
            "q_reg[1]x",
            "reg",
            "q_reg_",
        ] {
            assert!(!is_instance(no), "{no}");
        }
    }

    #[test]
    fn a_flop_path_ends_in_a_register_name_after_its_generate_scopes() {
        for yes in [
            "i_ibex/u/q_reg[3]",
            "gen_regfile_ff.register_file_i/g_rf_flops[10].rf_reg_q_reg[0]",
            "a/g[1].c_reg[3]",
            "a/g[1].h[2].c_reg",
            "st_reg",
        ] {
            assert!(is_flop_path(yes), "{yes}");
        }
        for no in [
            "a/g_rf_flops[10]",
            "a/u_icg",
            "a/g[1].c",
            "a/q_reg_",
            "a/hold12",
            "a/",
        ] {
            assert!(!is_flop_path(no), "{no}");
        }
    }

    #[test]
    fn a_name_of_the_routed_netlist_splits_into_stem_and_bits() {
        // Forms of the flops of the routed Ibex: a bus bit, a bit of an unpacked element inside a
        // generate scope, a scalar, an escaped name.
        assert_eq!(
            split("i_ibex/cs/mcycle_counter_i/counter_q_reg[63]"),
            Some(key("i_ibex/cs/mcycle_counter_i/counter_q_reg", &[63]))
        );
        assert_eq!(
            split("gen_regfile_ff.register_file_i/g_rf_flops[10].rf_reg_q_reg[0]"),
            Some(key(
                "gen_regfile_ff.register_file_i/g_rf_flops[10].rf_reg_q_reg",
                &[0]
            ))
        );
        assert_eq!(
            split("id_stage_i/imd_val_q_reg[0][33]"),
            Some(key("id_stage_i/imd_val_q_reg", &[0, 33]))
        );
        assert_eq!(
            split("id_stage_i/id_fsm_q_reg"),
            Some(key("id_stage_i/id_fsm_q_reg", &[]))
        );
        assert_eq!(split("a\\[3\\]"), Some(key("a", &[3])));
        assert_eq!(split("a\\.b[2]"), Some(key("a.b", &[2])));
    }

    #[test]
    fn a_name_without_an_identifier_or_with_a_non_integer_selector_is_unreadable() {
        for bad in ["", "[3]", "a.[3]", "a[x]", "a[]", "a[1:0]", "a."] {
            assert_eq!(split(bad), None, "{bad}");
        }
    }

    #[test]
    fn keys_are_the_name_without_reg_and_without_the_clash_underscore() {
        // The clash name of a register `q_` is `q__reg`.
        let k = key("u.q__reg", &[3]);
        let all: Vec<Key> = keys(&k).collect();
        assert_eq!(
            all,
            vec![key("u.q__reg", &[3]), key("u.q_", &[3]), key("u.q", &[3])]
        );
        let k = key("u.q_reg", &[]);
        assert_eq!(
            keys(&k).collect::<Vec<_>>(),
            vec![key("u.q_reg", &[]), key("u.q", &[])]
        );
        // Nothing is left of the stem: no key without `_reg`.
        let k = key("u._reg", &[]);
        assert_eq!(keys(&k).collect::<Vec<_>>(), vec![key("u._reg", &[])]);
        let k = key("q", &[1]);
        assert_eq!(keys(&k).collect::<Vec<_>>(), vec![key("q", &[1])]);
    }

    #[test]
    fn keys_of_the_bits_that_exist_are_the_names_split_from_the_netlist() {
        // `mtvec` bits 7:0 have no flop, 8 to 31 have one: the rule reads the names that exist
        // and invents none.
        let have: Vec<Key> = (8..32)
            .map(|b| split(&format!("u_mtvec_csr/rdata_q_reg[{b}]")).unwrap())
            .collect();
        assert_eq!(have.len(), 24);
        assert!(have.iter().all(|(s, _)| s == "u_mtvec_csr/rdata_q_reg"));
        assert_eq!(have[0].1, vec![8]);
        assert_eq!(key_name(&have[23]), "u_mtvec_csr/rdata_q_reg[31]");
    }

    #[test]
    fn indices_read_the_trailing_integers_and_nothing_else() {
        assert_eq!(indices("m_reg[2][7]"), Some(("m_reg", vec![2, 7])));
        assert_eq!(indices("q"), Some(("q", vec![])));
        // Negative and signed integers parse as integers.
        assert_eq!(indices("q[-1]"), Some(("q", vec![-1])));
        // A selector that is no integer, or an empty one.
        assert_eq!(indices("q[x]"), None);
        assert_eq!(indices("q[1:0]"), None);
        assert_eq!(indices("q[]"), None);
        // A `]` with no `[` is no selector (`bench sec` counted such a name as unpaired).
        assert_eq!(indices("x_reg]"), None);
        // An escaped bracket is not read: the quote stays in the text, so the selector is unread.
        assert_eq!(indices("a\\[3\\]"), None);
    }
}
