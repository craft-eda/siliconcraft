//! What the canvas, the fetcher and picking read from the state of the Layers tab.

use super::{Classes, Fill, LayerState, What};
use crate::tiles::gpu::SLOTS;
use sc_tiles::Kind;
use std::collections::{BTreeMap, BTreeSet};

/// The projection of [`LayerState`]: the old switches, set once per frame from the one state.
#[derive(Clone, Debug, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per thing the panel controls"
)]
pub struct Projection {
    /// The drawn kinds by slot (the placement rows).
    pub mask: [bool; SLOTS],
    /// The kinds that picking and snapping see, by slot.
    pub pick_mask: [bool; SLOTS],
    /// The technology layers that are drawn (and fetched).
    pub tech_on: BTreeSet<u16>,
    /// The kinds switched off on a layer.
    pub tech_off: BTreeSet<(u16, Kind)>,
    /// The layers that picking and snapping ignore.
    pub unpick: BTreeSet<u16>,
    /// The kinds of a layer that picking and snapping ignore.
    pub unpick_kinds: BTreeSet<(u16, Kind)>,
    pub classes: Classes,
    /// Layers with dense dots.
    pub dense_dots: BTreeSet<u16>,
    /// The fill opacity of a technology layer in percent, when it is not the default.
    pub opacity: BTreeMap<u16, u8>,
    pub instance_names: bool,
    pub macro_names: bool,
    pub drc: bool,
    /// The markers can be picked (the selectable column of the row).
    pub drc_pick: bool,
    /// The rule kinds whose markers cannot be picked.
    pub drc_unpick_rules: BTreeSet<String>,
    pub drc_off_rules: BTreeSet<String>,
    pub cts: bool,
    pub cts_off: BTreeSet<String>,
    pub sinks: bool,
    pub path: bool,
    /// The path can be picked.
    pub path_pick: bool,
    pub fly: bool,
    /// The route map is drawn, with the mode of its chosen row and the layers that are on.
    pub route: bool,
    pub route_mode: sc_tiles::heat::HeatMode,
    pub route_mask: u64,
}

impl Projection {
    /// A marker of rule `rule` can be picked: the markers are drawn, selectable, and so is the
    /// rule. The one place the pick of a marker asks (as `Visibility::pickable` is for tiles).
    #[must_use]
    pub fn marker_pickable(&self, rule: &str) -> bool {
        self.drc && self.drc_pick && !self.drc_unpick_rules.contains(rule)
    }

    /// The timing path can be picked: it is drawn and selectable.
    #[must_use]
    pub fn path_pickable(&self) -> bool {
        self.path && self.path_pick
    }

    /// What is drawn and what picking and snapping see.
    #[must_use]
    pub fn visibility(&self) -> crate::tiles::Visibility {
        crate::tiles::Visibility {
            mask: self.mask,
            tech_on: self.tech_on.clone(),
            tech_off: self.tech_off.clone(),
            signal: self.classes.signal,
            power: self.classes.power,
            obstructions: self.classes.obstructions,
            pick_mask: self.pick_mask,
            unpick: self.unpick.clone(),
            unpick_kinds: self.unpick_kinds.clone(),
        }
    }
}

impl LayerState {
    /// The projection: what is drawn follows the solo (only the soloed row is drawn).
    #[must_use]
    pub fn project(&self) -> Projection {
        let mut p = Projection {
            // The kinds with no row of their own (wires, vias, obstructions) follow their layers.
            mask: [true; SLOTS],
            pick_mask: [true; SLOTS],
            tech_on: BTreeSet::new(),
            tech_off: BTreeSet::new(),
            unpick: BTreeSet::new(),
            unpick_kinds: BTreeSet::new(),
            classes: self.classes,
            dense_dots: BTreeSet::new(),
            opacity: BTreeMap::new(),
            instance_names: false,
            macro_names: false,
            drc: false,
            drc_pick: true,
            drc_unpick_rules: BTreeSet::new(),
            drc_off_rules: BTreeSet::new(),
            route: false,
            route_mode: sc_tiles::heat::HeatMode::Use,
            route_mask: sc_tiles::heat::ALL_LAYERS,
            cts: false,
            cts_off: BTreeSet::new(),
            sinks: true,
            path: false,
            path_pick: true,
            fly: false,
        };
        for g in &self.groups {
            for i in &g.items {
                let drawn = self.drawn(i);
                match &i.what {
                    // Placement Pins is a class row over the Pins kind of each layer: it has
                    // no slot of its own.
                    What::Place(Kind::Pins) => {}
                    What::Place(k) => {
                        if let Some(s) = crate::tiles::slot_of(*k) {
                            p.mask[s] = drawn;
                            p.pick_mask[s] = i.s;
                        }
                    }
                    What::Labels => {
                        p.instance_names = drawn && i.subs.first().is_some_and(|s| s.v);
                        p.macro_names = drawn && i.subs.get(1).is_some_and(|s| s.v);
                    }
                    What::Tech(grp) => {
                        if drawn {
                            p.tech_on.insert(*grp);
                        }
                        if !i.s {
                            p.unpick.insert(*grp);
                        }
                        for s in &i.subs {
                            if let Some(k) = s.kind {
                                if !s.v {
                                    p.tech_off.insert((*grp, k));
                                }
                                if !s.s {
                                    p.unpick_kinds.insert((*grp, k));
                                }
                            }
                        }
                        if i.fill == Fill::Dots {
                            p.dense_dots.insert(*grp);
                        }
                        if i.opacity != crate::view_style::default_opacity(i.cut) {
                            p.opacity.insert(*grp, i.opacity);
                        }
                    }
                    What::Drc => {
                        p.drc = drawn;
                        p.drc_pick = i.s;
                        for s in i.subs.iter().filter(|s| !s.s) {
                            p.drc_unpick_rules.insert(s.key.clone());
                        }
                        for s in i.subs.iter().filter(|s| !s.v) {
                            p.drc_off_rules.insert(s.key.clone());
                        }
                    }
                    What::ClockTree => {
                        p.cts = drawn;
                        for s in &i.subs {
                            if s.key == "sinks" {
                                p.sinks = s.v;
                            } else if !s.v {
                                p.cts_off.insert(s.key.clone());
                            }
                        }
                    }
                    What::Path => {
                        p.path = drawn;
                        p.path_pick = i.s;
                    }
                    What::FlyLines => p.fly = drawn,
                    What::RouteMap => route_of(i, &mut p, drawn),
                }
            }
        }
        p
    }
}

/// The route map row: whether it is drawn, its chosen mode and the layers that are on (a bit
/// each). With no layer row yet every layer is on.
fn route_of(i: &super::Item, p: &mut Projection, drawn: bool) {
    p.route = drawn;
    if let Some(m) = super::ROUTE_MODES
        .iter()
        .find(|m| i.subs.iter().any(|s| s.v && s.key == m.0))
    {
        p.route_mode = m.2;
    }
    let layers: Vec<(usize, bool)> = i
        .subs
        .iter()
        .filter_map(|s| s.key.strip_prefix("layer:")?.parse().ok().map(|l| (l, s.v)))
        .collect();
    if !layers.is_empty() {
        p.route_mask = layers
            .iter()
            .filter(|(_, v)| *v)
            .fold(0, |m, (l, _)| m | 1u64 << (*l).min(63));
    }
}
