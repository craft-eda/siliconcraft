//! The one name of a copy of a module: "copy `k` of module `m`" is `<m>_<k>`.
//!
//! The stage `uniquify` (a copy of a module), the flatten that groups scopes (a module for each
//! group of scopes of different content) and the frontend (a module for each parameter set of a
//! definition) all name their modules here. The name tells a reader nothing: what a module is a
//! copy or a set of is stored as a link in the hierarchy record (`HierRecord::origins`, written
//! only by `uniquify`; `parameter_sets`, written by the frontend), never read back from the
//! spelling. The grouping flatten makes modules of different content and writes no link.

use std::collections::{BTreeMap, BTreeSet};

/// The name of copy `k` of `module`: `<module>_<k>`.
#[must_use]
pub fn copy_name(module: &str, k: u32) -> String {
    format!("{module}_{k}")
}

/// The first copy name of `module` from the cursor `next` on (it starts at 1) that `taken`
/// does not refuse. The cursor is left after the name given, so a caller that makes many copies
/// of one module searches each name once.
pub fn fresh_copy_name(module: &str, next: &mut u32, taken: impl Fn(&str) -> bool) -> String {
    loop {
        let name = copy_name(module, (*next).max(1));
        *next = (*next).max(1).saturating_add(1);
        if !taken(&name) {
            return name;
        }
    }
}

/// `names` with a name of its own for each: the first of several equal ones has it, and the
/// others are copies of it. A copy has neither one of `names` nor one that `is_taken` refuses.
pub fn distinct_names(names: &[&str], is_taken: impl Fn(&str) -> bool) -> Vec<String> {
    let bases: BTreeSet<&str> = names.iter().copied().collect();
    let mut copies: BTreeSet<String> = BTreeSet::new();
    let mut cursor: BTreeMap<&str, u32> = BTreeMap::new();
    let mut out = Vec::with_capacity(names.len());
    for &base in names {
        out.push(match cursor.get_mut(base) {
            None => {
                cursor.insert(base, 1);
                base.to_owned()
            }
            Some(next) => {
                let name = fresh_copy_name(base, next, |n| {
                    bases.contains(n) || copies.contains(n) || is_taken(n)
                });
                copies.insert(name.clone());
                name
            }
        });
    }
    out
}

/// The names of the modules that a frontend makes, and `(module, first)` for each that is not the
/// first of its definition, sorted. A module is given by what tells its definition from the others
/// and by the name of that definition. The names are those of [`distinct_names`].
pub fn module_names<K: Ord>(
    modules: &[(K, &str)],
    is_taken: impl Fn(&str) -> bool,
) -> (Vec<String>, Vec<(String, String)>) {
    let bases: Vec<&str> = modules.iter().map(|(_, base)| *base).collect();
    let names = distinct_names(&bases, is_taken);
    let mut first: BTreeMap<&K, usize> = BTreeMap::new();
    let mut links = Vec::new();
    for (i, (definition, _)) in modules.iter().enumerate() {
        let first = *first.entry(definition).or_insert(i);
        if first != i {
            links.push((names[i].clone(), names[first].clone()));
        }
    }
    links.sort();
    (names, links)
}

#[cfg(test)]
mod tests {
    use super::{copy_name, fresh_copy_name, module_names};

    #[test]
    fn a_module_is_named_like_its_definition_or_is_a_copy_of_it() {
        // `x.m` and `y.m` are two definitions of one name, and `m_1` is one of its own.
        let modules = [
            ("x.m", "m"),
            ("y.m", "m"),
            ("x.m_1", "m_1"),
            ("x.m", "m"),
            ("y.m", "m"),
        ];
        let (names, links) = module_names(&modules, |n| n == "m_3");
        assert_eq!(names, ["m", "m_2", "m_1", "m_4", "m_5"]);
        let link = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(links, [link("m_4", "m"), link("m_5", "m_2")]);
    }

    #[test]
    fn a_copy_is_the_module_and_its_number() {
        assert_eq!(copy_name("stage", 1), "stage_1");
        assert_eq!(copy_name("stage_1", 2), "stage_1_2");
    }

    #[test]
    fn the_cursor_skips_taken_names_and_moves_on() {
        let mut next = 1;
        let taken = |n: &str| n == "m_1" || n == "m_3";
        assert_eq!(fresh_copy_name("m", &mut next, taken), "m_2");
        assert_eq!(next, 3);
        assert_eq!(fresh_copy_name("m", &mut next, taken), "m_4");
        assert_eq!(next, 5);
    }
}
