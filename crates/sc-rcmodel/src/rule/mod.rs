//! The reference rule: from a file to the capacitance and the resistance of a piece of wire.
//!
//! [`Rule::new`] makes all that depends on the file only. [`Rule::prepare`] makes what depends on a wire and its
//! neighbours, and [`Rule::per_um`] answers for what is around a piece of it, as often as asked.
//!
//! All sizes are drawn, in um, after the scale of the file. The page of the rule has every step and every number;
//! the sections named here are those of that page.

mod ahead;
mod curve;
mod lack;
mod load;
mod metal;
mod next;
mod past;
mod prepared;
mod silicon;
mod solid;
mod sort;
mod strips;
mod tip;
mod walls;

use std::collections::BTreeMap;

pub use self::lack::{Kind, Lack, Marks, Where, Word};
pub use self::metal::{Rect, Scratch};
pub use self::next::Shape;
pub use self::past::NeighbourEnd;
pub use self::prepared::Prepared;
pub use self::silicon::Mask;
pub use self::walls::{AroundCut, Pin};

use self::ahead::Front;
use self::lack::{absent, at_least, at_most, number, numbers, range, size, unsolved};
use self::load::{Layer, Loader, MOST_PLACES, MOST_POINTS, NO_TIPS};
use self::metal::{Beyond, Piece};
use self::next::{Near, Question};
use self::prepared::{State, plain, span};
use self::silicon::{Both, Neighbour, by_masks, cut, rows, table, thickness, wire};
use self::solid::{same, via_layers};
use self::sort::{MOST_COMPARED, Role as Use, Sorted, Sorter, Span, Tip};
use self::tip::Targets;
use self::walls::{AskedCut, Counts, Place, Walls};
use crate::Kit;
use crate::check::SAME;
use crate::content::{
    self, Capacitor, Coefficients, Cover, CutBias, Direction, Metal, Quantity, Role, Table,
    ViaResistance, ViaValue, WireResistance, find,
};
use crate::fault::{Fault, RCM0102, RCM0107, RCM0108, RCM0109};
use crate::write::Geometry;

/// Drawn sizes that differ by less are the same.
const EQUAL: f64 = 1e-9;

/// A layer of a [`Rule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerId(u16);

/// A kind of via of a [`Rule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViaId(u16);

/// A side of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// Towards the substrate.
    Below,
    /// Away from it.
    Above,
}

/// What a coupling goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Plane {
    /// The metal of a layer.
    Layer(LayerId),
    /// The substrate.
    Ground,
}

/// A layer as the file describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerInfo {
    /// Its name.
    pub name: String,
    /// Its names in other files, by the kind of file.
    pub aliases: Vec<(String, String)>,
    /// What it is for.
    pub role: Role,
    /// The axis of its wires.
    pub direction: Direction,
    /// The smallest and the largest drawn width.
    pub width: [Option<f64>; 2],
    /// The smallest drawn spacing.
    pub spacing: f64,
    /// Its masks.
    pub masks: Vec<u32>,
    /// The mask of a shape without one.
    pub unmasked: Mask,
    /// The layer that it replaces at some places.
    pub stands_for: Option<LayerId>,
}

/// The next metal on a side of a wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beside {
    /// How far away it is.
    pub spacing: f64,
    /// How wide it is.
    pub width: f64,
    /// Its mask.
    pub mask: Mask,
}

/// A wire and its neighbours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wire {
    /// The layer.
    pub layer: LayerId,
    /// The width.
    pub width: f64,
    /// The mask.
    pub mask: Mask,
    /// What is on the left and on the right.
    pub sides: [Option<Beside>; 2],
}

/// What is on the next layer of a side.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum First<'a> {
    /// Nothing.
    Nothing,
    /// The metal there, of all nets, as it is drawn. It can lie past the piece or beside the wire, touch, and overlap.
    Metal(&'a [Shape]),
    /// The metal around several pieces of a wire, as [`Rule::next_metal`] took it last, with the place along the wire where
    /// this piece begins there. Each rectangle has its answer at its place in that list.
    Window(f64),
    /// Wires of one size and one gap that all cross, as far beside the wire and along it as metal has a say. They may be
    /// smaller than any drawn ones.
    Wires {
        /// The width.
        width: f64,
        /// The spacing from one to the next.
        spacing: f64,
        /// The masks of every second one and of those between.
        masks: [Mask; 2],
        /// Their layer.
        layer: LayerId,
    },
}

/// What is on the second layer of a side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Second<'a> {
    /// The file has no such layer.
    NoLayer,
    /// This much of a plate.
    Share(f64),
    /// This metal, of all nets.
    Metal(&'a [Rect]),
}

/// What is on the third layer of a side. What is further out does not count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Third {
    /// The file has no such layer.
    NoLayer,
    /// This much of a plate.
    Share(f64),
    /// Wires: the mean of what is there. Without a width there is nothing, and without a spacing a plate.
    Wires {
        /// The width.
        width: f64,
        /// The spacing from one to the next.
        spacing: f64,
    },
}

/// What is around a piece of a wire, below and above.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Around<'a> {
    /// On the next layers.
    pub first: [First<'a>; 2],
    /// On the second ones.
    pub second: [Second<'a>; 2],
    /// On the third ones.
    pub third: [Third; 2],
}

impl Around<'_> {
    /// Whether it matters what is on the third layer of a side. It does not behind a plate on the second one, and
    /// by at most 0.5 % of the total behind crossing wires that cover a tenth of the next one. Then a caller that
    /// does not want to look for it can say that it is a plate.
    #[must_use]
    pub fn needs_third(&self, side: Side) -> bool {
        const COVERED: f64 = 0.1;
        let up = usize::from(side == Side::Above);
        let crossed = match self.first[up] {
            First::Wires { width, spacing, .. } => width >= COVERED * (width + spacing),
            // How dense the metal is near the wire is not looked at.
            First::Nothing | First::Metal(_) | First::Window(_) => false,
        };
        let plate = match self.second[up] {
            Second::NoLayer => true,
            Second::Share(s) => s >= 1.0,
            Second::Metal(_) => false,
        };
        !(crossed || plate)
    }
}

/// The capacitance of a piece, in fF for each um.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PerUm {
    /// To the left and to the right.
    pub beside: [f64; 2],
    /// To the planes below and above, by their place in [`Rule::planes`].
    pub planes: [[f64; 4]; 2],
    /// What stands behind the numbers.
    pub marks: Marks,
}

impl PerUm {
    /// To everything.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.beside.iter().chain(self.planes.iter().flatten()).sum()
    }
}

/// The metal in front of an end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ahead {
    /// How far away it is.
    pub gap: f64,
    /// Its width.
    pub width: f64,
    /// Its mask.
    pub mask: Mask,
}

/// Which end of a piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// Where the piece starts.
    Start,
    /// Where it ends.
    End,
}

/// An end of a wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop<'a> {
    /// Where it is.
    pub at: At,
    /// The width of the metal there.
    pub width: f64,
    /// How long it has this width, seen from the end, over all pieces in line with the same two sides.
    pub run: f64,
    /// The metal in front of it, for its length.
    pub ahead: Option<Ahead>,
    /// All metal of the layer ahead of it, for its charge. The sides that face the end are where they are in silicon, and
    /// all others as drawn. What touches may come in parts.
    pub metal: &'a [Shape],
    /// Whether the neighbours to the left and to the right stop where it does. If not, they go on past it.
    pub stops: [bool; 2],
}

/// The charge of an end, in fF, beside that of the piece up to it. Each can be below 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct End {
    /// To the left and to the right.
    pub beside: [f64; 2],
    /// To the planes below and above, by their place in [`Rule::planes`].
    pub planes: [[f64; 4]; 2],
    /// What stands behind the numbers.
    pub marks: Marks,
}

impl End {
    /// To everything.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.beside.iter().chain(self.planes.iter().flatten()).sum()
    }
}

/// The length in `x` and in `y` that metal has over a cut.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Covers {
    /// Both metals.
    pub both: Option<[f64; 2]>,
    /// The upper one.
    pub upper: Option<[f64; 2]>,
}

/// Metal of a layer over that of another one, both much larger than what is between them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plates {
    /// From the top of the lower metal to the bottom of the upper one, in um.
    pub height: f64,
    /// The capacitance without edges, in fF for each um2.
    pub per_area: f64,
}

/// A via with its layers and sizes.
#[derive(Debug)]
struct Via {
    layers: [Option<usize>; 2],
    sizes: Option<Vec<[f64; 2]>>,
    resistance: Option<ViaResistance>,
    /// How its cuts move in silicon.
    bias: Option<CutBias>,
    /// What its cuts add, by pattern.
    cuts: Vec<Walls>,
}

/// A corner of a file, ready for questions. It can be shared between threads.
#[derive(Debug)]
pub struct Rule {
    layers: Vec<LayerInfo>,
    metals: Vec<Option<Metal>>,
    /// The flat dielectrics as the top and the permittivity of each, the last one without an end.
    dielectrics: Vec<[f64; 2]>,
    wires: Vec<Option<WireResistance>>,
    spans: Vec<Span>,
    models: Vec<Result<Layer, Lack>>,
    vias: Vec<Via>,
    /// For each layer, what metal ahead of an end does.
    fronts: Vec<Result<Front, Lack>>,
    capacitors: Vec<(String, Capacitor)>,
    temperature: f64,
    unused: Vec<String>,
    checks: Vec<Check>,
}

/// A pattern for a check beside the rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// The name of the pattern.
    pub pattern: String,
    /// The layer of its wire.
    pub layer: LayerId,
    /// The total by the rule over the solved one, less one.
    pub error: Result<f64, Lack>,
}

const NO_PATTERNS: Lack = absent("no patterns for the layer");

fn id(i: usize) -> LayerId {
    LayerId(u16::try_from(i).unwrap_or(u16::MAX))
}

impl Rule {
    /// Makes a corner ready. Without a name the file has to have one corner only.
    ///
    /// # Errors
    ///
    /// No such corner, or two records with the same shapes at the same points.
    pub fn new(kit: &Kit, corner: Option<&str>) -> Result<Self, Fault> {
        let c = kit.content();
        let names = || {
            let all: Vec<_> = c.corners.iter().map(|(n, _)| format!("`{n}`")).collect();
            all.join(", ")
        };
        let chosen = match (corner, c.corners.as_slice()) {
            (Some(name), _) => find(&c.corners, name),
            (None, [(_, one)]) => Some(one),
            (None, _) => None,
        };
        let no_corner = || Fault::new(RCM0107, "corners", format!("the corners are {}", names()));
        let chosen = chosen.ok_or_else(no_corner)?;
        let geometry = Geometry::new(&c.geometry, &chosen.geometry).ok_or_else(no_corner)?;
        let metal = |(name, _): &(String, content::Layer)| geometry.metal(name);
        let metals: Vec<Option<&Metal>> = c.layers.iter().map(metal).collect();
        let layers = infos(c);
        let spans: Vec<Span> = metals
            .iter()
            .map(|m| m.map_or_else(Span::default, span))
            .collect();
        let sorter = Sorter::new(c, &geometry, spans.clone());
        let fits = crate::fits(c, chosen, &mut BTreeMap::new());
        let Found {
            records,
            tips,
            ahead,
            unused,
            names,
        } = if fits {
            sort(c, chosen, &sorter)?
        } else {
            Found::default()
        };
        let loader = Loader {
            sorted: &records,
            tips: &tips,
            sorter: &sorter,
            routing: routing(&layers, &metals),
            metals: metals.clone(),
            least: layers.iter().map(|l| l.width[0].unwrap_or(0.0)).collect(),
        };
        if loader.places() > MOST_PLACES {
            let place = format!("capacitance.{}", chosen.capacitance);
            let text = format!("more than {MOST_PLACES} places in the grids of the patterns");
            return Err(Fault::new(RCM0102, &place, text));
        }
        let none = if fits {
            NO_PATTERNS
        } else {
            absent("the patterns were solved for another geometry")
        };
        let model = |i: usize| loader.layer(i).ok_or(none);
        let models: Vec<_> = (0..layers.len()).map(model).collect();
        // By layer, so that no layer looks through the points of all others.
        let mut points: BTreeMap<usize, Vec<ahead::Ahead>> = BTreeMap::new();
        for a in ahead {
            points.entry(a.of().0).or_default().push(a);
        }
        let front = |i: usize| -> Result<Front, Lack> {
            let l: &Result<Layer, Lack> = &models[i];
            let l = l.as_ref().map_err(|e| *e)?;
            let ahead = points.get(&i).map(Vec::as_slice).unwrap_or_default();
            Front::new(ahead, i, l.ends.as_ref().map_err(|e| *e)?)
        };
        let fronts = (0..layers.len()).map(front).collect();
        let set = find(&c.resistance, &chosen.resistance).ok_or_else(no_corner)?;
        let other = set.like.as_ref().and_then(|l| find(&c.resistance, l));
        let of_wire = |name: &str| {
            let own = find(&set.wires, name);
            own.or_else(|| find(&other?.wires, name)).cloned()
        };
        let of_via = |name: &str| {
            let own = find(&set.vias, name);
            own.or_else(|| find(&other?.vias, name)).cloned()
        };
        let temperature = set.nominal_temperature;
        let temperature = temperature.or_else(|| other?.nominal_temperature);
        let vias = vias((c, chosen), &geometry, (&records, &names), of_via)?;
        let mut rule = Self {
            wires: layers.iter().map(|l| of_wire(&l.name)).collect(),
            metals: metals.iter().map(|m| m.cloned()).collect(),
            dielectrics: geometry
                .dielectrics
                .iter()
                .map(|d| [d.top, d.permittivity])
                .chain([[f64::INFINITY, geometry.above]])
                .collect(),
            vias,
            fronts,
            capacitors: capacitors(c, chosen),
            temperature: temperature.unwrap_or(0.0),
            layers,
            spans,
            models,
            unused,
            checks: Vec::new(),
        };
        rule.checks = rule.check(c, chosen, &sorter);
        Ok(rule)
    }

    /// The layer with this name.
    #[must_use]
    pub fn layer(&self, name: &str) -> Option<LayerId> {
        self.layers.iter().position(|l| l.name == name).map(id)
    }

    /// All layers, in the order of the file.
    pub fn layers(&self) -> impl Iterator<Item = (LayerId, &LayerInfo)> {
        self.layers.iter().enumerate().map(|(i, l)| (id(i), l))
    }

    /// What the file says about a layer.
    #[must_use]
    pub fn info(&self, layer: LayerId) -> Option<&LayerInfo> {
        self.layers.get(usize::from(layer.0))
    }

    /// The planes of a side: up to three layers by height away from the layer, and then the ground. Nothing above is
    /// no plane.
    #[must_use]
    pub fn planes(&self, layer: LayerId, side: Side) -> [Option<Plane>; 4] {
        let all = match self.model(layer) {
            Ok(m) => m.sides[usize::from(side == Side::Above)].clone(),
            Err(_) => Vec::new(),
        };
        let ground = (side == Side::Below).then_some(Plane::Ground);
        let layers = all.into_iter().map(|l| Plane::Layer(id(l)));
        let mut layers = layers.chain(ground);
        std::array::from_fn(|_| layers.next())
    }

    /// The next routing layer below and above.
    #[must_use]
    pub fn next(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.at_place(layer, 0)
    }

    /// The second routing layer below and above.
    #[must_use]
    pub fn second(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.at_place(layer, 1)
    }

    fn at_place(&self, layer: LayerId, place: usize) -> [Option<LayerId>; 2] {
        let of = |side: usize| {
            let m = self.model(layer).ok()?;
            m.sides[side].get(place).copied().map(id)
        };
        [of(0), of(1)]
    }

    /// The third routing layer below and above.
    #[must_use]
    pub fn third(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.at_place(layer, 2)
    }

    /// How far from a wire to look for the mean of the wires on the third layer of a side, in um: to each side of
    /// its middle, and past each end of the piece. It is the height up to that layer.
    ///
    /// # Errors
    ///
    /// The file has no such layer.
    pub fn third_reach(&self, layer: LayerId, side: Side) -> Result<f64, Lack> {
        let on = self.third(layer)[usize::from(side == Side::Above)];
        let on = on.ok_or(absent("no third layer"))?;
        let [layer, on] = [layer, on].map(|l| usize::from(l.0));
        number(self.height(layer, on).ok_or(NO_PATTERNS)?)
    }

    /// How far away metal on the second layer of a side can change an answer for a wire that was prepared, in um:
    /// across the wire, from its middle, and along it, past each end of the piece. Metal further out has no say,
    /// whatever crosses the wire.
    ///
    /// # Errors
    ///
    /// Why the file does not know how such metal acts. A question with a share of a plate can still have an
    /// answer.
    pub fn second_reach(&self, p: &Prepared, side: Side) -> Result<[f64; 2], Lack> {
        let up = usize::from(side == Side::Above);
        let l = self.models.get(p.layer).ok_or(NO_PATTERNS)?;
        let l = l.as_ref().map_err(|l| *l)?;
        let second = l.second[up].as_ref().map_err(|e| *e)?;
        let [reach, spread] = second.most(&second.at(p.state.gaps));
        numbers(&[reach, spread])?;
        let on = l.sides[up].get(1).copied().ok_or(NO_PATTERNS)?;
        let height = self.height(p.layer, on).ok_or(NO_PATTERNS)?;
        // Half of a gap belongs to each of its ends, so this is as far as an end acts, and as far as the next
        // metal can hold another end back.
        Ok([load::FARTHEST * height * spread + 0.5 * reach, 0.5 * reach])
    }

    /// The patterns that this corner has no use for, by name.
    #[must_use]
    pub fn unused(&self) -> &[String] {
        &self.unused
    }

    /// The patterns for checks beside the rule. There is none when the patterns were solved for another geometry
    /// with the same shapes, whose process makes something else of a drawn wire.
    #[must_use]
    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    fn model(&self, layer: LayerId) -> Result<&Layer, Lack> {
        let found = self.models.get(usize::from(layer.0)).ok_or(NO_PATTERNS)?;
        found.as_ref().map_err(|l| *l)
    }

    fn metal(&self, layer: LayerId) -> Result<&Metal, Lack> {
        let found = self.metals.get(usize::from(layer.0));
        found
            .and_then(Option::as_ref)
            .ok_or(absent("the layer has no metal"))
    }

    fn the(&self, layer: LayerId) -> Result<&LayerInfo, Lack> {
        self.info(layer).ok_or(absent("no such layer"))
    }

    /// The mask of a shape, where the file has one for those without.
    fn mask(l: &LayerInfo, mask: Mask) -> Result<Mask, Lack> {
        if mask.is_some() || l.masks.is_empty() {
            return Ok(mask);
        }
        let none = absent("a shape has no mask on a layer with several");
        l.unmasked.map(Some).ok_or(none)
    }

    /// Checks the drawn sizes of a wire and gives its sides with their masks.
    fn drawn(&self, w: &Wire) -> Result<(Mask, silicon::Sides), Lack> {
        let l = self.the(w.layer)?;
        let narrow = l.width[0].is_some_and(|least| w.width < least - EQUAL);
        let close = |s: &Beside| s.spacing < l.spacing - EQUAL;
        if !w.width.is_finite() || w.width <= 0.0 || narrow || w.sides.iter().flatten().any(close) {
            return Err(size("a drawn size is below the smallest one"));
        }
        let mut sides = [None; 2];
        for (out, s) in sides.iter_mut().zip(w.sides) {
            if let Some(s) = s {
                if !(s.width > 0.0 && s.width.is_finite()) {
                    return Err(size("a neighbour without a width"));
                }
                let most = l.width[1].map_or(f64::INFINITY, |most| most.max(w.width));
                *out = Some(Neighbour {
                    spacing: s.spacing,
                    width: s.width.max(l.width[0].unwrap_or(0.0)).min(most),
                    mask: Self::mask(l, s.mask)?,
                });
            }
        }
        Ok((Self::mask(l, w.mask)?, sides))
    }

    /// Makes what depends on a wire and its neighbours only.
    ///
    /// # Errors
    ///
    /// Why the file has no capacitance for it.
    pub fn prepare(&self, w: &Wire, out: &mut Prepared) -> Result<(), Lack> {
        self.model(w.layer)?;
        let at = usize::from(w.layer.0);
        let metal = self.metal(w.layer)?;
        let (mask, sides) = self.drawn(w)?;
        let silicon = wire(&metal.bias, w.width, mask, sides)?;
        let mut state = State {
            width: silicon.width,
            gaps: silicon.gaps,
            ..State::default()
        };
        let spacing = |s: &Option<Neighbour>| s.map_or(f64::INFINITY, |s| s.spacing);
        let spacings = [spacing(&sides[0]), spacing(&sides[1])];
        let close = spacings[0].min(spacings[1]);
        let span = self.spans.get(at).copied().unwrap_or_default();
        let bottom_move = metal.bottom_move.as_ref();
        let bottom_move = bottom_move.filter(|_| span.bottom.abs() > 0.0);
        if let Some(t) = bottom_move {
            state.bottom = silicon::drawn(t, w.width, close)? / span.bottom;
        }
        state.has_damage = span.damage[1] > span.damage[0];
        for (i, side) in sides.iter().enumerate() {
            let half = 0.5 * silicon.gaps[i];
            if let Some(d) = metal.damage.as_ref().filter(|_| state.has_damage) {
                let here = silicon::drawn(&d.side, w.width, spacings[i])?.max(0.0);
                state.damage[i] = [f64::INFINITY, half].map(|room| {
                    let all = [span.damage[0], span.damage[1], here];
                    let [least, most, here] = all.map(|x| x.min(room));
                    if most > least {
                        (here - least) / (most - least)
                    } else {
                        0.0
                    }
                });
            }
            let Some(near) = side else {
                continue;
            };
            let (width, other) = (w.width, near.mask);
            let ours = Neighbour {
                width,
                mask,
                ..*near
            };
            let two = wire(&metal.bias, width, other, [Some(ours), None])?;
            state.neighbour[i] = (1.0 - silicon.width / two.width).clamp(-0.5, 0.5);
            if let Some(t) = bottom_move {
                state.beside[i] = silicon::beside(t, near)? / span.bottom - state.bottom;
            }
            if let Some(f) = &metal.mask_factor {
                let t = by_masks(f, mask, other)?;
                state.factor[i] = silicon::drawn(t, width, near.spacing)?.ln();
            }
        }
        let mut marks = Marks::default();
        let widest = self.the(w.layer)?.width[1];
        if widest.is_some_and(|most| w.width > most + EQUAL) {
            marks.add(Word::Wide, Where::Wire);
        }
        out.set(at, state, marks);
        Ok(())
    }

    /// The mean width and spacing in silicon of crossing wires, or `None` without any.
    fn crossing(
        &self,
        l: &Layer,
        up: usize,
        first: &First,
        marks: &mut Marks,
    ) -> Result<Option<[f64; 2]>, Lack> {
        let First::Wires {
            width,
            spacing,
            masks,
            layer,
        } = *first
        else {
            return Ok(None);
        };
        let place = [Where::Below, Where::Above][up];
        let next = l.sides[up].first().ok_or(absent("no next layer"))?;
        let info = self.the(layer)?;
        if usize::from(layer.0) != *next {
            if info.stands_for != Some(id(*next)) {
                return Err(absent("the crossing wires are not on the next layer"));
            }
            marks.add(Word::Replaced, place);
        }
        if !(width > 0.0 && spacing > 0.0 && width.is_finite() && spacing.is_finite()) {
            return Err(size("crossing wires without a size"));
        }
        let larger = (info.width[0].unwrap_or(0.0) / width).max(info.spacing / spacing);
        if larger > 1.0 + EQUAL {
            marks.add(Word::Scaled, place);
        }
        let [width, spacing] = [width, spacing].map(|x| x * larger.max(1.0));
        let bias = &self.metal(layer)?.bias;
        let [a, b] = [Self::mask(info, masks[0])?, Self::mask(info, masks[1])?];
        let one = |own, mask| {
            let side = Some(Neighbour {
                spacing,
                width,
                mask,
            });
            wire(bias, width, own, [side, side]).map(|s| s.width)
        };
        let mean = if a == b {
            one(a, a)?
        } else {
            f64::midpoint(one(a, b)?, one(b, a)?)
        };
        Ok(Some([mean, width + spacing - mean]))
    }

    /// The share of the second layer from its metal: for the coupling to it, and for what it keeps from the planes
    /// behind it.
    fn share(
        &self,
        l: &Layer,
        metal: &[Rect],
        asked: &Asked,
        p: &mut Prepared,
        scratch: &mut Scratch,
    ) -> Result<[f64; 2], Lack> {
        let Asked {
            up,
            crossing,
            near,
            above,
            length,
        } = *asked;
        let second = l.second[up].as_ref().map_err(|e| *e)?;
        let deep = (up == 1, true);
        let mut marks = Marks::default();
        let here = match (crossing, near) {
            (Some(c), _) => p.parts(l, deep, c, above, &mut marks)?[1],
            (None, Some(near)) => near.parts(&mut marks)?[1],
            (None, None) => 0.0,
        };
        let solved = p.parts(l, deep, second.crossing, above, &mut marks)?[1];
        let acts = second.at(p.state.gaps);
        let [reach, spread, power] = acts.behind(number(here / solved)?);
        numbers(&[reach, spread, power])?;
        let on = l.sides[up].get(1).copied().unwrap_or(usize::MAX);
        let height = self.height(p.layer, on).ok_or(NO_PATTERNS)?;
        if !(length > 0.0 && length.is_finite()) {
            return Err(size("the piece has no length"));
        }
        if !metal.iter().all(|m| has_size([m.across, m.along])) {
            return Err(size("a rectangle without a size"));
        }
        let curve = height * spread;
        let share = metal::share(metal, length, curve, reach, up, scratch);
        Ok([share, 1.0 - (1.0 - share).powf(power)])
    }

    /// The share of the third layer. Seen from a distance wires are a plate that is further away.
    fn beyond(&self, l: &Layer, up: usize, layer: usize, third: &Third) -> Result<f64, Lack> {
        const NONE: Lack = absent("what is on the third layer fits no layer of the file");
        let (width, spacing) = match (*third, l.sides[up].get(2)) {
            (Third::NoLayer, None) => return Ok(0.0),
            (Third::NoLayer, Some(_)) | (_, None) => return Err(NONE),
            (Third::Share(s), _) if (0.0..=1.0).contains(&s) => return Ok(s),
            (Third::Share(_), _) => return Err(size("a share is not between 0 and 1")),
            (Third::Wires { width, spacing }, _) => (width, spacing),
        };
        let pitch = width + spacing;
        if !(width >= 0.0 && spacing >= 0.0 && pitch > 0.0 && pitch.is_finite()) {
            return Err(size("wires on the third layer without a size"));
        }
        if width <= 0.0 {
            return Ok(0.0);
        }
        let on = l.sides[up].get(2).copied().ok_or(NONE)?;
        let height = self.height(layer, on).ok_or(NO_PATTERNS)?;
        let half_turn = std::f64::consts::PI;
        let sine = (0.5 * half_turn * width / pitch).sin();
        let further = pitch / half_turn * (1.0 / sine).ln().max(0.0);
        let share = height / (height + further);
        // Above there is nothing behind it, and below there is the ground.
        Ok(if up == 1 { share.sqrt() } else { share })
    }

    /// From half the height of a layer to the near face of another one.
    fn height(&self, layer: usize, other: usize) -> Option<f64> {
        let metal = |i: usize| self.metals.get(i)?.as_ref();
        load::height(metal(layer)?, metal(other)?)
    }

    /// The capacitance of a piece of a wire that was prepared. The length counts for metal on second layers
    /// only, whose parts are then in `scratch`.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn per_um(
        &self,
        p: &mut Prepared,
        around: &Around,
        length: f64,
        scratch: &mut Scratch,
    ) -> Result<PerUm, Lack> {
        const NO_SECOND: Lack = absent("no second layer");
        let l = self.models.get(p.layer).ok_or(NO_PATTERNS)?;
        let l = l.as_ref().map_err(|l| *l)?;
        let mut marks = p.marks;
        let mut weights = [Weights::default(); 2];
        let mut sides: [Beyond; 2] = Default::default();
        scratch.around = None;
        // The side below asks how much of a plate the wires above are, when there is one layer above.
        let mut above = 0.0;
        for up in [1, 0] {
            let crossing = self.crossing(l, up, &around.first[up], &mut marks)?;
            let placed = self.metal_near(l, up, &around.first[up], p, scratch)?;
            let (near, from) = placed.map_or((None, 0.0), |(n, from)| (Some(n), from));
            if near.is_some() && !(length > 0.0 && length.is_finite()) {
                return Err(size("the piece has no length"));
            }
            let has_second = l.sides[up].len() > 1;
            let found = if let Some(near) = near {
                // Whether the second layer and the third one can be behind it.
                let behind = match around.second[up] {
                    Second::NoLayer => [true, false],
                    Second::Share(s) => [s > 0.0, s < 1.0],
                    Second::Metal(_) => [true; 2],
                };
                let q = self.question(l, up == 1, above)?;
                Some(scratch.memory[up].parts(
                    p,
                    &q,
                    near,
                    ([from, from + length], [true; 4]),
                    behind,
                ))
            } else {
                None
            };
            let [share, kept] = match around.second[up] {
                // Then the plane behind the next layer is the last one.
                Second::NoLayer if !has_second => [1.0; 2],
                Second::NoLayer => return Err(NO_SECOND),
                _ if !has_second => return Err(NO_SECOND),
                Second::Share(s) if (0.0..=1.0).contains(&s) => [s; 2],
                Second::Share(_) => return Err(size("a share is not between 0 and 1")),
                Second::Metal(m) => {
                    let asked = Asked {
                        up,
                        crossing,
                        near: found.map(|[_, deep]| deep),
                        above,
                        length,
                    };
                    self.share(l, m, &asked, p, scratch)?
                }
            };
            let third = self.beyond(l, up, p.layer, &around.third[up])?;
            let mut parts = [0.0; 4];
            if let Some(c) = crossing {
                for (deep, weight) in [(false, share), (true, 1.0 - share)] {
                    if weight > 0.0 {
                        let found = p.parts(l, (up == 1, deep), c, above, &mut marks)?;
                        parts
                            .iter_mut()
                            .zip(found)
                            .for_each(|(a, b)| *a += weight * b);
                    }
                }
            }
            let mine = &mut scratch.next[up];
            mine.clear();
            if let Some(found) = found {
                let weights = [share, 1.0 - share];
                for (found, weight) in found.iter().zip(weights) {
                    if weight > 0.0 {
                        let all = parts.iter_mut().zip(found.parts(&mut marks)?);
                        all.for_each(|(a, b)| *a += weight * b);
                    }
                }
                scratch.memory[up].mine(weights, mine);
                let all: f64 = number(mine.iter().sum())?;
                mine.iter_mut()
                    .filter(|_| all > 0.0)
                    .for_each(|x| *x /= all);
            }
            sides[up] = Beyond {
                near,
                from,
                parts: [parts[0], share, third],
            };
            if up == 1 {
                above = parts[2];
            }
            weights[up] = Weights::new(parts, [share, kept, third], l.sides[up].len());
        }
        let found = mean(l, p, &weights, marks)?;
        scratch.around = Some(Piece {
            layer: p.layer,
            gaps: p.state.gaps,
            beside: found.beside,
            weights,
            length,
            sides,
        });
        Ok(found)
    }

    /// How much longer than drawn the metal is at an end, in um.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn longer(&self, layer: LayerId, mask: Mask, stop: &Stop) -> Result<f64, Lack> {
        sizes(&[stop.width, stop.run])?;
        if let Some(a) = stop.ahead {
            sizes(&[a.gap, a.width])?;
        }
        let l = self.the(layer)?;
        let Some(ends) = &self.metal(layer)?.line_ends else {
            return Ok(0.0);
        };
        if stop.run < ends.least_ratio * stop.width {
            return Ok(0.0);
        }
        let mask = Self::mask(l, mask)?;
        let ahead = match stop.ahead {
            Some(a) => Ahead {
                mask: Self::mask(l, a.mask)?,
                ..a
            },
            None => Ahead {
                gap: f64::INFINITY,
                width: f64::INFINITY,
                mask,
            },
        };
        let mut found = by_masks(&ends.by_masks, mask, ahead.mask)?;
        if let (Some(close), Some(_)) = (&ends.cut_apart, stop.ahead) {
            let close = by_masks(close, mask, ahead.mask)?;
            let last = match close {
                Table::Grid(g) => g.axes.first().and_then(|a| a.points.last()),
                Table::Number(_) => None,
            };
            if last.is_some_and(|last| ahead.gap <= last + EQUAL) {
                found = close;
            }
        }
        let found = table(found, |q| {
            let x = match q {
                Quantity::Width => stop.width,
                Quantity::Gap => ahead.gap,
                Quantity::Facing => ahead.width,
                Quantity::Length => stop.run,
                _ => return None,
            };
            Some(Both::drawn(x))
        })?;
        number(found)
    }

    /// The charge of an end of the piece that [`Rule::per_um`] answered for last with this wire and this memory. That to
    /// each rectangle on a next layer is then in `scratch`.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it, or no piece was answered for.
    pub fn end(
        &self,
        p: &mut Prepared,
        mask: Mask,
        stop: &Stop,
        scratch: &mut Scratch,
    ) -> Result<End, Lack> {
        scratch.ends.iter_mut().for_each(Vec::clear);
        let Scratch {
            around,
            ends,
            memory,
            next,
            ahead,
            places,
            ..
        } = scratch;
        ahead.clear();
        let piece = around.as_ref().ok_or(absent("no piece with an answer"))?;
        let layer = id(piece.layer);
        let l = self.model(layer)?;
        let targets = l.ends.as_ref().map_err(|e| *e)?;
        let mask = Self::mask(self.the(layer)?, mask)?;
        let width = wire(&self.metal(layer)?.bias, stop.width, mask, [None; 2])?.width;
        let mut out = End::default();
        let [narrow, wide] = targets.widths;
        if !(narrow - SAME..=wide + SAME).contains(&width) {
            out.marks.add(Word::Beyond, Where::Ends);
        }
        let left = Self::left(l, p, piece)?;
        let mut each = targets.around(width, piece.gaps, left)?;
        let mut lost = [0.0; 2];
        if !stop.metal.is_empty() || stop.stops.contains(&true) {
            let asked = (stop, mask, width);
            lost = self.front(piece, targets, asked, &mut each, (places, ahead))?;
        }
        numbers(each.iter().chain(&lost).chain(ahead.iter()))?;
        let [left, right, below, above] = each;
        let whole = targets.alone(narrow)?;
        out.beside = [left, right];
        let mut to = [below, above];
        // To the metal on the next layers, by its places.
        let mut listed = [None; 2];
        let mut taken = [0.0; 2];
        for up in [0, 1] {
            let Some(near) = piece.sides[up].near else {
                continue;
            };
            let tips = l.tips[up].as_ref().map_err(|e| *e)?;
            let reaches = l.reaches.get(&(up == 1, false, false)).ok_or(NO_TIPS)?;
            let here = [below, above][up];
            let left = if whole[up] <= 0.0 {
                1.0
            } else {
                at_least(here, 0.0) / whole[up]
            };
            ends[up].resize(next[up].len(), 0.0);
            let q = self.question(l, up == 1, 0.0)?;
            let mut silicon = |size: [f64; 2], masks| made_at_an_end((l, &q), p, size, masks);
            let (start, at) = match stop.at {
                At::Start => (true, piece.sides[up].from),
                At::End => (false, piece.sides[up].from + piece.length),
            };
            let tip = tip::Near {
                tips,
                reaches,
                up: up == 1,
                left,
                start,
                at,
            };
            let change = memory[up].end(near, &tip, &mut silicon, &mut ends[up])?;
            numbers(change.iter().chain(&ends[up]))?;
            to[up] += change[up];
            taken[1 - up] = change[1 - up];
            listed[up] = Some(ends[up].iter().sum::<f64>());
        }
        // What the metal of one side takes from the other side it takes in proportion from the metal there.
        for up in [0, 1] {
            if let Some(all) = &mut listed[up] {
                let side = to[up] + *all;
                let left = if side <= 0.0 {
                    1.0
                } else {
                    at_least(1.0 + taken[up] / side, 0.0)
                };
                ends[up].iter_mut().for_each(|x| *x *= left);
                let before = std::mem::replace(all, *all * left);
                to[up] += before - *all;
            }
            to[up] += taken[up];
            // What it loses to metal ahead is lost from all that it has on a side.
            let own = listed[up].unwrap_or(0.0);
            let side = to[up] + own;
            let left = if side <= 0.0 {
                1.0
            } else {
                at_least(1.0 - lost[up] / side, 0.0)
            };
            ends[up].iter_mut().for_each(|x| *x *= left);
            listed[up] = listed[up].map(|all| all * left);
            to[up] = side - lost[up] - own * left;
        }
        behind(l, piece, listed, to, &mut out.planes);
        let planes = out.planes.iter().flatten();
        numbers(out.beside.iter().chain(planes))?;
        Ok(out)
    }

    /// The planes that the patterns of ends have, by their places: the second ones, or the last before nothing.
    fn of_ends(l: &Layer) -> [usize; 2] {
        [l.sides[0].len().min(1), usize::from(l.sides[1].len() > 1)]
    }

    /// An end sees what the piece sees: how much of a neighbour's charge the metal around leaves it, at most all.
    fn left(l: &Layer, p: &mut Prepared, piece: &Piece) -> Result<[f64; 2], Lack> {
        if piece.gaps.iter().all(|g| g.is_infinite()) {
            return Ok([1.0; 2]);
        }
        let place = Self::of_ends(l);
        let planes = [0, 1].map(|up: usize| l.sides[up].get(place[up]).copied());
        let free = p.pair(l, place, planes)?.each;
        Ok([0, 1].map(|k: usize| {
            if free[k] <= 0.0 {
                1.0
            } else {
                at_most(piece.beside[k] / free[k], 1.0)
            }
        }))
    }

    /// What metal ahead of an end with a width in silicon and neighbours that stop there change. Gives what the end
    /// loses to that metal below and above.
    fn front(
        &self,
        piece: &Piece,
        targets: &Targets,
        (stop, mask, width): (&Stop, Mask, f64),
        each: &mut [f64; 4],
        out: (&mut Vec<ahead::Place>, &mut Vec<f64>),
    ) -> Result<[f64; 2], Lack> {
        let layer = id(piece.layer);
        let longer = self.longer(layer, mask, stop)?;
        let front = self.fronts.get(piece.layer).ok_or(NO_PATTERNS)?;
        let front = front.as_ref().map_err(|e| *e)?;
        let asked = ahead::Asked {
            end: stop,
            tip: match stop.at {
                At::Start => -longer,
                At::End => piece.length + longer,
            },
            gaps: piece.gaps,
            wider: 0.5 * (width - front.width()).max(0.0),
            more: targets.more(width, front.width())?,
        };
        let info = self.the(layer)?;
        let bias = &self.metal(layer)?.bias;
        let least = [info.width[0].unwrap_or(0.0), info.spacing];
        let size = |[size, gap]: [f64; 2], other: Mask| {
            let own = [size.max(least[0]), gap.max(least[1])];
            let beside = gap.is_finite().then_some(Neighbour {
                spacing: own[1],
                width: own[0],
                mask,
            });
            let found = wire(bias, own[0], Self::mask(info, other)?, [beside; 2])?;
            Ok((size + found.width - own[0]).max(0.0))
        };
        // What the piece leaves of a neighbour at a gap, and of the growth with it, over what the patterns have.
        let l = self.model(layer)?;
        let only = Self::of_ends(l).map(|place| {
            let mut all = [0.0; 4];
            all[place] = 1.0;
            Weights {
                own: all,
                opposite: all,
                beside: all,
            }
        });
        let narrow = targets.widths[0];
        let all = [&piece.weights, &only];
        let of = |gap: f64| -> Result<[[f64; 2]; 2], Lack> {
            Ok([
                neighbour(l, all[0], narrow, gap)?,
                neighbour(l, all[1], narrow, gap)?,
            ])
        };
        let alone = of(f64::INFINITY)?.map(|[_, total]| total);
        let shield = |gap: f64| {
            let [[here, a], [there, b]] = of(gap)?;
            let growth = [(a - alone[0]) / here, (b - alone[1]) / there];
            Ok([here / there, growth[0] / growth[1]])
        };
        front.around(&asked, each, (&size, &shield), out)
    }

    /// How far to both sides of an end, along the wire, metal on the next layer of a side has a say in its answer, in um.
    /// Rectangles that come nearer are given whole, with those that go on from them: where the sides of metal act is from how
    /// long these are. All else further away changes no bit of the answer.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn end_reach(&self, layer: LayerId, side: Side) -> Result<f64, Lack> {
        let up = side == Side::Above;
        let l = self.model(layer)?;
        let tips = l.tips[usize::from(up)].as_ref().map_err(|e| *e)?;
        number(tips.reach())
    }

    /// How far along the wire an end needs all metal on the next layer of a side, as far across as [`Rule::next_reach`] says,
    /// in um: back from the end, into its piece and what is before that, and past it. Metal from there to
    /// [`Rule::end_reach`] gets nothing of the end. It says how long the metal within is, and how far in front of it the
    /// next is.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn end_rows(&self, layer: LayerId, side: Side) -> Result<[f64; 2], Lack> {
        let tips = &self.model(layer)?.tips[usize::from(side == Side::Above)];
        let found = tips.as_ref().map_err(|e| *e)?.rows();
        numbers(&found)?;
        Ok(found)
    }

    /// Half the length of a long lone wire of the smallest width on which one crossing wire acts, in um, with plates on the
    /// second layers. Its width and its gaps are those in silicon. For a tool that makes patterns.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn crossing_reach(
        &self,
        layer: LayerId,
        side: Side,
        [width, gap]: [f64; 2],
    ) -> Result<f64, Lack> {
        let l = self.model(layer)?;
        let narrow = l.ends.as_ref().map_err(|e| *e)?.widths[0];
        let key = (side == Side::Above, false, false);
        let none = absent("no patterns with crossing wires");
        number(tip::alone(
            l.reaches.get(&key).ok_or(none)?,
            narrow,
            [width, gap],
        )?)
    }

    /// Takes the metal on the next layer of a side around several pieces of a wire, for [`First::Window`]: all of it that
    /// any of them needs. Its places along the wire are from any one place. It is taken once for all pieces, and stays
    /// until other metal is taken for this side.
    ///
    /// # Errors
    ///
    /// Why the file does not know how it acts, or that a rectangle has no size.
    pub fn next_metal(
        &self,
        layer: LayerId,
        side: Side,
        metal: &[Shape],
        scratch: &mut Scratch,
    ) -> Result<(), Lack> {
        let up = usize::from(side == Side::Above);
        scratch.around = None;
        let l = self.model(layer);
        let l = l.inspect_err(|_| scratch.memory[up].forget())?;
        self.take(l, usize::from(layer.0), up, metal, scratch)
    }

    fn take(
        &self,
        l: &Layer,
        layer: usize,
        up: usize,
        metal: &[Shape],
        scratch: &mut Scratch,
    ) -> Result<(), Lack> {
        let sizes = || -> Result<[f64; 2], Lack> {
            if !metal.iter().all(|m| has_size([m.across, m.along])) {
                return Err(size("a rectangle without a size"));
            }
            let next = *l.sides[up].first().ok_or(absent("no next layer"))?;
            let height = self.height(layer, next).ok_or(NO_PATTERNS)?;
            Ok([height, next::order(l, up == 1, height)?])
        };
        let memory = &mut scratch.memory[up];
        let sizes = sizes().inspect_err(|_| memory.forget())?;
        memory.set(layer, sizes, metal);
        Ok(())
    }

    /// How the metal on the next layer acts, when it came as rectangles, which are then in the memory, and where the
    /// piece begins there.
    fn metal_near(
        &self,
        l: &Layer,
        up: usize,
        first: &First,
        p: &mut Prepared,
        scratch: &mut Scratch,
    ) -> Result<Option<(Near, f64)>, Lack> {
        let from = match *first {
            First::Metal(metal) => {
                self.take(l, p.layer, up, metal, scratch)?;
                0.0
            }
            First::Window(_) if !scratch.memory[up].is_of(p.layer) => {
                return Err(absent("no metal was taken for this layer"));
            }
            First::Window(from) if from.is_finite() => from,
            First::Window(_) => return Err(size("the piece has no place")),
            First::Nothing | First::Wires { .. } => return Ok(None),
        };
        self.near(l, up, p).map(|n| Some((n, from)))
    }

    /// How the next layer of a side acts on a wire that was prepared.
    fn near(&self, l: &Layer, up: usize, p: &mut Prepared) -> Result<Near, Lack> {
        if let Some(known) = p.near[up] {
            return Ok(known);
        }
        let next = *l.sides[up].first().ok_or(absent("no next layer"))?;
        let height = self.height(p.layer, next).ok_or(NO_PATTERNS)?;
        let own = self.metals.get(p.layer).and_then(Option::as_ref);
        let own = own.ok_or(NO_PATTERNS)?;
        let other = match load::opposite(&l.sides, up == 1) {
            Some(plane) => self.height(p.layer, plane).ok_or(NO_PATTERNS)?,
            None if up == 1 => own.bottom + 0.5 * own.thickness,
            None => f64::INFINITY,
        };
        let found = Near::new(p, l, up == 1, [height, other])?;
        p.near[up] = Some(found);
        Ok(found)
    }

    /// The next layer of a side, for its metal.
    fn question<'a>(&'a self, l: &'a Layer, up: bool, above: f64) -> Result<Question<'a>, Lack> {
        let next = l.sides[usize::from(up)].first();
        let next = id(*next.ok_or(absent("no next layer"))?);
        let info = self.the(next)?;
        Ok(Question {
            layer: l,
            up,
            metal: self.metal(next)?,
            least: [info.width[0].unwrap_or(0.0), info.spacing],
            info,
            above,
        })
    }

    /// How far away metal on the next layer of a side can change an answer for a wire that was prepared, in um: across the
    /// wire, from its middle, and along it, past each end of the piece. An end needs more, see [`Rule::end_rows`] and
    /// [`Rule::end_reach`].
    ///
    /// Across the wire it is exact. Along it, metal acts past its end by as much as the gap in front of it lets it, and what
    /// lies further out than this moves such an end by less than a tenth of the height of the metal over the wire.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn next_reach(&self, p: &mut Prepared, side: Side) -> Result<[f64; 2], Lack> {
        let l = self.models.get(p.layer).ok_or(NO_PATTERNS)?;
        let l = l.as_ref().map_err(|l| *l)?;
        let found = self.near(l, usize::from(side == Side::Above), p)?.range();
        numbers(&found)?;
        Ok(found)
    }

    /// How far ahead of an end metal of its own layer has a say, in um in silicon.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn ahead_reach(&self, layer: LayerId) -> Result<f64, Lack> {
        let front = self.fronts.get(usize::from(layer.0)).ok_or(NO_PATTERNS)?;
        number(front.as_ref().map(Front::reach).map_err(|e| *e)?)
    }

    /// Whether the width of a neighbour has a say in the answers for a wire of a layer. Where it has none, every width gives the
    /// same answer to the last bit, and a caller need not cut a wire where the width changes.
    #[must_use]
    pub fn neighbour_width(&self, layer: LayerId) -> bool {
        let wire = self.wires.get(usize::from(layer.0));
        let wire = wire.and_then(Option::as_ref).and_then(|r| r.bias.as_ref());
        let metal = self.metal(layer).ok();
        let steps = metal.map(|m| &m.bias).into_iter().chain(wire).flatten();
        let bottom = metal.and_then(|m| m.bottom_move.as_ref());
        let mut tables = steps.flatten().map(|e| &e.table).chain(bottom);
        tables.any(|t| t.goes_by(Quantity::Width))
    }

    /// The furthest that any neighbour acts past its end beside a wire of a layer, in um in silicon.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn furthest_neighbour(&self, layer: LayerId) -> Result<f64, Lack> {
        let past = &self.model(layer)?.past;
        number(past.as_ref().map_err(|e| *e)?.furthest())
    }

    /// How far past its end a neighbour of a prepared wire acts, in um, from where the end is in silicon. The wire has both
    /// gaps as they are at that end.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it, or what is no size.
    pub fn neighbour_reach(
        &self,
        p: &mut Prepared,
        end: &NeighbourEnd,
        scratch: &mut Scratch,
    ) -> Result<f64, Lack> {
        let l = self.models.get(p.layer).ok_or(NO_PATTERNS)?;
        let l = l.as_ref().map_err(|l| *l)?;
        let past = l.past.as_ref().map_err(|e| *e)?;
        let gap = p.state.gaps.get(end.side).copied();
        let gap = gap.filter(|g| *g > 0.0 && g.is_finite());
        let gap = gap.ok_or(size("there is no neighbour on this side"))?;
        if end.half.is_some_and(f64::is_nan) {
            return Err(size("the distance to the next metal is not a number"));
        }
        let around = self.part_around(l, p, end, scratch)?;
        number(past.reach(gap, around, end.half))
    }

    /// The part of a plate that the metal on the next layers is for the coupling to it, on a stretch of the wire around the
    /// end of a neighbour: the mean over the sides that have a next layer.
    fn part_around(
        &self,
        l: &Layer,
        p: &mut Prepared,
        end: &NeighbourEnd,
        scratch: &mut Scratch,
    ) -> Result<f64, Lack> {
        scratch.around = None;
        let mut marks = Marks::default();
        // The side below asks how much of a plate the wires above are.
        let (mut above, mut sum, mut count) = (0.0, 0.0, 0.0);
        for up in [1, 0] {
            if l.sides[up].is_empty() {
                continue;
            }
            count += 1.0;
            let crossing = self.crossing(l, up, &end.first[up], &mut marks)?;
            let placed = self.metal_near(l, up, &end.first[up], p, scratch)?;
            let parts = if let Some(c) = crossing {
                p.parts(l, (up == 1, false), c, above, &mut marks)?
            } else if let Some((near, from)) = placed {
                let long = past::STRETCH * l.tips[up].as_ref().map_err(|e| *e)?.single();
                let [begin, stop] = end.wire;
                let on = [(-long).max(begin), long.min(stop)];
                if on[0] >= on[1] {
                    continue;
                }
                let q = self.question(l, up == 1, above)?;
                let on = on.map(|x| from + x);
                // The coupling to the metal is used here, and for the side below how much of a plate the wires above
                // are, when there is one layer above.
                let below = !matches!(end.first[0], First::Nothing) && l.sides[1].len() == 1;
                let used = [true, false, up == 1 && below, false];
                let [found, _] = scratch.memory[up].parts(p, &q, near, (on, used), [true, false]);
                found.parts(&mut marks)?
            } else {
                [0.0; 4]
            };
            if up == 1 {
                above = parts[2];
            }
            sum += parts[0];
        }
        Ok(if count > 0.0 { sum / count } else { 0.0 })
    }

    /// The kind of via between two layers that has a cut of this size. `None` is the ground.
    #[must_use]
    pub fn via(&self, lower: Option<LayerId>, upper: LayerId, size: [f64; 2]) -> Option<ViaId> {
        let layers = [lower, Some(upper)].map(|l| l.map(|l| usize::from(l.0)));
        let fits = |v: &Via| v.layers == layers && v.has(size);
        let found = self.vias.iter().position(fits)?;
        u16::try_from(found).ok().map(ViaId)
    }

    /// What a cut adds to the metal that it joins, in fF, by its drawn size: once for two pads, whatever the number of cuts.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn cut(
        &self,
        via: ViaId,
        size: [f64; 2],
        around: &AroundCut,
    ) -> Result<(f64, Marks), Lack> {
        sizes(&size)?;
        let none = absent("no patterns for this cut");
        let v = self.vias.get(usize::from(via.0)).ok_or(none)?;
        let made = match &v.bias {
            Some(b) => cut(b, size)?,
            None => size,
        };
        AskedCut {
            all: v.cuts.iter().filter(|w| is_cut(w.size, made)).collect(),
            least: self.least_gaps(v)?,
            around,
            side: size[0].min(size[1]),
        }
        .adds()
    }

    /// The smallest drawn gaps of the two layers of a via.
    fn least_gaps(&self, v: &Via) -> Result<[f64; 2], Lack> {
        let [Some(lower), Some(upper)] = v.layers else {
            return Err(absent("no patterns for this cut"));
        };
        let gap = |l: usize| Ok(self.the(id(l))?.spacing);
        Ok([gap(lower)?, gap(upper)?])
    }

    /// How far to both sides of the metal at a cut other metal changes what the cut adds, in um drawn, on the layer below and
    /// above.
    ///
    /// # Errors
    ///
    /// Why the file does not know it.
    pub fn cut_reach(&self, via: ViaId) -> Result<[f64; 2], Lack> {
        let none = absent("no patterns for this cut");
        let v = self.vias.get(usize::from(via.0)).ok_or(none)?;
        let least = self.least_gaps(v)?;
        let gaps = |i: usize| {
            let all = v.cuts.iter().map(move |w| w.place.gaps[i]);
            let near = all.clone().fold(f64::INFINITY, f64::min);
            (all.fold(0.0, f64::max), near)
        };
        if v.cuts.is_empty() {
            return Err(none);
        }
        let found = [0, 1].map(|i| {
            let (far, near) = gaps(i);
            least[i] + far - near
        });
        numbers(&found)?;
        Ok(found)
    }

    /// The capacitance of a capacitor in fF, by the two sides of the overlap of its plates.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn capacitor(&self, name: &str, overlap: [f64; 2]) -> Result<f64, Lack> {
        sizes(&overlap)?;
        let c = find(&self.capacitors, name).ok_or(absent("no such capacitor"))?;
        let [a, b] = [overlap[0].min(overlap[1]), overlap[0].max(overlap[1])];
        let [least, most] = c.size;
        let small = least.is_some_and(|x| a < x - EQUAL);
        if small || most.is_some_and(|x| b > x + EQUAL) {
            return Err(size("outside the sizes of this capacitor"));
        }
        let of = |t: &Table| {
            table(t, |q| match q {
                Quantity::Shorter => Some(Both::drawn(a)),
                Quantity::Longer => Some(Both::drawn(b)),
                _ => None,
            })
        };
        let edge = c.per_edge.as_ref().map_or(Ok(0.0), of)?;
        number(of(&c.per_area)? * a * b + edge * 2.0 * (a + b))
    }

    /// Metal of one layer over that of another, in any order: their distance, and what is between them in a
    /// row, with the linings on top of the lower one. This comes from the geometry alone, which is why a file
    /// without patterns has it too.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn plates(&self, one: LayerId, other: LayerId) -> Result<Plates, Lack> {
        /// The permittivity of nothing, in fF for each um.
        const NOTHING: f64 = 8.854_187_812_8e-3;
        let (a, b) = (self.metal(one)?, self.metal(other)?);
        let (low, high) = if a.bottom <= b.bottom { (a, b) } else { (b, a) };
        let (from, to) = (low.bottom + low.thickness, high.bottom);
        if to <= from {
            return Err(absent("neither of the layers is above the other one"));
        }
        let mut at = from;
        let mut row = 0.0;
        for l in low.linings.iter().flatten() {
            let top = (at + l.top).min(to);
            row += (top - at) / l.permittivity;
            at = top;
        }
        for [top, permittivity] in &self.dielectrics {
            let top = top.clamp(at, to);
            row += (top - at) / permittivity;
            at = top;
        }
        Ok(Plates {
            height: to - from,
            per_area: number(NOTHING / row)?,
        })
    }

    /// The resistance of a wire in ohm for each um, at a temperature in degrees Celsius. With a density, a
    /// drawn one, the thickness follows it. Metal closer than the rules allow counts as the smallest spacing, and
    /// this gets a mark.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn ohm_per_um(
        &self,
        w: &Wire,
        temperature: f64,
        density: Option<f64>,
    ) -> Result<(f64, Marks), Lack> {
        let none = absent("no resistance for the layer");
        let at = usize::from(w.layer.0);
        let r = self.wires.get(at).and_then(Option::as_ref).ok_or(none)?;
        let metal = self.metal(w.layer).map_err(|_| none)?;
        let mut marks = Marks::default();
        let least = self.the(w.layer)?.spacing;
        let mut apart = *w;
        for s in apart.sides.iter_mut().flatten() {
            if s.spacing < least - EQUAL {
                marks.add(Word::Beyond, Where::Wire);
            }
            s.spacing = s.spacing.max(least);
        }
        let (mask, sides) = self.drawn(&apart)?;
        let bias = r.bias.as_ref().unwrap_or(&metal.bias);
        let width = wire(bias, w.width, mask, sides)?.width;
        let thick = match density {
            Some(d) if metal.thickness_change.is_some() => {
                let silicon = wire(&metal.bias, w.width, mask, sides)?.width;
                let drawn = w.width;
                thickness(metal, Both::new(drawn, silicon), d)?
            }
            _ => metal.thickness,
        };
        let value = |spacing: f64| {
            table(&r.value, |q| match q {
                Quantity::Width => Some(Both::new(w.width, width)),
                Quantity::Thickness => Some(Both::drawn(thick)),
                Quantity::Spacing => Some(Both::drawn(spacing)),
                _ => None,
            })
        };
        let spacing = |s: &Option<Neighbour>| s.map_or(f64::INFINITY, |s| s.spacing);
        let both = f64::midpoint(value(spacing(&sides[0]))?, value(spacing(&sides[1]))?);
        let rho = if r.is_square {
            both * metal.thickness
        } else {
            both
        };
        let heat = self.heat(r.coefficients.as_ref(), width, temperature)?;
        let widest = self.the(w.layer)?.width[1];
        if widest.is_some_and(|most| w.width > most + EQUAL) {
            marks.add(Word::Wide, Where::Wire);
        }
        Ok((number(rho / (width * thick) * heat)?, marks))
    }

    fn heat(&self, c: Option<&Coefficients>, size: f64, temperature: f64) -> Result<f64, Lack> {
        let d = temperature - self.temperature;
        match c {
            Some(c) => {
                let [a, b] = rows(c, size);
                let factor = 1.0 + d * (a + b * d);
                if factor > 0.0 {
                    Ok(factor)
                } else {
                    Err(range(
                        "nothing is left of the resistance at this temperature",
                    ))
                }
            }
            None if d.abs() > 0.0 => Err(absent("no temperature coefficients")),
            None => Ok(1.0),
        }
    }

    /// The resistance of a cut in ohm, at a temperature in degrees Celsius.
    ///
    /// # Errors
    ///
    /// Why the file has no number for it.
    pub fn via_ohm(
        &self,
        via: ViaId,
        size: [f64; 2],
        covers: &Covers,
        temperature: f64,
    ) -> Result<f64, Lack> {
        sizes(&size)?;
        let none = absent("no resistance for this cut");
        let v = self.vias.get(usize::from(via.0)).ok_or(none)?;
        let r = v.resistance.as_ref().filter(|_| v.has(size)).ok_or(none)?;
        let area = size[0] * size[1];
        let ohm = match &r.value {
            ViaValue::PerArea(x) => x / area,
            ViaValue::Cuts(all) => {
                let turned = [size[1], size[0]];
                let fits = |s: [f64; 2]| {
                    all.iter().find(|c| {
                        let same = |k: [f64; 2]| same(k[0], s[0]) && same(k[1], s[1]);
                        c.size.is_none_or(same)
                    })
                };
                let (cut, is_turned) = match fits(size) {
                    Some(c) => (c, false),
                    None => (fits(turned).ok_or(none)?, true),
                };
                let cover = match r.cover {
                    Some(Cover::Upper) => covers.upper,
                    _ => covers.both,
                };
                table(&cut.ohm, |q| {
                    let [x, y] = cover?;
                    let [x, y] = if is_turned { [y, x] } else { [x, y] };
                    match q {
                        Quantity::CoverX => Some(Both::drawn(x)),
                        Quantity::CoverY => Some(Both::drawn(y)),
                        _ => None,
                    }
                })?
            }
        };
        number(ohm * self.heat(r.coefficients.as_ref(), area, temperature)?)
    }

    /// The patterns for checks, with the total that the rule gives for each.
    fn check(&self, c: &content::Content, corner: &content::Corner, sorter: &Sorter) -> Vec<Check> {
        let set = find(&c.capacitance, &corner.capacitance);
        // Another process makes something else of the same drawn wire.
        let set = set.filter(|s| s.geometry == corner.geometry);
        let records = set.into_iter().flat_map(|s| &s.patterns);
        let mut all = Vec::new();
        for r in records {
            let Some(d) = &r.check else { continue };
            let Some((layer, planes)) = sorter.planes(r) else {
                continue;
            };
            let side = |i: usize| {
                let spacing = d.spacing[i]?;
                let mask = d.masks[i];
                Some(Beside {
                    spacing,
                    width: d.width,
                    mask,
                })
            };
            let w = Wire {
                layer: id(layer),
                width: d.width,
                mask: d.mask,
                sides: [side(0), side(1)],
            };
            let total = r.charge.iter().map(|(_, v)| v.first().copied().flatten());
            let total: Option<f64> = total.sum();
            let error = || {
                let mut p = Prepared::default();
                self.prepare(&w, &mut p)?;
                let found = p.pair(self.model(w.layer)?, [0, 0], planes)?;
                let solved = total.ok_or(unsolved("points without a result"))?;
                number(found.each.iter().sum::<f64>() / solved - 1.0)
            };
            all.push(Check {
                pattern: r.pattern.clone(),
                layer: id(layer),
                error: error(),
            });
        }
        all
    }
}

impl Via {
    /// Whether far patterns of its cuts have further neighbours than close ones, for each size.
    fn are_apart(&self, names: &[String], place: &str) -> Result<(), Fault> {
        let mut left: Vec<&Walls> = self.cuts.iter().collect();
        while !left.is_empty() {
            let size = left.remove(0).size;
            let here: Vec<&Walls> = self.cuts.iter().filter(|w| is_cut(w.size, size)).collect();
            if let Some(both) = walls::not_apart(&here) {
                let [near, far] = both.map(|w| names.get(w.record).map_or("", String::as_str));
                let text = format!(
                    "`{far}` stands for a cut with its neighbours far away, and on one layer they are no further than in `{near}`"
                );
                return Err(Fault::new(RCM0109, place, text));
            }
            left.retain(|w| !is_cut(w.size, size));
        }
        Ok(())
    }

    fn has(&self, size: [f64; 2]) -> bool {
        let sizes = self.sizes.as_ref();
        sizes.is_none_or(|s| s.iter().any(|k| is_cut(*k, size)))
    }
}

/// Whether two sizes of cuts are the same, also turned.
/// Sizes that a question gives. One that is not above 0, or no number, would give a number that means nothing.
fn sizes(all: &[f64]) -> Result<(), Lack> {
    if all.iter().all(|x| *x > 0.0) {
        Ok(())
    } else {
        Err(size("a size that is not above 0"))
    }
}

fn is_cut(a: [f64; 2], b: [f64; 2]) -> bool {
    (same(a[0], b[0]) && same(a[1], b[1])) || (same(a[0], b[1]) && same(a[1], b[0]))
}

/// What is asked about the metal on a second layer.
#[derive(Clone, Copy, Debug)]
struct Asked {
    /// 1 for the side above.
    up: usize,
    /// The crossing wires in front of it, in silicon.
    crossing: Option<[f64; 2]>,
    /// Or what the metal there is, with the third layer behind it.
    near: Option<next::Found>,
    /// How much of a plate the wires above are, for the side below.
    above: f64,
    length: f64,
}

/// What each plane of a side counts, for each term.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Weights {
    /// For the coupling to the planes of this side.
    own: [f64; 4],
    /// For that to the planes of the other side.
    opposite: [f64; 4],
    /// For that to the neighbours.
    beside: [f64; 4],
}

impl Weights {
    /// Each of the `layers` has its share of what the ones before it leave, and the plane behind all has the rest.
    fn new(
        [crossing, behind, opposite, beside]: [f64; 4],
        [second, kept, third]: [f64; 3],
        layers: usize,
    ) -> Self {
        // For each layer what it takes, and what it keeps from those behind it.
        let all = |first: [f64; 2], second: [f64; 2]| {
            let mut left = 1.0;
            let mut out = [0.0; 4];
            let parts = [first, second, [third; 2]].into_iter().take(layers);
            for ([takes, keeps], here) in parts.chain([[1.0; 2]]).zip(&mut out) {
                *here = left * takes;
                left *= 1.0 - keeps;
            }
            out
        };
        Self {
            own: all([crossing, behind], [second, kept]),
            opposite: all([opposite; 2], [second; 2]),
            beside: all([beside; 2], [second; 2]),
        }
    }
}

/// A pair of planes without a value is left out when it counts no more than this.
const LITTLE: f64 = 0.01;

/// What a pair of planes counts: for the neighbours, and for the planes below and above.
fn of_pair([low, high]: &[Weights; 2], [below, above]: [usize; 2]) -> [f64; 3] {
    [
        low.beside[below] * high.beside[above],
        low.own[below] * high.opposite[above],
        high.own[above] * low.opposite[below],
    ]
}

/// The charge of a narrow wire to one neighbour, and to everything, between planes that count as they do for a piece.
fn neighbour(l: &Layer, weights: &[Weights; 2], width: f64, gap: f64) -> Result<[f64; 2], Lack> {
    let (mut sums, mut gone) = ([0.0; 3], [0.0; 3]);
    let count = usize::from(gap.is_finite());
    for place in (0..4).flat_map(|b| (0..4).map(move |a| [b, a])) {
        let w = of_pair(weights, place);
        if w.iter().all(|w| *w <= 0.0) {
            continue;
        }
        let planes = [0, 1].map(|s: usize| l.sides[s].get(place[s]).copied());
        let pair = l.pairs.get(&planes);
        let pair = pair.ok_or(absent("no patterns for this pair of planes"));
        match pair.and_then(|p| plain(&p.plain, count, width, gap)) {
            Ok([below, above, beside]) => {
                let each = [beside, below, above].into_iter().zip(w);
                sums.iter_mut()
                    .zip(each)
                    .for_each(|(s, (x, w))| *s += w * x);
            }
            Err(e) if w.iter().any(|w| *w > LITTLE) => return Err(e),
            Err(_) => gone.iter_mut().zip(w).for_each(|(g, w)| *g += w),
        }
    }
    sums.iter_mut().zip(gone).for_each(|(s, g)| *s /= 1.0 - g);
    Ok([sums[0], sums.iter().sum()])
}

/// Whether a rectangle has a width and a length. One with a side that is no number has none.
fn has_size(sides: [[f64; 2]; 2]) -> bool {
    sides.iter().all(|[a, b]| a < b)
}

/// The length of metal on the next layer and the gap in front of it in silicon, near an end. Metal that has no answer over a
/// piece has none here.
fn made_at_an_end(
    (l, q): (&Layer, &Question),
    p: &mut Prepared,
    size: [f64; 2],
    masks: [Mask; 2],
) -> Result<[f64; 2], Lack> {
    let reaches = l.reaches.get(&(q.up, false, false)).ok_or(NO_TIPS)?;
    let [length, gap] = q.silicon(size, masks)?;
    p.can_act(l, (q.up, false), [length, gap.min(reaches.last())], q.above)?;
    Ok([length, gap])
}

/// The mean over the pairs of planes.
fn mean(l: &Layer, p: &mut Prepared, weights: &[Weights; 2], marks: Marks) -> Result<PerUm, Lack> {
    let mut out = PerUm {
        marks,
        ..PerUm::default()
    };
    let mut gone = [0.0; 3];
    for below in 0..4 {
        for above in 0..4 {
            let w = of_pair(weights, [below, above]);
            if w.iter().all(|w| *w <= 0.0) {
                continue;
            }
            let place = [below, above];
            let planes = [0, 1].map(|s: usize| l.sides[s].get(place[s]).copied());
            match p.pair(l, place, planes) {
                Ok(c) => {
                    let [left, right, down, up] = c.each;
                    out.beside[0] += w[0] * left;
                    out.beside[1] += w[0] * right;
                    out.planes[0][below] += w[1] * down;
                    out.planes[1][above] += w[2] * up;
                    if c.replaced {
                        out.marks.add(Word::Replaced, Where::Wire);
                    }
                }
                Err(e) if w.iter().any(|w| *w > LITTLE) => return Err(e),
                Err(_) => {
                    gone.iter_mut().zip(w).for_each(|(g, w)| *g += w);
                    out.marks.add(Word::Replaced, Where::Wire);
                }
            }
        }
    }
    let [beside, down, up] = gone.map(|g: f64| 1.0 / (1.0 - g));
    out.beside.iter_mut().for_each(|x| *x *= beside);
    out.planes[0].iter_mut().for_each(|x| *x *= down);
    out.planes[1].iter_mut().for_each(|x| *x *= up);
    numbers(out.beside.iter().chain(out.planes.iter().flatten()))?;
    Ok(out)
}

fn infos(c: &content::Content) -> Vec<LayerInfo> {
    let place = |name: &str| c.layers.iter().position(|(n, _)| n == name).map(id);
    let one = |(name, l): &(String, content::Layer)| LayerInfo {
        name: name.clone(),
        aliases: l.aliases.clone(),
        role: l.role,
        direction: l.direction,
        width: l.width,
        spacing: l.spacing,
        masks: l.masks.clone(),
        unmasked: l.unmasked,
        stands_for: l.stands_for.as_ref().and_then(|s| place(&s.layer)),
    };
    c.layers.iter().map(one).collect()
}

/// The layers that count as planes, from the lowest up.
fn routing(layers: &[LayerInfo], metals: &[Option<&Metal>]) -> Vec<usize> {
    let height = |i: &usize| metals.get(*i).copied().flatten().map_or(0.0, |m| m.bottom);
    let counts = |(l, m): (&LayerInfo, Option<&Metal>)| {
        l.role == Role::Routing && l.stands_for.is_none() && m.is_some()
    };
    let each = layers.iter().zip(metals.iter().copied()).enumerate();
    let mut all: Vec<usize> = each.filter(|(_, p)| counts(*p)).map(|(i, _)| i).collect();
    all.sort_by(|a, b| height(a).total_cmp(&height(b)));
    all
}

/// Gives what an end adds on both sides to the planes there. `listed` is what rectangles on the next layers have of it.
fn behind(
    l: &Layer,
    piece: &Piece,
    listed: [Option<f64>; 2],
    to: [f64; 2],
    out: &mut [[f64; 4]; 2],
) {
    // What would go to nothing above goes to what is below.
    let mut left = 0.0;
    for up in [1, 0] {
        let [part, second, third] = piece.sides[up].parts;
        let layers = l.sides[up].len();
        let planes = &mut out[up];
        let mut rest = to[up];
        match listed[up] {
            Some(all) => planes[0] = all,
            None if layers > 0 => {
                planes[0] = part * rest;
                rest -= planes[0];
            }
            None => {}
        }
        if up == 0 {
            rest += left;
        }
        let behind = [second, third].into_iter().take(layers.saturating_sub(1));
        let first = usize::from(layers > 0);
        let mut place = first;
        for s in behind {
            planes[place] += rest * s;
            rest -= rest * s;
            place += 1;
        }
        if up == 1 {
            left = rest;
        } else {
            planes[place] += rest;
        }
    }
}

/// The records of a corner by what they are for.
#[derive(Default)]
struct Found {
    records: Sorted,
    tips: Vec<Tip>,
    ahead: Vec<ahead::Ahead>,
    /// The names of those without a use.
    unused: Vec<String>,
    /// The names of all.
    names: Vec<String>,
}

/// Things in order, and those for one use without going through all.
struct ByUse<K, T> {
    all: Vec<T>,
    places: BTreeMap<K, Vec<usize>>,
}

impl<K: Ord, T> ByUse<K, T> {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            places: BTreeMap::new(),
        }
    }

    /// The first one for this use that is like something.
    fn find(&self, of: &K, is_like: impl Fn(&T) -> bool) -> Option<usize> {
        let mut places = self.places.get(of).into_iter().flatten().copied();
        places.find(|i| self.all.get(*i).is_some_and(&is_like))
    }

    /// Adds one, or not when its use has [`MOST_POINTS`].
    fn add(&mut self, of: K, one: T) -> Option<()> {
        let places = self.places.entry(of).or_default();
        if places.len() == MOST_POINTS {
            return None;
        }
        places.push(self.all.len());
        self.all.push(one);
        Some(())
    }
}

fn sort(c: &content::Content, corner: &content::Corner, sorter: &Sorter) -> Result<Found, Fault> {
    let set = find(&c.capacitance, &corner.capacitance);
    let other = set.and_then(|s| s.like.as_ref());
    let other = other.and_then(|l| find(&c.capacitance, l));
    let mut records = Sorted::new();
    let (mut unused, mut names) = (Vec::new(), Vec::new());
    let mut tips = ByUse::<_, Tip>::new();
    let mut ahead = ByUse::<_, ahead::Ahead>::new();
    let mut cuts = 0;
    let of_other = set.and_then(|s| s.like.as_ref());
    let of_other = of_other.unwrap_or(&corner.capacitance);
    for (name, set) in [(&corner.capacitance, set), (of_other, other)] {
        let all = || set.into_iter().flat_map(|s| &s.patterns);
        // What the corner has of its own comes first. It replaces a record of the other set with the same shapes, and no
        // other one.
        let own = records.clone();
        let (own_tips, own_ahead) = (tips.all.len(), ahead.all.len());
        // Each point is compared with all others of its use, so there have to be few.
        let too_many = |r: &content::Record| {
            let place = format!("capacitance.{name}.patterns.{}", r.pattern);
            let text = format!("more than {MOST_POINTS} points of records for one use");
            Fault::new(RCM0102, &place, text)
        };
        for r in set.into_iter().flat_map(|s| &s.patterns) {
            if let Some(t) = sorter.tip(r) {
                match tips.find(&t.of(), |o| o.is_like(&t)) {
                    Some(k) if k < own_tips => {}
                    Some(_) => return Err(twice(name, r, all(), sorter)),
                    None => tips.add(t.of(), t).ok_or_else(|| too_many(r))?,
                }
                continue;
            }
            match sorter.sort(r) {
                Some((role, mut entries)) => {
                    for e in &mut entries {
                        e.record = names.len();
                    }
                    names.push(r.pattern.clone());
                    let is_cut = matches!(role, Use::Cut { .. });
                    if is_cut && sorter.compares_too_much() {
                        let text =
                            format!("more than {MOST_COMPARED} comparisons of shapes at cuts");
                        let place = format!("capacitance.{name}.patterns.{}", r.pattern);
                        return Err(Fault::new(RCM0102, &place, text));
                    }
                    cuts += usize::from(is_cut);
                    let there = records.get(&role).map_or(0, Vec::len);
                    if cuts > MOST_POINTS || there + entries.len() > MOST_POINTS {
                        return Err(too_many(r));
                    }
                    let known = |all: &Sorted| {
                        let all = all.get(&role).map(Vec::as_slice).unwrap_or_default();
                        entries.iter().any(|e| all.iter().any(|f| e.is_at(f)))
                    };
                    // One size of a cut has one pattern, the first one of the corner. Another one, with other metal
                    // around, would be another number for the same question.
                    let in_place = |all: &Sorted| {
                        is_cut
                            && all
                                .iter()
                                .any(|(o, e)| is_same_cut((role, &entries), (*o, e)))
                    };
                    if known(&own) || in_place(&own) {
                        continue;
                    }
                    if known(&records) {
                        return Err(twice(name, r, all(), sorter));
                    }
                    if in_place(&records) {
                        unused.push(r.pattern.clone());
                        continue;
                    }
                    records.entry(role).or_default().extend(entries);
                }
                None if r.check.is_none() => {
                    let Some(found) = ahead::points(&sorter.numbers, r) else {
                        unused.push(r.pattern.clone());
                        continue;
                    };
                    // One of the corner itself counts before one of the set itself.
                    let like = |a: &ahead::Ahead| ahead.find(&a.of(), |o| o.is_like(a));
                    match found.iter().filter_map(like).min() {
                        Some(k) if k < own_ahead => continue,
                        Some(_) => return Err(twice(name, r, all(), sorter)),
                        None => {}
                    }
                    for a in found {
                        ahead.add(a.of(), a).ok_or_else(|| too_many(r))?;
                    }
                }
                None => {}
            }
        }
    }
    Ok(Found {
        records,
        tips: tips.all,
        ahead: ahead.all,
        unused,
        names,
    })
}

/// Whether two patterns have the same cut, with other metal around it.
fn is_same_cut((a, here): (Use, &[sort::Entry]), (b, there): (Use, &[sort::Entry])) -> bool {
    let by = |role: Use| match role {
        Use::Cut {
            via: Some(v),
            counts,
            ..
        } => Some((v, counts)),
        _ => None,
    };
    if by(a).is_none() || by(a) != by(b) {
        return false;
    }
    let size = |e: &sort::Entry| [e.at[0], e.at[1]];
    let same = |e: &sort::Entry| {
        let here = |o: &sort::Entry| is_cut(size(e), size(o)) && e.at[2..] == o.at[2..];
        there.iter().any(here)
    };
    a != b && here.iter().any(same)
}

/// Whether two records have the same shapes at a point.
fn is_twice(a: &content::Record, b: &content::Record, sorter: &Sorter) -> bool {
    if let (Some(a), Some(b)) = (sorter.tip(a), sorter.tip(b)) {
        return a.is_like(&b);
    }
    match (sorter.sort(a), sorter.sort(b)) {
        (Some((one, here)), Some((other, there))) => {
            one == other && here.iter().any(|e| there.iter().any(|f| e.is_at(f)))
        }
        (None, None) => {
            let [a, b] = [a, b].map(|r| ahead::points(&sorter.numbers, r).unwrap_or_default());
            a.iter().any(|x| b.iter().any(|y| x.is_like(y)))
        }
        _ => false,
    }
}

/// A record of a set that has the shapes of one before it.
fn twice<'a>(
    set: &str,
    r: &content::Record,
    all: impl Iterator<Item = &'a content::Record>,
    sorter: &Sorter,
) -> Fault {
    let place = format!("capacitance.{set}.patterns.{}", r.pattern);
    let mut before = all.take_while(|o| !std::ptr::eq(*o, r));
    let first = before.find(|o| is_twice(o, r, sorter));
    let first = first.map_or("another record", |o| o.pattern.as_str());
    let text = format!("`{first}` has the same shapes at the same points");
    Fault::new(RCM0108, &place, text)
}

/// The kinds of vias, with what their cuts add.
fn vias(
    (c, corner): (&content::Content, &content::Corner),
    geometry: &Geometry,
    (records, names): (&Sorted, &[String]),
    resistance: impl Fn(&str) -> Option<ViaResistance>,
) -> Result<Vec<Via>, Fault> {
    let place = format!("capacitance.{}", corner.capacitance);
    let one = |(i, (name, v)): (usize, &(String, content::ViaKind))| {
        let via = Via {
            layers: via_layers(c, i).unwrap_or_default(),
            sizes: v.sizes.clone(),
            resistance: resistance(name),
            bias: geometry.cut(name).cloned(),
            cuts: cuts(records, i),
        };
        via.are_apart(names, &place).map(|()| via)
    };
    c.vias.iter().enumerate().map(one).collect()
}

/// What each cut of a via adds: the charge with the cut, less the same without it.
fn cuts(sorted: &Sorted, via: usize) -> Vec<Walls> {
    let hole = unsolved("points without a result");
    let mut all = Vec::new();
    for (role, entries) in sorted {
        let Use::Cut {
            via: Some(v),
            rest,
            counts,
        } = role
        else {
            continue;
        };
        if *v != via {
            continue;
        }
        let without = sorted.get(&Use::Cut {
            via: None,
            rest: *rest,
            counts: Counts::All,
        });
        let without = without.and_then(|e| e.first());
        for e in entries {
            let adds = match (without, e.charge) {
                (None, _) => Err(absent("a pattern with a cut has none without it")),
                (Some(w), Some(a)) => w.charge.map(|b| a[0] - b[0]).ok_or(hole),
                (Some(_), None) => Err(hole),
            };
            let [x, y, lower, upper, past, width] = e.at;
            let place = Place {
                counts: *counts,
                gaps: [lower, upper],
                past,
                width,
            };
            all.push(Walls {
                size: [x, y],
                place,
                adds,
                record: e.record,
            });
        }
    }
    all
}

fn capacitors(c: &content::Content, corner: &content::Corner) -> Vec<(String, Capacitor)> {
    let set = find(&c.capacitance, &corner.capacitance);
    let other = set.and_then(|s| find(&c.capacitance, s.like.as_ref()?));
    let mut all: BTreeMap<String, Capacitor> = BTreeMap::new();
    for s in [other, set].into_iter().flatten() {
        all.extend(s.capacitors.iter().cloned());
    }
    all.into_iter().collect()
}

#[cfg(test)]
#[path = "solved_tests.rs"]
mod solved_tests;
