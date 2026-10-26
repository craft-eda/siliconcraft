//! Notes for the datapath region calls that change region tags.

use sc_api::diag::{Diagnostic, Location, ObjRef};
use sc_core::id::DpRegionId;

use crate::error::{DB0016, DB0017};

/// Joins level names as prose: `a`, `a and b`, `a, b and c`.
fn list(levels: &[&str]) -> String {
    match levels {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn at(id: DpRegionId) -> Location {
    Location::Object {
        obj: ObjRef::DpRegion(id),
        at: None,
    }
}

/// The note `DB0016` for a dissolved region. `levels` names every level that changed, so
/// one note covers the whole transaction.
#[must_use]
pub fn dissolved_note(levels: &[&str], dp_region: DpRegionId, name: &str) -> Diagnostic {
    Diagnostic::note(
        DB0016,
        format!(
            "datapath region \"{name}\" ({dp_region}) dissolved in the {}",
            list(levels)
        ),
    )
    .at(at(dp_region))
}

/// The note `DB0017` for two merged regions: `from` is now part of `into`. `levels` names
/// every level that changed.
#[must_use]
pub fn merged_note(
    levels: &[&str],
    into: DpRegionId,
    into_name: &str,
    from: DpRegionId,
    from_name: &str,
) -> Diagnostic {
    Diagnostic::note(
        DB0017,
        format!(
            "datapath region \"{from_name}\" ({from}) merged into \"{into_name}\" ({into}) in the {}",
            list(levels)
        ),
    )
    .at(at(into))
    .at(at(from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Severity;

    #[test]
    fn dissolved_note_names_the_levels() {
        let r = DpRegionId::new(3);
        let n = dissolved_note(&["netlist", "word", "bit"], r, "mac_0");
        assert_eq!(
            n.message,
            "datapath region \"mac_0\" (dp_region#3) dissolved in the netlist, word and bit"
        );
        assert_eq!((n.code, n.severity), (DB0016, Severity::Note));
        assert_eq!(n.locations, vec![at(r)]);
        let n = dissolved_note(&["netlist"], r, "mac_0");
        assert!(n.message.ends_with("in the netlist"));
        let n = dissolved_note(&["netlist", "bit"], r, "m");
        assert!(n.message.ends_with("in the netlist and bit"));
    }

    #[test]
    fn merged_note_names_both_regions() {
        let (r, s) = (DpRegionId::new(0), DpRegionId::new(1));
        let n = merged_note(&["netlist", "word"], r, "mac_0", s, "mac_1");
        assert_eq!(
            n.message,
            "datapath region \"mac_1\" (dp_region#1) merged into \"mac_0\" (dp_region#0) in the netlist and word"
        );
        assert_eq!((n.code, n.severity), (DB0017, Severity::Note));
        assert_eq!(n.locations, vec![at(r), at(s)]);
    }
}
