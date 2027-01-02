//! The pin rule file: a TOML file of our own format (see the pin rule file reference page).
//!
//! The tables are `geometry` (the pin layer lists, the boundary, the spacing and the corner
//! keep-out, under the parameter names of `floorplan.init`), `group`, `region`, `mirror`,
//! `exclude` and `layer`, and the I/O tables (`io`, `io_cells`, `io_supply_nets`, `io_group`,
//! `io_pad`, `io_supply`; see [`crate::io`]). A key or table the format does not define is an error
//! (`PIN0008`).
//! [`parse`] reads the text; [`build`] expands the port patterns against the ports of the top
//! module, converts microns to DBU and checks the rules against each other. The I/O tables are built
//! by [`crate::io::build`], which needs the libraries of the design.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use craft_api::diag::Diagnostic;
use craft_core::names::glob;
use craft_core::units::DbuPerMicron;
use rayon::prelude::*;
use serde::Deserialize;

use crate::codes;
use crate::io::{
    FileIo, FileIoCells, FileIoGroup, FileIoPad, FileIoPadCell, FileIoSupply, FileSupplyNets,
};
use crate::ports::{Group, Interval, LayerRule, Mirror, PortRules, Region, edge_name, opposite};
use crate::rules::{PinBoundary, PinRequest};
use crate::slots::Edge;

/// The `geometry` table: the pin rules of `floorplan.init` under the same names.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileGeometry {
    /// The layers of the left and right edges.
    pub io_layers_horizontal: Vec<String>,
    /// The layers of the bottom and top edges.
    pub io_layers_vertical: Vec<String>,
    /// `die` or `core`; not given: the die (note `PIN0001`).
    #[serde(default)]
    pub io_edge: Option<PinBoundary>,
    /// The spacing in tracks; not given: 2 (note `PIN0001`).
    #[serde(default)]
    pub io_min_spacing_tracks: Option<u32>,
    /// The corner keep-out in microns; not given: 15 tracks at most 1 micron (note `PIN0001`).
    #[serde(default)]
    pub io_corner_keepout_um: Option<f64>,
}

/// A `group` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileGroup {
    /// The name, unique in the file.
    pub name: String,
    /// Port names or patterns, in order.
    pub ports: Vec<String>,
    /// Whether the pins follow the list order.
    pub ordered: bool,
}

/// A `region` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileRegion {
    /// Port names or patterns.
    #[serde(default)]
    pub ports: Vec<String>,
    /// Group names.
    #[serde(default)]
    pub groups: Vec<String>,
    /// The edge.
    pub edge: Edge,
    /// The start in microns from the lower-left corner of the boundary.
    pub from_um: f64,
    /// The end in microns.
    pub to_um: f64,
}

/// A `mirror` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileMirror {
    /// Names or patterns of exactly two ports.
    pub ports: Vec<String>,
}

/// An `exclude` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileExclude {
    /// The edge.
    pub edge: Edge,
    /// The start in microns from the lower-left corner of the boundary.
    pub from_um: f64,
    /// The end in microns.
    pub to_um: f64,
}

/// A `layer` table.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileLayer {
    /// Port names or patterns.
    #[serde(default)]
    pub ports: Vec<String>,
    /// Group names.
    #[serde(default)]
    pub groups: Vec<String>,
    /// The layers, each from a pin layer list.
    pub layers: Vec<String>,
}

/// A pin rule file. A table kind that is not given has no rule of that kind.
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct RuleFile {
    /// The pin geometry.
    #[serde(default)]
    pub geometry: Option<FileGeometry>,
    /// The groups.
    #[serde(default, rename = "group")]
    pub groups: Vec<FileGroup>,
    /// The edge intervals.
    #[serde(default, rename = "region")]
    pub regions: Vec<FileRegion>,
    /// The mirrored pairs.
    #[serde(default, rename = "mirror")]
    pub mirrors: Vec<FileMirror>,
    /// The excluded intervals.
    #[serde(default, rename = "exclude")]
    pub excluded: Vec<FileExclude>,
    /// The layer rules.
    #[serde(default, rename = "layer")]
    pub layers: Vec<FileLayer>,
    /// The `io` table: the ring offset and the position grid.
    #[serde(default)]
    pub io: Option<FileIo>,
    /// The `io_cells` table: cells named for roles.
    #[serde(default)]
    pub io_cells: Option<FileIoCells>,
    /// The `io_supply_nets` table: the net of each supply role.
    #[serde(default)]
    pub io_supply_nets: Option<FileSupplyNets>,
    /// The `io_ring_nets` table: the chip net of the ring rails by pin name.
    #[serde(default)]
    pub io_ring_nets: Option<BTreeMap<String, String>>,
    /// The cells the file makes signal pads, with their outer pin and supply pins.
    #[serde(default, rename = "io_pad_cell")]
    pub io_pad_cells: Vec<FileIoPadCell>,
    /// The pad port groups of the guides.
    #[serde(default, rename = "io_group")]
    pub io_groups: Vec<FileIoGroup>,
    /// The pads at absolute positions.
    #[serde(default, rename = "io_pad")]
    pub io_pads: Vec<FileIoPad>,
    /// The supply pads.
    #[serde(default, rename = "io_supply")]
    pub io_supplies: Vec<FileIoSupply>,
}

/// Reads the text of a pin rule file; `file` names it in the message.
///
/// # Errors
/// `PIN0008` for text that is not TOML or not of the format.
pub fn parse(text: &str, file: &str) -> Result<RuleFile, Diagnostic> {
    toml::from_str(text).map_err(|e| {
        Diagnostic::new(
            codes::RULE_FILE,
            format!(
                "pin rule file {file} does not parse: {}",
                e.to_string().trim_end()
            ),
        )
    })
}

/// The rules of a file, ready to store.
#[derive(Clone, Debug, PartialEq)]
pub struct Built {
    /// The pin geometry of the `geometry` table, settled; `None` without the table.
    pub geometry: Option<PinRequest>,
    /// The port rules.
    pub rules: PortRules,
    /// The notes `PIN0001` of the geometry defaults taken.
    pub notes: Vec<Diagnostic>,
}

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(codes::BAD_FILE_VALUE, msg)
}

/// Expands the names and patterns `pats` of `rule` against `ports` (names in port order): a
/// pattern with `*` or `?` takes its matches in port order, any other name itself. The ports
/// are matched in parallel.
pub(crate) fn expand(
    pats: &[String],
    ports: &[String],
    names: &HashSet<&str>,
    rule: &str,
) -> Result<Vec<String>, Diagnostic> {
    let mut out: Vec<String> = Vec::new();
    for p in pats {
        let found: Vec<String> = if p.contains(['*', '?']) {
            ports.par_iter().filter(|n| glob(p, n)).cloned().collect()
        } else if names.contains(p.as_str()) {
            vec![p.clone()]
        } else {
            Vec::new()
        };
        if found.is_empty() {
            return Err(Diagnostic::new(
                codes::UNKNOWN_PORT,
                format!("{rule} names {p}, which matches no port of the top module"),
            ));
        }
        out.extend(found);
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = out.iter().find(|n| !seen.insert(n.as_str())) {
        return Err(Diagnostic::new(
            codes::PORT_TWICE,
            format!("{rule} names port {twice} twice; name each port once"),
        ));
    }
    Ok(out)
}

/// An interval in DBU from microns.
fn interval(
    edge: Edge,
    from_um: f64,
    to_um: f64,
    units: DbuPerMicron,
    rule: &str,
) -> Result<Interval, Diagnostic> {
    let ok = from_um.is_finite() && to_um.is_finite() && from_um >= 0.0 && from_um < to_um;
    let dbu = |v: f64| units.to_dbu(v).ok().map(i64::from);
    match (ok, dbu(from_um), dbu(to_um)) {
        (true, Some(from), Some(to)) if from < to => Ok(Interval { edge, from, to }),
        _ => Err(bad(format!(
            "{rule} runs from {from_um} to {to_um} um; from_um must be 0 or more and below to_um, both finite whole numbers of DBU ({} per micron) within the coordinate range",
            units.get()
        ))),
    }
}

/// The ports of `groups` (names of `defined`) and `ports` (expanded), groups first.
fn targets(
    ports: &[String],
    groups: &[String],
    defined: &BTreeMap<&str, &Group>,
    all: &[String],
    names: &HashSet<&str>,
    rule: &str,
) -> Result<Vec<String>, Diagnostic> {
    if ports.is_empty() && groups.is_empty() {
        return Err(bad(format!("{rule} names no port and no group")));
    }
    let mut out = Vec::new();
    for g in groups {
        let found = defined.get(g.as_str()).ok_or_else(|| {
            Diagnostic::new(
                codes::UNKNOWN_GROUP,
                format!("{rule} names group {g}, which the file does not define"),
            )
        })?;
        out.extend(found.ports.iter().cloned());
    }
    out.extend(expand(ports, all, names, rule)?);
    let mut seen = BTreeSet::new();
    if let Some(twice) = out.iter().find(|n| !seen.insert(n.as_str())) {
        return Err(Diagnostic::new(
            codes::PORT_TWICE,
            format!(
                "{rule} names port {twice} twice (through a group and by name, or in two groups); name each port once"
            ),
        ));
    }
    Ok(out)
}

/// Checks that no port is named by two rules of one kind; `lists` are (rule label, ports).
fn once_per_kind<'a>(
    kind: &str,
    lists: impl Iterator<Item = (String, &'a [String])>,
) -> Result<(), Diagnostic> {
    let mut seen: BTreeMap<&str, String> = BTreeMap::new();
    for (label, ports) in lists {
        for p in ports {
            if let Some(first) = seen.get(p.as_str()) {
                return Err(Diagnostic::new(
                    codes::PORT_TWICE,
                    format!(
                        "port {p} is in {first} and in {label}; a port is in at most one {kind}; merge the rules or drop the port from one"
                    ),
                ));
            }
            seen.insert(p.as_str(), label.clone());
        }
    }
    Ok(())
}

/// The rules of `file` on the ports `ports` (names in port order) at `dbu_per_micron`, with
/// the stored geometry `stored` (used when the file has no `geometry` table).
///
/// # Errors
/// `PIN0005` for a bad geometry; `PIN0009` to `PIN0015` for the rules (see the codes).
#[allow(
    clippy::too_many_lines,
    reason = "one pass per rule kind, then the checks across kinds"
)]
pub fn build(
    file: &RuleFile,
    ports: &[String],
    dbu_per_micron: u32,
    stored: Option<&PinRequest>,
) -> Result<Built, Diagnostic> {
    let units = DbuPerMicron::new(dbu_per_micron)
        .map_err(|_| bad(format!("the library has {dbu_per_micron} DBU per micron")))?;
    let (geometry, notes) = match &file.geometry {
        Some(g) => {
            let req = PinRequest {
                horizontal: g.io_layers_horizontal.clone(),
                vertical: g.io_layers_vertical.clone(),
                boundary: g.io_edge,
                min_spacing_tracks: g.io_min_spacing_tracks,
                corner_keepout_um: g.io_corner_keepout_um,
            };
            req.check()?;
            let (settled, notes) = req.settled();
            (Some(settled), notes)
        }
        None => (None, Vec::new()),
    };
    let geo = geometry.as_ref().or(stored);
    let names: HashSet<&str> = ports.iter().map(String::as_str).collect();

    let mut groups = Vec::with_capacity(file.groups.len());
    for g in &file.groups {
        let rule = format!("group {}", g.name);
        if g.name.is_empty() {
            return Err(bad("a group has an empty name".to_owned()));
        }
        if groups.iter().any(|x: &Group| x.name == g.name) {
            return Err(bad(format!(
                "two groups are named {}; give each its own name",
                g.name
            )));
        }
        if g.ports.is_empty() {
            return Err(bad(format!("{rule} names no port")));
        }
        groups.push(Group {
            name: g.name.clone(),
            ports: expand(&g.ports, ports, &names, &rule)?,
            ordered: g.ordered,
        });
    }
    once_per_kind(
        "group",
        groups
            .iter()
            .map(|g| (format!("group {}", g.name), &g.ports[..])),
    )?;
    let defined: BTreeMap<&str, &Group> = groups.iter().map(|g| (g.name.as_str(), g)).collect();

    let mut regions = Vec::with_capacity(file.regions.len());
    for (i, r) in file.regions.iter().enumerate() {
        let rule = format!("edge interval rule {}", i + 1);
        let iv = interval(r.edge, r.from_um, r.to_um, units, &rule)?;
        regions.push(Region {
            ports: targets(&r.ports, &r.groups, &defined, ports, &names, &rule)?,
            interval: iv,
        });
    }
    once_per_kind(
        "edge interval rule",
        regions
            .iter()
            .enumerate()
            .map(|(i, r)| (format!("edge interval rule {}", i + 1), &r.ports[..])),
    )?;

    let mut mirrors = Vec::with_capacity(file.mirrors.len());
    for (i, m) in file.mirrors.iter().enumerate() {
        let rule = format!("mirrored pair {}", i + 1);
        let found = expand(&m.ports, ports, &names, &rule)?;
        let [a, b] = <[String; 2]>::try_from(found).map_err(|v| {
            bad(format!(
                "{rule} names {} ports ({}); a mirrored pair names exactly two",
                v.len(),
                v.join(", ")
            ))
        })?;
        mirrors.push(Mirror { a, b });
    }
    let pairs: Vec<(String, Vec<String>)> = mirrors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            (
                format!("mirrored pair {}", i + 1),
                vec![m.a.clone(), m.b.clone()],
            )
        })
        .collect();
    once_per_kind(
        "mirrored pair",
        pairs.iter().map(|(l, v)| (l.clone(), &v[..])),
    )?;

    let mut excluded = Vec::with_capacity(file.excluded.len());
    for (i, e) in file.excluded.iter().enumerate() {
        let rule = format!("excluded interval {}", i + 1);
        excluded.push(interval(e.edge, e.from_um, e.to_um, units, &rule)?);
    }

    let mut layers = Vec::with_capacity(file.layers.len());
    for (i, l) in file.layers.iter().enumerate() {
        let rule = format!("layer rule {}", i + 1);
        if l.layers.is_empty() {
            return Err(bad(format!("{rule} names no layer")));
        }
        if let Some(twice) = l
            .layers
            .iter()
            .enumerate()
            .find_map(|(k, n)| l.layers[..k].contains(n).then_some(n))
        {
            return Err(bad(format!("{rule} names layer {twice} twice")));
        }
        let Some(geo) = geo else {
            return Err(Diagnostic::new(
                codes::NO_GEOMETRY,
                format!(
                    "{rule} chooses pin layers, and the design has no pin layer lists; run floorplan.init first or give the geometry table"
                ),
            ));
        };
        if let Some(name) = l
            .layers
            .iter()
            .find(|n| !geo.horizontal.contains(n) && !geo.vertical.contains(n))
        {
            return Err(Diagnostic::new(
                codes::LAYER_NOT_LISTED,
                format!(
                    "{rule} names {name}, which is in neither pin layer list (io_layers_horizontal: {}; io_layers_vertical: {}); add it to a list or drop it from the rule",
                    geo.horizontal.join(", "),
                    geo.vertical.join(", ")
                ),
            ));
        }
        layers.push(LayerRule {
            ports: targets(&l.ports, &l.groups, &defined, ports, &names, &rule)?,
            layers: l.layers.clone(),
        });
    }
    once_per_kind(
        "layer rule",
        layers
            .iter()
            .enumerate()
            .map(|(i, l)| (format!("layer rule {}", i + 1), &l.ports[..])),
    )?;

    let rules = PortRules {
        groups,
        regions,
        mirrors,
        excluded,
        layers,
    };
    contradictions(&rules, geo)?;
    Ok(Built {
        geometry,
        rules,
        notes,
    })
}

/// Checks the rules against each other (`PIN0014`).
///
/// # Errors
/// `PIN0014` for the first contradiction.
#[allow(clippy::too_many_lines, reason = "one check per kind of contradiction")]
pub fn contradictions(rules: &PortRules, geo: Option<&PinRequest>) -> Result<(), Diagnostic> {
    let clash = |msg: String| Diagnostic::new(codes::CONTRADICTION, msg);
    let region_of: BTreeMap<&str, usize> = rules
        .regions
        .iter()
        .enumerate()
        .flat_map(|(i, r)| r.ports.iter().map(move |p| (p.as_str(), i)))
        .collect();
    let group_of: BTreeMap<&str, usize> = rules
        .groups
        .iter()
        .enumerate()
        .flat_map(|(i, g)| g.ports.iter().map(move |p| (p.as_str(), i)))
        .collect();
    // An interval that the excluded intervals of its edge cover.
    for (i, r) in rules.regions.iter().enumerate() {
        let iv = r.interval;
        let mut cover: Vec<&Interval> = rules
            .excluded
            .iter()
            .filter(|e| e.edge == iv.edge)
            .collect();
        cover.sort_by_key(|e| e.from);
        let mut reach = iv.from;
        for e in cover {
            if e.from <= reach && e.to >= reach {
                reach = e.to + 1;
            }
        }
        if reach > iv.to {
            return Err(clash(format!(
                "edge interval rule {} ({iv}) lies inside the excluded intervals of its edge; no pin fits it; shrink an excluded interval or move the rule",
                i + 1
            )));
        }
    }
    // An interval on an edge with none of the layers of the port's layer rule.
    if let Some(geo) = geo {
        for (li, l) in rules.layers.iter().enumerate() {
            for p in &l.ports {
                let Some(&ri) = region_of.get(p.as_str()) else {
                    continue;
                };
                let edge = rules.regions[ri].interval.edge;
                let list = if edge.along_x() {
                    &geo.vertical
                } else {
                    &geo.horizontal
                };
                if !l.layers.iter().any(|x| list.contains(x)) {
                    return Err(clash(format!(
                        "port {p} is in edge interval rule {} on the {} edge, whose layers are {}, and in layer rule {}, which allows {} only; change the layers or the edge",
                        ri + 1,
                        edge_name(edge),
                        list.join(", "),
                        li + 1,
                        l.layers.join(", ")
                    )));
                }
            }
        }
    }
    // The members of a group in intervals on different edges.
    for g in &rules.groups {
        let mut edges = BTreeMap::new();
        for p in &g.ports {
            if let Some(&ri) = region_of.get(p.as_str()) {
                edges
                    .entry(rules.regions[ri].interval.edge)
                    .or_insert(p.as_str());
            }
        }
        if edges.len() > 1 {
            let list: Vec<String> = edges
                .iter()
                .map(|(e, p)| format!("{p} on the {} edge", edge_name(*e)))
                .collect();
            return Err(clash(format!(
                "group {} is placed on one edge, and its ports are in edge intervals of different edges ({}); put the group in one interval",
                g.name,
                list.join(", ")
            )));
        }
    }
    // Mirrored pairs: one group, or intervals not on opposite edges.
    for (mi, m) in rules.mirrors.iter().enumerate() {
        if let (Some(ga), Some(gb)) = (group_of.get(m.a.as_str()), group_of.get(m.b.as_str()))
            && ga == gb
        {
            return Err(clash(format!(
                "mirrored pair {} ({}, {}) needs opposite edges, and both ports are in group {}, which is on one edge; drop one from the group or the pair",
                mi + 1,
                m.a,
                m.b,
                rules.groups[*ga].name
            )));
        }
        if let (Some(&ra), Some(&rb)) = (region_of.get(m.a.as_str()), region_of.get(m.b.as_str())) {
            let (ea, eb) = (
                rules.regions[ra].interval.edge,
                rules.regions[rb].interval.edge,
            );
            if opposite(ea) != eb {
                return Err(clash(format!(
                    "mirrored pair {} needs opposite edges, and {} is in an interval of the {} edge, {} of the {} edge; move one interval",
                    mi + 1,
                    m.a,
                    edge_name(ea),
                    m.b,
                    edge_name(eb)
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
