//! The synthetic library source of a Bookshelf design.

use sc_db::library::model::PinDirection;
use sc_io::bookshelf::{Masters, NodeKind, PinDir};

use crate::synthetic::{SyntheticKind, SyntheticMaster, SyntheticPin, SyntheticSource};

/// The synthetic source of the masters of a design: master `k` is named `m<k>` and its pins
/// `p<i>` in Bookshelf order. `site` is the placement site size in Bookshelf units.
#[must_use]
pub fn source(name: &str, m: &Masters, site: (f64, f64)) -> SyntheticSource {
    let masters = m
        .masters
        .iter()
        .enumerate()
        .map(|(k, nm)| SyntheticMaster {
            name: format!("m{k}"),
            size: nm.size,
            kind: match nm.kind {
                NodeKind::Movable => SyntheticKind::Movable,
                NodeKind::Terminal => SyntheticKind::Terminal,
                NodeKind::TerminalNi => SyntheticKind::TerminalNi,
            },
            pins: nm
                .pins
                .iter()
                .enumerate()
                .map(|(i, (dir, offset))| SyntheticPin {
                    name: format!("p{i}"),
                    offset: *offset,
                    direction: match dir {
                        PinDir::In => PinDirection::Input,
                        PinDir::Out => PinDirection::Output,
                        PinDir::Both => PinDirection::Inout,
                    },
                })
                .collect(),
        })
        .collect();
    SyntheticSource {
        name: name.to_owned(),
        site,
        masters,
    }
}

#[cfg(test)]
mod tests {
    use sc_db::library::model::MasterClass;
    use sc_io::bookshelf::NodeMaster;

    use super::*;
    use crate::synthetic::{SyntheticKnobs, build_synthetic};

    fn masters(kinds: &[(NodeKind, usize)]) -> Masters {
        Masters {
            masters: kinds
                .iter()
                .map(|(kind, n)| NodeMaster {
                    size: (2.0, 2.0),
                    kind: *kind,
                    pins: vec![(PinDir::In, (0.0, 0.0)); *n],
                })
                .collect(),
            of_node: Vec::new(),
            pin_of: Vec::new(),
        }
    }

    #[test]
    fn source_maps_kinds() {
        let m = masters(&[
            (NodeKind::Movable, 0),
            (NodeKind::Terminal, 0),
            (NodeKind::TerminalNi, 0),
        ]);
        let b = build_synthetic(
            &source("b", &m, (1.0, 1.0)),
            &[],
            &SyntheticKnobs::default(),
            "t",
        )
        .unwrap();
        let classes: Vec<_> = b
            .library
            .masters
            .iter()
            .map(|m| (m.name.as_str(), m.class))
            .collect();
        assert_eq!(
            classes,
            [
                ("m0", MasterClass::Core),
                ("m1", MasterClass::Block),
                ("m2", MasterClass::Cover)
            ]
        );
        let sites: Vec<_> = b.library.masters.iter().map(|m| m.site.is_some()).collect();
        assert_eq!(sites, [true, false, false]);
    }

    #[test]
    fn pin_names_follow_bookshelf_order_but_sort_by_name() {
        let m = masters(&[(NodeKind::Movable, 12)]);
        let b = build_synthetic(
            &source("b", &m, (1.0, 1.0)),
            &[],
            &SyntheticKnobs::default(),
            "t",
        )
        .unwrap();
        let names: Vec<&str> = b.library.masters[0]
            .pins
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(&names[..4], ["p0", "p1", "p10", "p11"]);
        assert_eq!(names[4], "p2");
    }

    #[test]
    fn source_maps_pin_directions_and_offsets() {
        let m = Masters {
            masters: vec![NodeMaster {
                size: (4.0, 2.0),
                kind: NodeKind::Movable,
                pins: vec![
                    (PinDir::In, (-1.5, 0.5)),
                    (PinDir::Out, (1.0, -0.5)),
                    (PinDir::Both, (0.0, 0.0)),
                ],
            }],
            of_node: Vec::new(),
            pin_of: Vec::new(),
        };
        let s = source("b", &m, (1.0, 2.0));
        assert_eq!(s.site, (1.0, 2.0));
        let got: Vec<_> = s.masters[0]
            .pins
            .iter()
            .map(|p| (p.name.as_str(), p.direction, p.offset))
            .collect();
        assert_eq!(
            got,
            [
                ("p0", PinDirection::Input, (-1.5, 0.5)),
                ("p1", PinDirection::Output, (1.0, -0.5)),
                ("p2", PinDirection::Inout, (0.0, 0.0)),
            ]
        );
    }
}
