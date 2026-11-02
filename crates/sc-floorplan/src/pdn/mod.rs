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
/// character, every other character itself. Linear in the product of the lengths.
#[must_use]
pub fn glob(pat: &str, name: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // `ok[j]`: the pattern read so far matches the first `j` characters of the name.
    let mut ok = vec![false; n.len() + 1];
    ok[0] = true;
    for &c in &p {
        let mut next = vec![false; n.len() + 1];
        if c == '*' {
            let mut any = false;
            for j in 0..=n.len() {
                any |= ok[j];
                next[j] = any;
            }
        } else {
            for j in 1..=n.len() {
                next[j] = ok[j - 1] && (c == '?' || c == n[j - 1]);
            }
        }
        ok = next;
    }
    ok[n.len()]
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
    }
}
