//! The metals of a design in a file.

use sc_rcmodel::rule::{LayerId, Side};

use crate::Rule;

/// A metal of a design in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metal {
    /// The layer of the file.
    pub layer: LayerId,
    /// The next routing layer of the file below and above, where it is the next metal of the design; the
    /// patterns of crossing wires are for that layer only.
    pub next: [Option<LayerId>; 2],
}

/// A metal whose next routing layer in the file is not the next metal of the design. Crossing wires on that
/// side have no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Break {
    /// The layer of the metal.
    pub layer: LayerId,
    /// 0 for below and 1 for above.
    pub side: usize,
    /// The next metal of the design.
    pub design: LayerId,
    /// The next routing layer of the file.
    pub file: Option<LayerId>,
}

/// The metals of a design, from metal 1 up, whose layers in the file have the names `names`, and where the
/// two stacks differ. A layer without patterns has no next one and no difference: it has no capacitance at
/// all.
///
/// # Errors
/// The names that the file does not have.
pub fn metals(rule: &Rule, names: &[&str]) -> Result<(Vec<Metal>, Vec<Break>), Vec<String>> {
    let lost: Vec<String> = names
        .iter()
        .filter(|n| rule.layer(n).is_none())
        .map(|n| (*n).to_owned())
        .collect();
    if !lost.is_empty() {
        return Err(lost);
    }
    let layers: Vec<LayerId> = names.iter().filter_map(|n| rule.layer(n)).collect();
    let mut breaks = Vec::new();
    let mut metals = Vec::with_capacity(layers.len());
    for (i, &layer) in layers.iter().enumerate() {
        let mut next = rule.next(layer);
        let designs = [
            i.checked_sub(1).map(|i| layers[i]),
            layers.get(i + 1).copied(),
        ];
        let has_patterns = rule.planes(layer, Side::Below)[0].is_some();
        for (side, design) in designs.into_iter().enumerate() {
            let Some(design) = design.filter(|d| next[side] != Some(*d)) else {
                continue;
            };
            if has_patterns {
                breaks.push(Break {
                    layer,
                    side,
                    design,
                    file: next[side],
                });
            }
            next[side] = None;
        }
        metals.push(Metal { layer, next });
    }
    Ok((metals, breaks))
}
