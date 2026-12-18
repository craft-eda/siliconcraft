//! The one name of a copy of a module: "copy `k` of module `m`" is `<m>_<k>`.
//!
//! The stage `uniquify` (a copy of a module), the flatten that groups scopes (a module for each
//! group of scopes of different content) and the frontend (a module for each parameter set of a
//! definition) all name their modules here. The name tells a reader nothing: what a module is a
//! copy or a set of is stored as a link in the hierarchy record (`HierRecord::origins`, written
//! only by `uniquify`; `parameter_sets`, written by the frontend), never read back from the
//! spelling. The grouping flatten makes modules of different content and writes no link.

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

#[cfg(test)]
mod tests {
    use super::{copy_name, fresh_copy_name};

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
