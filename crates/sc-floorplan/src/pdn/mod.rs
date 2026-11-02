//! The power grid: supply nets, a plan of patterns and strategies, its execution, its check
//! and its removal.
//!
//! Each step reads a snapshot and returns what to change; the commands in `sc-app` apply it in
//! one transaction. The plan and the record of what each strategy built are the `pdn`
//! extension ([`data::PdnData`]).

pub mod build;
pub mod check;
pub mod data;
pub mod geom;
pub mod plan;
pub mod remove;
pub mod supply;

pub use data::{PDN, PdnData};

/// Whether `name` matches the pattern `pat`: `*` matches any run of characters, `?` one
/// character, every other character itself. At most the product of the lengths in steps, and
/// no allocation: it runs once per PG pin name.
///
/// The scan keeps the last `*` only: on a mismatch the `*` takes one more character of the
/// name. Taking more at an earlier `*` never helps once a later `*` matched, because the later
/// `*` can take the same characters.
#[must_use]
pub fn glob(pat: &str, name: &str) -> bool {
    let (mut p, mut n) = (pat, name);
    // The pattern after the last `*` and the name from where that `*` stops.
    let mut star: Option<(&str, &str)> = None;
    loop {
        let mut pc = p.chars();
        match pc.next() {
            Some('*') => {
                p = pc.as_str();
                star = Some((p, n));
                continue;
            }
            Some(c) => {
                let mut nc = n.chars();
                if nc.next().is_some_and(|x| c == '?' || c == x) {
                    p = pc.as_str();
                    n = nc.as_str();
                    continue;
                }
            }
            None if n.is_empty() => return true,
            None => {}
        }
        // A mismatch: the last `*` takes one more character, or there is no match.
        let Some((sp, sn)) = star else { return false };
        let mut nc = sn.chars();
        if nc.next().is_none() {
            return false;
        }
        star = Some((sp, nc.as_str()));
        p = sp;
        n = nc.as_str();
    }
}

/// The design, its library set and its top module, or the error of the missing one.
pub(crate) fn context(
    snap: &sc_db::Snapshot,
) -> Result<(&sc_db::Design, &sc_db::LibSet, sc_core::id::ModuleId), sc_api::diag::Diagnostic> {
    use sc_api::diag::Diagnostic;
    let d = &snap.design;
    let libs = d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(crate::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(crate::codes::NO_TOP, "the design has no top module"))?;
    Ok((d, libs, top))
}

/// The `pdn` extension of the design, if any.
#[must_use]
pub fn data_of(d: &sc_db::Design) -> Option<&PdnData> {
    d.ext::<PdnData>(&PDN)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod glob_tests {
    use super::glob;

    #[test]
    fn glob_matches() {
        assert!(glob("VPWR", "VPWR"));
        assert!(!glob("VPWR", "VPWR1"));
        assert!(glob("VDD*", "VDDIO"));
        assert!(glob("V?B", "VPB"));
        assert!(!glob("V?B", "VB"));
        assert!(glob("*", ""));
        assert!(glob("*G*D", "VGND"));
        assert!(!glob("", "x"));
        assert!(glob("", ""));
        assert!(glob("*a*b", "aab"));
        assert!(glob("*ab", "aab"));
        assert!(!glob("*a*b", "aaba"));
        assert!(glob("a*b*c", "abxbbc"));
        assert!(!glob("a*", ""));
        assert!(glob("**", "x"));
        assert!(glob("V?", "Vé"));
        assert!(!glob("V??", "Vé"));
    }
}
