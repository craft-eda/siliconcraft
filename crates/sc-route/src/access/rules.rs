//! The rule interface of pin access: one check over a small layout, answered by `sc-drc`.
//!
//! A check is a few shapes with owners, of which some are placed by this check (routed) and the
//! rest are fixed. Shapes of one owner that touch on a layer form a polygon; a pair of fixed
//! shapes is not checked; a shape rule needs a part of the polygon to be routed. That is a region
//! check of `sc_drc::Engine` in `Scope::Routed`, so [`DrcRules`] builds one engine per check over
//! a shared `Tech` and there is no second implementation of any rule. Minimum area and minimum
//! enclosed area are left out: the detailed router extends a wire to meet them, and they are not
//! among the rules `FastPass` checks for pin access `[@fastpass24, p. 1567]`. The manufacturing
//! grid is left out too: a check runs in the frame of a cell, and points are snapped to the grid
//! of the design when they are made.

use std::sync::Arc;

use craft_core::geom::{Dbu, Rect};
use craft_db::library::LayerKind;
use sc_drc::rules::Axis;
use sc_drc::{Class, Engine, Owner, Rule, Scope, Shape, Tech};

use super::geom::grow;

/// The owner of the obstructions of a cell in a check, in the low bits of [`Item::owner`].
pub const OWNER_OBS: u32 = 0x000F_FFFE;
/// The owner of the fixed shapes of the design in a check.
pub const OWNER_CONTEXT: u32 = 0x000F_FFFF;

/// A shape of a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Item {
    /// The layer.
    pub layer: u16,
    /// Who the shape belongs to: shapes of one owner are connected when they touch.
    pub owner: u32,
    /// The rectangle.
    pub rect: Rect,
    /// True for a shape the check places (a via, a stub); false for a fixed shape.
    pub routed: bool,
}

/// A broken rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The rule.
    pub rule: Rule,
    /// The layer it was found on.
    pub layer: u16,
}

/// The rule queries and checks pin access asks for.
pub trait AccessRules: Sync {
    /// The largest distance at which a shape on `layer` can break a rule with another shape:
    /// anything farther is not passed to a check.
    fn reach(&self, layer: u16) -> Dbu;

    /// The other layers whose shapes a rule relates to shapes on `layer`: the cut layers with
    /// a `LAYER` spacing table with it.
    fn partners(&self, layer: u16) -> [Option<u16>; 2] {
        let _ = layer;
        [None, None]
    }

    /// The first broken rule that involves a routed item of `items`, or `None`. The answer
    /// depends only on the set of items.
    fn first_violation(&self, items: &[Item]) -> Option<Hit>;
}

/// `layer` and its [`AccessRules::partners`]: the layers whose shapes a check of a shape on
/// `layer` reads.
pub(crate) fn layers_near(rules: &dyn AccessRules, layer: u16) -> impl Iterator<Item = u16> {
    std::iter::once(layer).chain(rules.partners(layer).into_iter().flatten())
}

/// The rules of the rule engine, one small engine per check.
#[derive(Clone, Debug)]
pub struct DrcRules {
    tech: Arc<Tech>,
}

impl DrcRules {
    /// The checks under `tech`. Access points are chosen before the routes exist, so the
    /// checks are those of a partial layout ([`Tech::for_partial_layout`]).
    #[must_use]
    pub fn new(tech: Tech) -> DrcRules {
        DrcRules {
            tech: Arc::new(tech.for_partial_layout()),
        }
    }
}

impl DrcRules {
    /// `items` with the metal that the router adds above an access via for the line end
    /// enclosure rules of the upper layer ([`Tech::line_end_metal`]), so the check sees the
    /// longer end. `None` when nothing is added.
    fn line_ends(&self, items: &[Item]) -> Option<Vec<Item>> {
        if !self.tech.has_line_end_enclosure() {
            return None;
        }
        let holds = |m: Rect, c: Rect| {
            m.lo.x <= c.lo.x && m.lo.y <= c.lo.y && m.hi.x >= c.hi.x && m.hi.y >= c.hi.y
        };
        let mut more = Vec::new();
        for c in items.iter().filter(|c| c.routed) {
            let cut = usize::from(c.layer);
            if self.tech.layers.get(cut).map(|t| t.kind) != Some(LayerKind::Cut) {
                continue;
            }
            let Some(above) = self.tech.cut_neighbours(cut).1 else {
                continue;
            };
            let along = Axis::along(self.tech.layers[above].horizontal);
            for pad in items.iter().filter(|m| {
                m.routed
                    && usize::from(m.layer) == above
                    && m.owner == c.owner
                    && holds(m.rect, c.rect)
            }) {
                let rect = self
                    .tech
                    .line_end_metal(above, cut, c.rect, pad.rect, along, &|_| false);
                if rect != pad.rect {
                    more.push(Item { rect, ..*pad });
                }
            }
        }
        if more.is_empty() {
            return None;
        }
        more.extend_from_slice(items);
        more.sort_unstable();
        more.dedup();
        Some(more)
    }
}

fn owner_of(o: u32) -> Owner {
    // Owners are per check; the upper bits keep the two cells of a neighbour check apart.
    match o & 0x000F_FFFF {
        OWNER_OBS => Owner::Obstruction(o),
        OWNER_CONTEXT => Owner::Blockage(o),
        _ => Owner::Pin(0, o),
    }
}

impl AccessRules for DrcRules {
    fn reach(&self, layer: u16) -> Dbu {
        self.tech.halo(usize::from(layer))
    }

    fn partners(&self, layer: u16) -> [Option<u16>; 2] {
        self.tech
            .cut_partners(layer.into())
            .map(|l| l.and_then(|l| u16::try_from(l).ok()))
    }

    fn first_violation(&self, items: &[Item]) -> Option<Hit> {
        let ended = self.line_ends(items);
        let items = ended.as_deref().unwrap_or(items);
        let first = items.first()?;
        let mut area = first.rect;
        let shapes: Vec<Shape> = items
            .iter()
            .map(|i| {
                area = area.union(&i.rect);
                Shape {
                    layer: i.layer,
                    owner: owner_of(i.owner),
                    rect: i.rect,
                    class: if i.routed {
                        Class::Routed
                    } else {
                        Class::Fixed
                    },
                    mask: None,
                }
            })
            .collect();
        // The build has no error today; a check that cannot answer does not pass a point.
        let Ok((engine, _)) = Engine::build(Arc::clone(&self.tech), shapes, Scope::Routed) else {
            return Some(Hit {
                rule: Rule::Short,
                layer: first.layer,
            });
        };
        // Half open, so grown past the last edge: every owning point lies inside.
        engine
            .check_region(grow(area, 1))
            .into_iter()
            .find(|v| {
                !matches!(
                    v.rule,
                    Rule::MinArea | Rule::MinEnclosedArea | Rule::OffGrid
                )
            })
            .map(|v| Hit {
                rule: v.rule,
                layer: v.layer,
            })
    }
}
