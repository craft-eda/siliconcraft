//! The names of the registers that the pairing by name left unmatched.
//!
//! The counts `register-unmatched-gold` and `register-unmatched-impl` say how many bits found
//! no partner; this report says which. Names are grouped by stem (the name without its bit
//! indices), so a register of 64 bits is one row with a count and a few full examples. For
//! each unmatched flop stem the report also lists the unmatched gold stems of the same
//! instance path, so a difference in the index form (`x_reg[63]` against `x[1][31]`) can be read
//! next to it.
//!
//! The report is the text of `equiv/register-unmatched.txt`. It is bounded: at most
//! [`MAX_STEMS`] stem rows per side (the largest first), [`MAX_EXAMPLES`] examples per stem and
//! [`MAX_NEAR`] nearby gold stems per flop stem, so at most
//! `MAX_STEMS * (MAX_NEAR + 2) + 6` lines whatever the design: the two header lines, the two
//! totals and the two cut lines, a row and its near rows per flop stem, a row per gold stem. Collecting costs one map
//! update per unmatched bit; the memory is one entry per unmatched stem. The order is by count,
//! then by name: no hash order.
//!
//! The instance path of a stem is the stem parsed as a [`HierPath`] with the separator `.`, less
//! its last segment; a dotted struct field reads as an instance, as in [`crate::regpair`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_core::hier_name::{Form, HierPath};

/// Stem rows shown per side.
pub const MAX_STEMS: usize = 200;
/// Full names shown per stem.
pub const MAX_EXAMPLES: usize = 4;
/// Nearby gold stems shown per flop stem.
pub const MAX_NEAR: usize = 8;

/// The unmatched bits of one stem.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
struct Group {
    count: usize,
    /// The smallest [`MAX_EXAMPLES`] names, sorted.
    examples: Vec<String>,
}

impl Group {
    fn add(&mut self, name: String) {
        self.count += 1;
        if (self.examples.len() < MAX_EXAMPLES || name < self.examples[MAX_EXAMPLES - 1])
            && let Err(at) = self.examples.binary_search(&name)
        {
            self.examples.insert(at, name);
            self.examples.truncate(MAX_EXAMPLES);
        }
    }
}

/// The unmatched register bits of both sides, by stem.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Unmatched {
    gold: BTreeMap<String, Group>,
    flops: BTreeMap<String, Group>,
}

impl Unmatched {
    /// Records an unmatched gold bit `name` of the stem `stem`.
    pub(crate) fn add_gold(&mut self, stem: &str, name: String) {
        self.gold.entry(stem.to_owned()).or_default().add(name);
    }

    /// Records an unmatched flop `name` of the stem `stem`.
    pub(crate) fn add_impl(&mut self, stem: &str, name: String) {
        self.flops.entry(stem.to_owned()).or_default().add(name);
    }

    /// The report text.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::from("register-unmatched 1\n");
        let _ = writeln!(
            out,
            "limits\tstems={MAX_STEMS}\texamples={MAX_EXAMPLES}\tnear={MAX_NEAR}"
        );
        let gold = ranked(&self.gold);
        let flops = ranked(&self.flops);
        // Gold stems by instance path, in stem order.
        let mut by_path: BTreeMap<HierPath, Vec<(&str, usize)>> = BTreeMap::new();
        for (stem, g) in &self.gold {
            by_path
                .entry(instance_of(stem))
                .or_default()
                .push((stem, g.count));
        }
        side(&mut out, "impl", &self.flops, &flops, |out, stem| {
            let near = by_path
                .get(&instance_of(stem))
                .map_or(&[][..], Vec::as_slice);
            for (g, n) in near.iter().take(MAX_NEAR) {
                let _ = writeln!(out, "near\t{stem}\t{g}\t{n}");
            }
        });
        side(&mut out, "gold", &self.gold, &gold, |_, _| {});
        out
    }
}

/// The stems of `m`, the largest first, then by name.
fn ranked(m: &BTreeMap<String, Group>) -> Vec<&str> {
    let mut v: Vec<&str> = m.keys().map(String::as_str).collect();
    v.sort_by(|a, b| m[*b].count.cmp(&m[*a].count).then_with(|| a.cmp(b)));
    v
}

/// The instance path of a stem: the stem read as a [`HierPath`] (separator `.`) without its
/// last segment; the root when the stem has one segment or is not a path (an empty segment).
/// `hier_name` has no escape syntax, so a `.` inside an escaped identifier splits there, on
/// both sides alike.
fn instance_of(stem: &str) -> HierPath {
    HierPath::parse(Form::Sdc('.'), stem)
        .ok()
        .and_then(|p| p.split_leaf().map(|(scope, _)| scope))
        .unwrap_or_else(HierPath::root)
}

/// One side: the totals, then up to [`MAX_STEMS`] stem rows, each followed by `after`.
fn side(
    out: &mut String,
    tag: &str,
    m: &BTreeMap<String, Group>,
    ranked: &[&str],
    mut after: impl FnMut(&mut String, &str),
) {
    let bits: usize = m.values().map(|g| g.count).sum();
    let _ = writeln!(out, "{tag}-total\t{bits}\t{}", m.len());
    for stem in ranked.iter().take(MAX_STEMS) {
        let g = &m[*stem];
        let _ = write!(out, "{tag}\t{stem}\t{}", g.count);
        for e in &g.examples {
            let _ = write!(out, "\t{e}");
        }
        out.push('\n');
        after(out, stem);
    }
    if ranked.len() > MAX_STEMS {
        let _ = writeln!(out, "{tag}-cut\t{}", ranked.len() - MAX_STEMS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_stem_with_near_gold_stems() {
        let mut u = Unmatched::default();
        for i in [2, 0, 1] {
            u.add_impl("u0.x_reg", format!("u0.x_reg[{i}]"));
        }
        u.add_gold("u0.x", "u0.x[1][0]".to_owned());
        u.add_gold("u0.x", "u0.x[0][0]".to_owned());
        u.add_gold("u1.y", "u1.y[0]".to_owned());
        assert_eq!(
            u.render(),
            "register-unmatched 1\n\
             limits\tstems=200\texamples=4\tnear=8\n\
             impl-total\t3\t1\n\
             impl\tu0.x_reg\t3\tu0.x_reg[0]\tu0.x_reg[1]\tu0.x_reg[2]\n\
             near\tu0.x_reg\tu0.x\t2\n\
             gold-total\t3\t2\n\
             gold\tu0.x\t2\tu0.x[0][0]\tu0.x[1][0]\n\
             gold\tu1.y\t1\tu1.y[0]\n"
        );
    }

    #[test]
    fn the_instance_path_is_the_stem_less_its_last_segment() {
        let path = |s: &str| instance_of(s).as_flat().to_owned();
        assert_eq!(path("u0.u1.x_reg"), "u0/u1");
        assert_eq!(path("x_reg"), "");
        // Not a path (an empty segment): the root, as for a bare name.
        assert_eq!(path("u0..x"), "");
        assert_eq!(path(""), "");
        // The same instance gives the same key whatever the leaf.
        assert_eq!(path("top.g[1].x"), path("top.g[1].y_reg"));
    }

    #[test]
    fn the_bound_is_the_true_line_count() {
        let mut u = Unmatched::default();
        for s in 0..MAX_STEMS + 5 {
            u.add_impl(&format!("u.s{s:04}"), format!("u.s{s:04}[0]"));
            for g in 0..MAX_NEAR + 3 {
                u.add_gold(&format!("u.g{s:04}_{g}"), format!("u.g{s:04}_{g}[0]"));
            }
        }
        let lines = u.render().lines().count();
        assert!(lines <= MAX_STEMS * (MAX_NEAR + 2) + 6, "{lines}");
        assert_eq!(MAX_STEMS * (MAX_NEAR + 2) + 6, 2006);
    }

    #[test]
    fn is_bounded() {
        let mut u = Unmatched::default();
        for s in 0..MAX_STEMS + 5 {
            for i in 0..MAX_EXAMPLES + 3 {
                u.add_impl(&format!("s{s:04}"), format!("s{s:04}[{i}]"));
            }
        }
        let t = u.render();
        assert!(t.contains("impl-cut\t5\n"), "{t}");
        assert_eq!(
            t.lines().filter(|l| l.starts_with("impl\t")).count(),
            MAX_STEMS
        );
        let row = t.lines().find(|l| l.starts_with("impl\ts0000")).unwrap();
        assert_eq!(row.split('\t').count(), 3 + MAX_EXAMPLES);
    }
}
