//! The port rules: what a person decides about single ports, stored in the design.
//!
//! The rule kinds are an edge interval per port or group ([`Region`]), groups placed together,
//! optionally in order ([`Group`]), mirrored pairs ([`Mirror`]), excluded edge intervals and a
//! layer choice per port or group ([`LayerRule`]) from the pin layer lists. The minimum spacing
//! is the `io_min_spacing_tracks` rule of the pin geometry ([`crate::PinRequest`]).
//!
//! An interval is in DBU along its edge, measured from the lower-left corner of the boundary:
//! along x on the bottom and top edges and along y on the left and right edges, both ends
//! included. Ports are named by their
//! name (`name[bit]` for a bit of a vector port), so compaction leaves the rules valid; the
//! file patterns are expanded when the rules are set.
//!
//! [`bind`] ties the rules to a design (port indices, layer IDs, a boundary) as [`Bound`],
//! which the steps that place pins (`floorplan.init`, the slot assignment, pins that move in
//! global placement) and [`crate::check()`] share: [`Bound::allows`] is the test of one pin in
//! one slot, [`Bound::free_slots`] the slots that the excluded intervals and fixed pins leave.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use craft_core::id::LayerId;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::codes;
use crate::rules::PinRules;
use crate::slots::{Edge, Slot, SlotGrid, along};

/// An interval of an edge in DBU from the lower-left corner of the boundary, both ends
/// included; `0 <= from < to`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    /// The edge.
    pub edge: Edge,
    /// The start along the edge.
    pub from: i64,
    /// The end along the edge.
    pub to: i64,
}

impl Interval {
    /// The interval with absolute ends on `boundary`.
    #[must_use]
    pub fn on(&self, boundary: Rect) -> Interval {
        let base = if self.edge.along_x() {
            i64::from(boundary.lo.x)
        } else {
            i64::from(boundary.lo.y)
        };
        Interval {
            edge: self.edge,
            from: base + self.from,
            to: base + self.to,
        }
    }

    /// Whether `pos` (absolute, on the same edge) is inside, ends included.
    #[must_use]
    pub fn contains(&self, edge: Edge, pos: i64) -> bool {
        self.edge == edge && pos >= self.from && pos <= self.to
    }
}

impl std::fmt::Display for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} edge from {} to {} DBU",
            edge_name(self.edge),
            self.from,
            self.to
        )
    }
}

/// The name of an edge in lower case.
#[must_use]
pub fn edge_name(edge: Edge) -> &'static str {
    match edge {
        Edge::Bottom => "bottom",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Left => "left",
    }
}

/// The edge across the boundary.
#[must_use]
pub fn opposite(edge: Edge) -> Edge {
    match edge {
        Edge::Bottom => Edge::Top,
        Edge::Top => Edge::Bottom,
        Edge::Left => Edge::Right,
        Edge::Right => Edge::Left,
    }
}

/// Ports placed together on one edge, optionally in list order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The name, unique among the groups.
    pub name: String,
    /// The ports, in order.
    pub ports: Vec<String>,
    /// Whether the pins follow the list order counter-clockwise.
    pub ordered: bool,
}

/// Ports kept inside an edge interval.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// The ports.
    pub ports: Vec<String>,
    /// The interval.
    pub interval: Interval,
}

/// Two ports on opposite edges at the same position along the edge.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Mirror {
    /// The first port.
    pub a: String,
    /// The second port.
    pub b: String,
}

/// Ports kept on some of the pin layers.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LayerRule {
    /// The ports.
    pub ports: Vec<String>,
    /// The layers, each in a pin layer list.
    pub layers: Vec<String>,
}

/// The port rules of a design.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct PortRules {
    /// The groups.
    pub groups: Vec<Group>,
    /// The edge intervals of ports.
    pub regions: Vec<Region>,
    /// The mirrored pairs.
    pub mirrors: Vec<Mirror>,
    /// The intervals that hold no pin.
    pub excluded: Vec<Interval>,
    /// The layer rules.
    pub layers: Vec<LayerRule>,
}

impl PortRules {
    /// Whether a rule names single ports (a group, an interval, a pair or a layer rule).
    #[must_use]
    pub fn has_port_rules(&self) -> bool {
        !(self.groups.is_empty()
            && self.regions.is_empty()
            && self.mirrors.is_empty()
            && self.layers.is_empty())
    }

    /// The counts of the rules that name single ports, for a message.
    #[must_use]
    pub fn counts(&self) -> String {
        format!(
            "{} groups, {} edge intervals, {} mirrored pairs, {} layer rules",
            self.groups.len(),
            self.regions.len(),
            self.mirrors.len(),
            self.layers.len()
        )
    }

    /// Checks the values and the references inside the rules, as a stored record must hold
    /// them.
    ///
    /// # Errors
    /// The first rule that fails.
    pub fn validate(&self) -> Result<(), String> {
        let ok = |iv: &Interval| iv.from >= 0 && iv.from < iv.to;
        let mut names = BTreeSet::new();
        for g in &self.groups {
            if g.name.is_empty() || !names.insert(g.name.as_str()) || g.ports.is_empty() {
                return Err(format!("has a bad group `{}`", g.name));
            }
        }
        if self
            .regions
            .iter()
            .any(|r| !ok(&r.interval) || r.ports.is_empty())
            || !self.excluded.iter().all(ok)
        {
            return Err("has an empty interval or interval rule".to_owned());
        }
        if self.mirrors.iter().any(|m| m.a == m.b) {
            return Err("has a mirrored pair of one port".to_owned());
        }
        if self
            .layers
            .iter()
            .any(|l| l.ports.is_empty() || l.layers.is_empty())
        {
            return Err("has an empty layer rule".to_owned());
        }
        for (kind, lists) in [
            (
                "group",
                self.groups.iter().map(|g| &g.ports[..]).collect::<Vec<_>>(),
            ),
            (
                "interval rule",
                self.regions.iter().map(|r| &r.ports[..]).collect(),
            ),
            (
                "layer rule",
                self.layers.iter().map(|r| &r.ports[..]).collect(),
            ),
        ] {
            let mut seen = BTreeSet::new();
            for p in lists.into_iter().flatten() {
                if !seen.insert(p.as_str()) {
                    return Err(format!("names port `{p}` in two of kind {kind}"));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for m in &self.mirrors {
            if !seen.insert(m.a.as_str()) || !seen.insert(m.b.as_str()) {
                return Err("names a port in two mirrored pairs".to_owned());
            }
        }
        Ok(())
    }
}

/// The rule of one port in a [`Bound`]: the index of its group, interval rule, mirrored pair
/// and layer rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortRule {
    /// The group.
    pub group: Option<u32>,
    /// The interval rule.
    pub region: Option<u32>,
    /// The mirrored pair.
    pub mirror: Option<u32>,
    /// The layer rule.
    pub layers: Option<u32>,
}

/// A group of a [`Bound`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundGroup {
    /// The name.
    pub name: String,
    /// The port indices, in list order.
    pub ports: Vec<usize>,
    /// Whether the list order holds.
    pub ordered: bool,
}

/// The port rules tied to a design: ports by index in the port list given to [`bind`], layers
/// by ID, intervals with absolute ends on the boundary.
#[derive(Clone, Debug)]
pub struct Bound {
    /// The boundary.
    pub boundary: Rect,
    /// The rule of each port, by port index. Sized by the ports, which the steps that use it
    /// visit anyway.
    pub port_rules: Vec<PortRule>,
    /// The groups.
    pub groups: Vec<BoundGroup>,
    /// The intervals of the interval rules, absolute.
    pub regions: Vec<Interval>,
    /// The ports of each interval rule.
    pub region_ports: Vec<Vec<usize>>,
    /// The excluded intervals, absolute.
    pub excluded: Vec<Interval>,
    /// The mirrored pairs.
    pub mirrors: Vec<(usize, usize)>,
    /// The layers of each layer rule.
    pub layer_sets: Vec<Vec<LayerId>>,
}

/// A pin of a port: its port index, point and layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinAt {
    /// The port index in the list given to [`bind`].
    pub port: usize,
    /// The point.
    pub at: craft_core::geom::Point,
    /// The layer, `None` for a pin without one.
    pub layer: Option<LayerId>,
    /// The shape relative to the point, `None` for a pin without one.
    pub shape: Option<craft_core::geom::Rect>,
}

/// Ties `rules` to the ports `ports` (names, by index), the pin geometry `geo` and the
/// boundary.
///
/// # Errors
/// `PIN0009` for a port name not in `ports`; `PIN0013` for a layer not in the layer lists of
/// `geo`.
pub fn bind(
    rules: &PortRules,
    geo: &PinRules,
    boundary: Rect,
    ports: &[String],
) -> Result<Bound, Diagnostic> {
    let index: HashMap<&str, usize> = ports
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let find = |name: &str, rule: &dyn Fn() -> String| {
        index.get(name).copied().ok_or_else(|| {
            Diagnostic::new(
                codes::UNKNOWN_PORT,
                format!(
                    "{} names port {name}, which the top module does not have; set the pin rules again",
                    rule()
                ),
            )
        })
    };
    let mut port_rules = vec![PortRule::default(); ports.len()];
    let idx = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
    let mut groups = Vec::with_capacity(rules.groups.len());
    for (gi, g) in rules.groups.iter().enumerate() {
        let mut members = Vec::with_capacity(g.ports.len());
        for p in &g.ports {
            let i = find(p, &|| format!("group {}", g.name))?;
            port_rules[i].group = Some(idx(gi));
            members.push(i);
        }
        groups.push(BoundGroup {
            name: g.name.clone(),
            ports: members,
            ordered: g.ordered,
        });
    }
    let mut region_ports = Vec::with_capacity(rules.regions.len());
    for (ri, r) in rules.regions.iter().enumerate() {
        let mut members = Vec::with_capacity(r.ports.len());
        for p in &r.ports {
            let i = find(p, &|| format!("edge interval rule {}", ri + 1))?;
            port_rules[i].region = Some(idx(ri));
            members.push(i);
        }
        region_ports.push(members);
    }
    let mut mirrors = Vec::with_capacity(rules.mirrors.len());
    for (mi, m) in rules.mirrors.iter().enumerate() {
        let label = || format!("mirrored pair {}", mi + 1);
        let (a, b) = (find(&m.a, &label)?, find(&m.b, &label)?);
        port_rules[a].mirror = Some(idx(mi));
        port_rules[b].mirror = Some(idx(mi));
        mirrors.push((a, b));
    }
    let mut layer_sets = Vec::with_capacity(rules.layers.len());
    for (li, l) in rules.layers.iter().enumerate() {
        let mut set = Vec::with_capacity(l.layers.len());
        for name in &l.layers {
            set.push(geo.layer_id(name).ok_or_else(|| not_listed(name, geo))?);
        }
        for p in &l.ports {
            let i = find(p, &|| format!("layer rule {}", li + 1))?;
            port_rules[i].layers = Some(idx(li));
        }
        layer_sets.push(set);
    }
    Ok(Bound {
        boundary,
        port_rules,
        groups,
        regions: rules
            .regions
            .iter()
            .map(|r| r.interval.on(boundary))
            .collect(),
        region_ports,
        excluded: rules.excluded.iter().map(|e| e.on(boundary)).collect(),
        mirrors,
        layer_sets,
    })
}

fn not_listed(name: &str, geo: &PinRules) -> Diagnostic {
    Diagnostic::new(
        codes::LAYER_NOT_LISTED,
        format!(
            "a layer rule names {name}, which is in neither pin layer list (io_layers_horizontal: {}; io_layers_vertical: {}); add it to a list or drop it from the rule",
            geo.layer_names(Edge::Left),
            geo.layer_names(Edge::Bottom)
        ),
    )
}

impl Bound {
    /// The excluded interval that holds `pos` on `edge`, if any.
    #[must_use]
    pub fn excluded_at(&self, edge: Edge, pos: i64) -> Option<&Interval> {
        self.excluded.iter().find(|e| e.contains(edge, pos))
    }

    /// Whether port `port` may have its pin in `slot`: outside every excluded interval, inside
    /// the interval of its interval rule and on a layer of its layer rule. Groups and mirrored
    /// pairs relate two pins and are not part of this test.
    #[must_use]
    pub fn allows(&self, port: usize, slot: &Slot) -> bool {
        let pos = SlotGrid::along(slot);
        if self.excluded_at(slot.edge, pos).is_some() {
            return false;
        }
        let Some(rule) = self.port_rules.get(port) else {
            return true;
        };
        if let Some(r) = rule.region
            && !self.regions[r as usize].contains(slot.edge, pos)
        {
            return false;
        }
        if let Some(l) = rule.layers
            && !self.layer_sets[l as usize].contains(&slot.layer)
        {
            return false;
        }
        true
    }

    /// The indices of the slots of `grid` outside every excluded interval and farther than
    /// the minimum spacing of their layer from each fixed pin of that layer on their edge, in
    /// index order. The slots are tested in parallel; the list is the size of the grid.
    #[must_use]
    pub fn free_slots(&self, grid: &SlotGrid, geo: &PinRules, fixed: &[PinAt]) -> Vec<u64> {
        let mut held: BTreeMap<(Edge, LayerId), Vec<i64>> = BTreeMap::new();
        for p in fixed {
            let (Some(edge), Some(layer)) = (crate::slots::edge_of(self.boundary, p.at), p.layer)
            else {
                continue;
            };
            held.entry((edge, layer))
                .or_default()
                .push(along(edge, p.at));
        }
        for v in held.values_mut() {
            v.sort_unstable();
        }
        (0..grid.len())
            .into_par_iter()
            .filter(|&i| {
                let Some(s) = grid.get(i) else { return false };
                let pos = SlotGrid::along(&s);
                if self.excluded_at(s.edge, pos).is_some() {
                    return false;
                }
                let Some(v) = held.get(&(s.edge, s.layer)) else {
                    return true;
                };
                let min = geo.min_distance(s.edge, s.layer);
                let k = v.partition_point(|&x| x < pos);
                let near = |j: usize| v.get(j).is_some_and(|&x| (x - pos).abs() < min);
                !(near(k) || (k > 0 && near(k - 1)))
            })
            .collect()
    }

    /// Checks that each interval rule has as many slots as ports: the slots of `grid` on its
    /// edge inside it, outside the excluded intervals, on a layer one of its ports may use.
    ///
    /// # Errors
    /// `PIN0016` for the first interval rule with fewer slots than ports.
    pub fn check_region_slots(&self, grid: &SlotGrid, geo: &PinRules) -> Result<(), Diagnostic> {
        let counts: Vec<u64> = self
            .regions
            .par_iter()
            .zip(&self.region_ports)
            .map(|(iv, ports)| {
                let mut any_layer = false;
                let mut layers = BTreeSet::new();
                for &p in ports {
                    match self.port_rules[p].layers {
                        Some(l) => layers.extend(self.layer_sets[l as usize].iter().copied()),
                        None => any_layer = true,
                    }
                }
                slots_on(grid, iv.edge)
                    .filter(|s| {
                        let pos = SlotGrid::along(s);
                        iv.contains(s.edge, pos)
                            && self.excluded_at(s.edge, pos).is_none()
                            && (any_layer || layers.contains(&s.layer))
                    })
                    .count() as u64
            })
            .collect();
        for (ri, (n, ports)) in counts.iter().zip(&self.region_ports).enumerate() {
            let want = ports.len() as u64;
            if *n < want {
                return Err(Diagnostic::new(
                    codes::REGION_SLOTS,
                    format!(
                        "edge interval rule {} ({}) has {want} ports and {n} slots on the layers they may use ({}), outside the excluded intervals, at a spacing of {} tracks; widen the interval, add layers, lower io_min_spacing_tracks or move ports to another rule",
                        ri + 1,
                        self.regions[ri],
                        geo.layer_names(self.regions[ri].edge),
                        geo.slots.min_tracks
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// The slots of `edge`, in index order.
fn slots_on(grid: &SlotGrid, edge: Edge) -> impl Iterator<Item = Slot> + '_ {
    let start: u64 = Edge::ALL
        .iter()
        .take_while(|&&e| e != edge)
        .map(|&e| grid.count(e))
        .sum();
    (start..start + grid.count(edge)).filter_map(|i| grid.get(i))
}

#[cfg(test)]
mod tests;
