//! The metals of a design in a file.

use sc_rcmodel::rule::{LayerId, LayerInfo, Side};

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

/// The names of a design that do not give one layer of a file each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    /// Those that no layer has, by its own name or in LEF files.
    pub missing: Vec<String>,
    /// Those that several layers have in LEF files, with the names of these.
    pub ambiguous: Vec<(String, Vec<String>)>,
}

impl Lost {
    /// What is wrong, to follow on the name of the file. `layers` are the layers of wires of the file.
    #[must_use]
    pub fn text(&self, layers: &str) -> String {
        let mut text = Vec::new();
        if !self.missing.is_empty() {
            text.push(format!(
                "has no layer {}; its layers of wires are {layers}",
                self.missing.join(", ")
            ));
        }
        for (name, all) in &self.ambiguous {
            text.push(format!(
                "has no layer {name}, and {} have this name in LEF files",
                all.join(", ")
            ));
        }
        text.join("; it ")
    }
}

/// The layer of a file with this name, or else the one that has it in LEF files. The names of all of them when there are
/// several, or none.
fn layer(rule: &Rule, name: &str) -> Result<LayerId, Vec<String>> {
    if let Some(layer) = rule.layer(name) {
        return Ok(layer);
    }
    let in_lef = |l: &LayerInfo| l.aliases.iter().any(|(file, n)| file == "lef" && n == name);
    let all: Vec<_> = rule.layers().filter(|(_, l)| in_lef(l)).collect();
    match all[..] {
        [(layer, _)] => Ok(layer),
        _ => Err(all.iter().map(|(_, l)| l.name.clone()).collect()),
    }
}

/// The metals of a design, from metal 1 up, whose layers in the file have the names `names`, and where the
/// two stacks differ. A name that no layer of the file has can be the one that a layer has in LEF files (`aliases`). A layer without patterns has no next one and no difference: it has no capacitance at
/// all.
///
/// # Errors
/// The names without one layer in the file.
pub fn metals(rule: &Rule, names: &[&str]) -> Result<(Vec<Metal>, Vec<Break>), Lost> {
    let mut lost = Lost::default();
    let mut layers = Vec::with_capacity(names.len());
    for name in names {
        match layer(rule, name) {
            Ok(layer) => layers.push(layer),
            Err(all) if all.is_empty() => lost.missing.push((*name).to_owned()),
            Err(all) => lost.ambiguous.push(((*name).to_owned(), all)),
        }
    }
    if lost != Lost::default() {
        return Err(lost);
    }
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
