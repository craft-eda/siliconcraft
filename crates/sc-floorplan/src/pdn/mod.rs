//! The power grid: supply nets, a plan of patterns and strategies, its execution, its check
//! and its removal.
//!
//! Each step reads a snapshot and returns what to change; the commands in `sc-app` apply it in
//! one transaction. The plan and the record of what each strategy built are the `pdn`
//! extension ([`data::PdnData`]).

pub mod build;
mod channels;
pub mod check;
pub mod core_ring;
pub mod data;
pub mod geom;
pub mod plan;
pub mod remove;
pub mod supply;

pub use data::{PDN, PdnData};

pub use craft_core::names::glob;

/// The design, its library set and its top module, or the error of the missing one.
pub(crate) fn context(
    snap: &craft_db::Snapshot,
) -> Result<
    (
        &craft_db::Design,
        &craft_db::LibSet,
        craft_core::id::ModuleId,
    ),
    craft_api::diag::Diagnostic,
> {
    use craft_api::diag::Diagnostic;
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
pub fn data_of(d: &craft_db::Design) -> Option<&PdnData> {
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
