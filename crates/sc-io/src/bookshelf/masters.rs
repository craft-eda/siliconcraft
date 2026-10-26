//! Masters of a Bookshelf design: nodes with the same size, kind and pin list share one.
//!
//! Bookshelf has no cell library. Every node carries its own size, and every net pin carries
//! its own offset. A master is what a library needs: a size and a list of pins. Two nodes share
//! a master when their size, kind and ordered pin list (direction and offset) are equal.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;

use crate::bookshelf::model::{Bookshelf, NodeKind, PinDir};
use crate::codes::{BKS0110, BKS0111, BKS0112};

/// A master: the geometry that nodes share.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeMaster {
    /// Width and height.
    pub size: (f64, f64),
    /// Movable or one of the terminal kinds.
    pub kind: NodeKind,
    /// The pins `p0`, `p1`, ... in this order: direction and offset from the centre.
    pub pins: Vec<(PinDir, (f64, f64))>,
}

/// The masters of a design and the map from nodes and net pins to them.
#[derive(Clone, Debug, PartialEq)]
pub struct Masters {
    /// The masters, numbered by their first node in `.nodes` order. Master `k` is named `m<k>`.
    pub masters: Vec<NodeMaster>,
    /// The master of each node, in `.nodes` order.
    pub of_node: Vec<u32>,
    /// For pin `k` of net `n`, the number `i` of the master pin `p<i>` it uses. This is the
    /// Bookshelf order, not the library order: a library sorts pins by name, so `p10` comes
    /// before `p2` there. A pin on a node that `.nodes` does not list has the number
    /// [`Masters::UNKNOWN_NODE`]; the loader reports it.
    pub pin_of: Vec<Vec<u16>>,
}

impl Masters {
    /// The pin number of a net pin whose node is not in `.nodes`. No real pin has it, because
    /// a node has at most 65535 pins, numbered 0 to 65534.
    pub const UNKNOWN_NODE: u16 = u16::MAX;
}

type Key = (u64, u64, u8, Vec<(u8, u64, u64)>);

/// The bits of a length for the grouping key. Adding 0.0 turns -0.0 into 0.0.
fn bits(v: f64) -> u64 {
    (v + 0.0).to_bits()
}

fn kind_tag(k: NodeKind) -> u8 {
    match k {
        NodeKind::Movable => 0,
        NodeKind::Terminal => 1,
        NodeKind::TerminalNi => 2,
    }
}

fn dir_tag(d: PinDir) -> u8 {
    match d {
        PinDir::In => 0,
        PinDir::Out => 1,
        PinDir::Both => 2,
    }
}

/// Groups the nodes of `b` into masters.
///
/// The pin list of a node is its net pins in `.nets` order; a missing offset is `(0, 0)`. A net
/// that lists a node twice gives it two pins.
///
/// # Errors
///
/// `BKS0111` for a node name that `.nodes` lists twice, `BKS0110` for each node with more than
/// 65535 pins, `BKS0112` for more than `u32::MAX` masters.
pub fn masters(b: &Bookshelf) -> Result<Masters, Vec<Diagnostic>> {
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(b.nodes.len());
    let mut dups = Vec::new();
    for (i, n) in b.nodes.iter().enumerate() {
        if index.insert(n.name.value.as_str(), i).is_some() {
            dups.push(Diagnostic::error(
                BKS0111,
                format!(
                    "node name `{}` is listed twice",
                    n.name.value.chars().take(64).collect::<String>()
                ),
            ));
        }
    }
    if !dups.is_empty() {
        return Err(dups);
    }
    let mut pins: Vec<Vec<(PinDir, (f64, f64))>> = vec![Vec::new(); b.nodes.len()];
    let mut pin_of: Vec<Vec<u16>> = Vec::with_capacity(b.nets.len());
    let mut over = vec![false; b.nodes.len()];
    for net in &b.nets {
        let mut row = Vec::with_capacity(net.pins.len());
        for p in &net.pins {
            let Some(&i) = index.get(p.node.value.as_str()) else {
                row.push(Masters::UNKNOWN_NODE);
                continue;
            };
            let list = &mut pins[i];
            match u16::try_from(list.len()) {
                Ok(n) if n != u16::MAX => {
                    row.push(n);
                    list.push((p.dir, p.offset.unwrap_or((0.0, 0.0))));
                }
                _ => {
                    over[i] = true;
                    row.push(Masters::UNKNOWN_NODE);
                }
            }
        }
        pin_of.push(row);
    }
    let diags: Vec<Diagnostic> = over
        .iter()
        .enumerate()
        .filter(|(_, o)| **o)
        .map(|(i, _)| {
            Diagnostic::error(
                BKS0110,
                format!(
                    "node `{}` has more than 65535 pins",
                    b.nodes[i].name.value.chars().take(64).collect::<String>()
                ),
            )
        })
        .collect();
    if !diags.is_empty() {
        return Err(diags);
    }
    let mut seen: HashMap<Key, u32> = HashMap::new();
    let mut out = Vec::new();
    let mut of_node = Vec::with_capacity(b.nodes.len());
    for (n, list) in b.nodes.iter().zip(pins) {
        let key: Key = (
            bits(n.size.0),
            bits(n.size.1),
            kind_tag(n.kind),
            list.iter()
                .map(|(d, o)| (dir_tag(*d), bits(o.0), bits(o.1)))
                .collect(),
        );
        let Ok(next) = u32::try_from(out.len()) else {
            return Err(vec![Diagnostic::error(
                BKS0112,
                "the design has more than 4294967295 masters",
            )]);
        };
        let id = *seen.entry(key).or_insert_with(|| {
            out.push(NodeMaster {
                size: n.size,
                kind: n.kind,
                pins: list,
            });
            next
        });
        of_node.push(id);
    }
    Ok(Masters {
        masters: out,
        of_node,
        pin_of,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Spanned;
    use crate::bookshelf::model::{Net, NetPin, Node};

    fn sp(s: &str) -> Spanned<String> {
        Spanned {
            value: s.to_owned(),
            span: crate::Span::from_range(0, 0),
        }
    }

    fn node(name: &str, size: (f64, f64), kind: NodeKind) -> Node {
        Node {
            name: sp(name),
            size,
            kind,
        }
    }

    fn np(node: &str, dir: PinDir, offset: Option<(f64, f64)>) -> NetPin {
        NetPin {
            node: sp(node),
            dir,
            offset,
        }
    }

    fn net(name: &str, pins: Vec<NetPin>) -> Net {
        Net {
            name: sp(name),
            pins,
        }
    }

    fn design(nodes: Vec<Node>, nets: Vec<Net>) -> Bookshelf {
        Bookshelf {
            nodes,
            nets,
            places: Vec::new(),
            rows: Vec::new(),
        }
    }

    #[test]
    fn masters_group_equal_nodes() {
        let b = design(
            vec![
                node("a", (2.0, 4.0), NodeKind::Movable),
                node("b", (2.0, 4.0), NodeKind::Movable),
                node("c", (2.0, 4.0), NodeKind::Movable),
                node("t", (2.0, 4.0), NodeKind::TerminalNi),
            ],
            vec![
                // a and b: input at (0,0) then output at (1,0). c: the same pins reversed.
                net(
                    "n0",
                    vec![
                        np("a", PinDir::In, None),
                        np("b", PinDir::In, Some((0.0, 0.0))),
                        np("c", PinDir::Out, Some((1.0, 0.0))),
                    ],
                ),
                net(
                    "n1",
                    vec![
                        np("a", PinDir::Out, Some((1.0, 0.0))),
                        np("b", PinDir::Out, Some((1.0, 0.0))),
                        np("c", PinDir::In, None),
                    ],
                ),
            ],
        );
        let m = masters(&b).unwrap();
        assert_eq!(m.masters.len(), 3);
        assert_eq!(m.of_node, [0, 0, 1, 2]);
        assert_eq!(m.masters[0].pins.len(), 2);
        assert_eq!(m.masters[2].kind, NodeKind::TerminalNi);
        assert_eq!(m.masters[2].pins, []);
    }

    #[test]
    fn pin_of_maps_net_pins() {
        let b = design(
            vec![
                node("a", (1.0, 1.0), NodeKind::Movable),
                node("b", (1.0, 1.0), NodeKind::Movable),
            ],
            vec![
                net(
                    "n0",
                    vec![np("a", PinDir::Out, None), np("b", PinDir::In, None)],
                ),
                net(
                    "n1",
                    vec![
                        np("b", PinDir::Out, None),
                        np("a", PinDir::In, None),
                        np("ghost", PinDir::In, None),
                        np("a", PinDir::In, Some((0.5, 0.5))),
                    ],
                ),
            ],
        );
        let m = masters(&b).unwrap();
        assert_eq!(m.pin_of[0], [0, 0]);
        assert_eq!(m.pin_of[1], [1, 1, Masters::UNKNOWN_NODE, 2]);
        // a: out, in, in@(0.5,0.5); b: in, out. Different pin lists, so two masters.
        assert_eq!(m.masters[m.of_node[0] as usize].pins[2].1, (0.5, 0.5));
        assert_ne!(m.of_node[0], m.of_node[1]);
    }

    #[test]
    fn pin_numbers_are_not_library_order() {
        let pins: Vec<NetPin> = (0..12).map(|_| np("a", PinDir::In, None)).collect();
        let b = design(
            vec![node("a", (2.0, 2.0), NodeKind::Movable)],
            vec![net("n", pins)],
        );
        let m = masters(&b).unwrap();
        assert_eq!(m.pin_of[0], (0..12).collect::<Vec<u16>>());
        assert_eq!(m.masters[0].pins.len(), 12);
    }

    #[test]
    fn too_many_pins() {
        let pins: Vec<NetPin> = (0..65_536).map(|_| np("a", PinDir::In, None)).collect();
        let b = design(
            vec![node("a", (2.0, 2.0), NodeKind::Movable)],
            vec![net("n", pins)],
        );
        let e = masters(&b).unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code.as_str(), "BKS0110");
        // 65535 pins is the limit.
        let pins: Vec<NetPin> = (0..65_535).map(|_| np("a", PinDir::In, None)).collect();
        let b = design(
            vec![node("a", (2.0, 2.0), NodeKind::Movable)],
            vec![net("n", pins)],
        );
        assert_eq!(masters(&b).unwrap().pin_of[0][65_534], 65_534);
    }

    #[test]
    fn read_design_has_one_master_per_distinct_node() {
        use crate::bookshelf::read::{read_nets, read_nodes};
        let nodes = "UCLA nodes 1.0\nNumNodes : 4\nNumTerminals : 2\n\
            \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t1\t1\tterminal\n\tp1\t2\t2\tterminal\n";
        let nets = "UCLA nets 1.0\nNumNets : 2\nNumPins : 5\n\
            NetDegree : 3 n0\n\ta0 O : 0.5 -1\n\ta1 I : -0.5 1.5\n\tp0 B : 0 0\n\
            NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n";
        let b = design(
            read_nodes(nodes.as_bytes(), "a.nodes").unwrap().0,
            read_nets(nets.as_bytes(), "a.nets").unwrap().0,
        );
        let m = masters(&b).unwrap();
        assert_eq!((b.nodes.len(), m.masters.len()), (4, 4));
        assert_eq!(m.pin_of, [vec![0, 0, 0], vec![1, 0]]);
    }

    #[test]
    fn sharing_need_not_be_adjacent() {
        let b = design(
            vec![
                node("a", (2.0, 2.0), NodeKind::Movable),
                node("b", (3.0, 2.0), NodeKind::Movable),
                node("c", (2.0, 2.0), NodeKind::Movable),
            ],
            Vec::new(),
        );
        assert_eq!(masters(&b).unwrap().of_node, [0, 1, 0]);
    }

    #[test]
    fn size_alone_separates_masters() {
        let b = design(
            vec![
                node("a", (2.0, 2.0), NodeKind::Movable),
                node("b", (2.0, 4.0), NodeKind::Movable),
            ],
            Vec::new(),
        );
        let m = masters(&b).unwrap();
        assert_eq!((m.masters.len(), m.of_node.clone()), (2, vec![0, 1]));
    }

    #[test]
    fn negative_zero_offset_shares_a_master() {
        let b = design(
            vec![
                node("a", (2.0, 2.0), NodeKind::Movable),
                node("b", (2.0, 2.0), NodeKind::Movable),
            ],
            vec![
                net("n0", vec![np("a", PinDir::In, Some((-0.0, 0.0)))]),
                net("n1", vec![np("b", PinDir::In, Some((0.0, -0.0)))]),
            ],
        );
        assert_eq!(masters(&b).unwrap().of_node, [0, 0]);
    }

    #[test]
    fn duplicate_node_name_is_an_error() {
        let b = design(
            vec![
                node("a", (2.0, 2.0), NodeKind::Movable),
                node("a", (3.0, 2.0), NodeKind::Movable),
            ],
            Vec::new(),
        );
        let e = masters(&b).unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code.as_str(), "BKS0111");
    }
}
