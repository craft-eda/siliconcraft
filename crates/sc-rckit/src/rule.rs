//! The reference rule for the sizes of a design.
//!
//! A file can say that all sizes of a design are multiplied by a number first (`drawn_scale`), because the process
//! shrinks what is drawn. This is the one place that does it: every size of a question goes in times that number, and
//! every length of an answer comes out over it, so a length is the one in the design on both sides. What is for each um is
//! for each um of the design. A charge, a part and a resistance of a cut stay as they are.
//!
//! [`crate::Corner`] gives no other rule, so nobody can ask for a size of the design without this. With a scale of 1 each
//! question and each answer is the same to the bit, and no metal is copied.

use std::borrow::Cow;

use sc_rcmodel::rule::{
    self, Ahead, Around, AroundCut, Beside, Covers, End, First, Lack, LayerId, LayerInfo, Marks,
    Mask, NeighbourEnd, PerUm, Pin, Plane, Plates, Prepared, Rect, Scratch, Second, Shape, Side,
    Stop, Third, ViaId, Wire,
};
use sc_rcmodel::{Fault, Kit};

/// A corner of a file, ready for questions in the sizes of a design. See [`sc_rcmodel::rule::Rule`] for each of them.
#[derive(Debug)]
pub struct Rule {
    of_file: rule::Rule,
    /// What the sizes of the design are multiplied by.
    scale: f64,
    /// The layers with the sizes of the design.
    layers: Vec<(LayerId, LayerInfo)>,
}

impl Rule {
    pub(crate) fn new(kit: &Kit, corner: &str) -> Result<Self, Fault> {
        let of_file = rule::Rule::new(kit, Some(corner))?;
        let scale = kit.content().drawn_scale;
        let drawn = |l: &LayerInfo| LayerInfo {
            width: l.width.map(|w| w.map(|w| w / scale)),
            spacing: l.spacing / scale,
            ..l.clone()
        };
        let layers = of_file.layers().map(|(id, l)| (id, drawn(l))).collect();
        Ok(Self {
            of_file,
            scale,
            layers,
        })
    }

    /// Sizes of the design as the file has them.
    pub(crate) fn inside<const N: usize>(&self, um: [f64; N]) -> [f64; N] {
        um.map(|v| v * self.scale)
    }

    /// Lengths of an answer as the design has them.
    fn outside<const N: usize>(&self, um: [f64; N]) -> [f64; N] {
        um.map(|v| v / self.scale)
    }

    fn whole(&self) -> bool {
        self.scale.to_bits() == 1.0_f64.to_bits()
    }

    fn shapes<'a>(&self, metal: &'a [Shape]) -> Cow<'a, [Shape]> {
        if self.whole() {
            return Cow::Borrowed(metal);
        }
        let of = |s: &Shape| Shape {
            across: self.inside(s.across),
            along: self.inside(s.along),
            mask: s.mask,
        };
        metal.iter().map(of).collect()
    }

    fn rects<'a>(&self, metal: &'a [Rect]) -> Cow<'a, [Rect]> {
        if self.whole() {
            return Cow::Borrowed(metal);
        }
        let of = |r: &Rect| Rect {
            across: self.inside(r.across),
            along: self.inside(r.along),
        };
        metal.iter().map(of).collect()
    }

    fn wire(&self, w: &Wire) -> Wire {
        let side = |b: Beside| Beside {
            spacing: b.spacing * self.scale,
            width: b.width * self.scale,
            mask: b.mask,
        };
        Wire {
            layer: w.layer,
            width: w.width * self.scale,
            mask: w.mask,
            sides: w.sides.map(|s| s.map(side)),
        }
    }

    /// The metal of [`First::Metal`] on each side, which [`Rule::first`] puts in place.
    fn near<'a>(&self, first: &[First<'a>; 2]) -> [Cow<'a, [Shape]>; 2] {
        first.map(|f| match f {
            First::Metal(metal) => self.shapes(metal),
            _ => Cow::Borrowed(&[][..]),
        })
    }

    fn first<'a>(&self, first: First<'_>, metal: &'a [Shape]) -> First<'a> {
        debug_assert!(metal.is_empty() || matches!(first, First::Metal(_)));
        match first {
            First::Nothing => First::Nothing,
            First::Window(at) => First::Window(at * self.scale),
            First::Wires {
                width,
                spacing,
                masks,
                layer,
            } => First::Wires {
                width: width * self.scale,
                spacing: spacing * self.scale,
                masks,
                layer,
            },
            // The list is not exhaustive for other crates; what is there besides has metal.
            _ => First::Metal(metal),
        }
    }

    fn stop<'a>(&self, stop: &Stop<'_>, metal: &'a [Shape]) -> Stop<'a> {
        let ahead = |a: Ahead| Ahead {
            gap: a.gap * self.scale,
            width: a.width * self.scale,
            mask: a.mask,
        };
        Stop {
            at: stop.at,
            width: stop.width * self.scale,
            run: stop.run * self.scale,
            ahead: stop.ahead.map(ahead),
            metal,
            stops: stop.stops,
        }
    }

    /// See [`rule::Rule::layer`].
    #[must_use]
    pub fn layer(&self, name: &str) -> Option<LayerId> {
        self.of_file.layer(name)
    }

    /// All layers, in the order of the file, with the sizes of the design.
    pub fn layers(&self) -> impl Iterator<Item = (LayerId, &LayerInfo)> {
        self.layers.iter().map(|(id, l)| (*id, l))
    }

    /// What the file says about a layer, with the sizes of the design.
    #[must_use]
    pub fn info(&self, layer: LayerId) -> Option<&LayerInfo> {
        self.layers.iter().find(|l| l.0 == layer).map(|l| &l.1)
    }

    /// See [`rule::Rule::planes`].
    #[must_use]
    pub fn planes(&self, layer: LayerId, side: Side) -> [Option<Plane>; 4] {
        self.of_file.planes(layer, side)
    }

    /// See [`rule::Rule::next`].
    #[must_use]
    pub fn next(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.of_file.next(layer)
    }

    /// See [`rule::Rule::second`].
    #[must_use]
    pub fn second(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.of_file.second(layer)
    }

    /// See [`rule::Rule::third`].
    #[must_use]
    pub fn third(&self, layer: LayerId) -> [Option<LayerId>; 2] {
        self.of_file.third(layer)
    }

    /// See [`rule::Rule::third_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn third_reach(&self, layer: LayerId, side: Side) -> Result<f64, Lack> {
        Ok(self.of_file.third_reach(layer, side)? / self.scale)
    }

    /// See [`rule::Rule::second_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn second_reach(&self, p: &Prepared, side: Side) -> Result<[f64; 2], Lack> {
        Ok(self.outside(self.of_file.second_reach(p, side)?))
    }

    /// See [`rule::Rule::next_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn next_reach(&self, p: &mut Prepared, side: Side) -> Result<[f64; 2], Lack> {
        Ok(self.outside(self.of_file.next_reach(p, side)?))
    }

    /// See [`rule::Rule::end_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn end_reach(&self, layer: LayerId, side: Side) -> Result<f64, Lack> {
        Ok(self.of_file.end_reach(layer, side)? / self.scale)
    }

    /// See [`rule::Rule::end_rows`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn end_rows(&self, layer: LayerId, side: Side) -> Result<[f64; 2], Lack> {
        Ok(self.outside(self.of_file.end_rows(layer, side)?))
    }

    /// See [`rule::Rule::ahead_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn ahead_reach(&self, layer: LayerId) -> Result<f64, Lack> {
        Ok(self.of_file.ahead_reach(layer)? / self.scale)
    }

    /// See [`rule::Rule::neighbour_width`].
    #[must_use]
    pub fn neighbour_width(&self, layer: LayerId) -> bool {
        self.of_file.neighbour_width(layer)
    }

    /// See [`rule::Rule::furthest_neighbour`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn furthest_neighbour(&self, layer: LayerId) -> Result<f64, Lack> {
        Ok(self.of_file.furthest_neighbour(layer)? / self.scale)
    }

    /// See [`rule::Rule::neighbour_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn neighbour_reach(
        &self,
        p: &mut Prepared,
        end: &NeighbourEnd,
        scratch: &mut Scratch,
    ) -> Result<f64, Lack> {
        let [low, high] = self.near(&end.first);
        let end = NeighbourEnd {
            side: end.side,
            first: [
                self.first(end.first[0], &low),
                self.first(end.first[1], &high),
            ],
            wire: self.inside(end.wire),
            half: end.half.map(|um| um * self.scale),
        };
        Ok(self.of_file.neighbour_reach(p, &end, scratch)? / self.scale)
    }

    /// See [`rule::Rule::prepare`].
    ///
    /// # Errors
    /// Why the file has no capacitance for the wire.
    pub fn prepare(&self, w: &Wire, out: &mut Prepared) -> Result<(), Lack> {
        self.of_file.prepare(&self.wire(w), out)
    }

    /// See [`rule::Rule::next_metal`].
    ///
    /// # Errors
    /// Why the file does not know how the metal acts.
    pub fn next_metal(
        &self,
        layer: LayerId,
        side: Side,
        metal: &[Shape],
        scratch: &mut Scratch,
    ) -> Result<(), Lack> {
        self.of_file
            .next_metal(layer, side, &self.shapes(metal), scratch)
    }

    /// The capacitance in fF for each um of the design. See [`rule::Rule::per_um`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn per_um(
        &self,
        p: &mut Prepared,
        around: &Around,
        length: f64,
        scratch: &mut Scratch,
    ) -> Result<PerUm, Lack> {
        let [low, high] = self.near(&around.first);
        let second = around.second.map(|s| match s {
            Second::Metal(metal) => self.rects(metal),
            Second::NoLayer | Second::Share(_) => Cow::Borrowed(&[][..]),
        });
        let of = |s: Second<'_>, metal| match s {
            Second::NoLayer => Second::NoLayer,
            Second::Share(share) => Second::Share(share),
            Second::Metal(_) => Second::Metal(metal),
        };
        let around = Around {
            first: [
                self.first(around.first[0], &low),
                self.first(around.first[1], &high),
            ],
            second: [
                of(around.second[0], &second[0]),
                of(around.second[1], &second[1]),
            ],
            third: around.third.map(|t| match t {
                Third::Wires { width, spacing } => Third::Wires {
                    width: width * self.scale,
                    spacing: spacing * self.scale,
                },
                Third::NoLayer | Third::Share(_) => t,
            }),
        };
        let c = self
            .of_file
            .per_um(p, &around, length * self.scale, scratch)?;
        Ok(PerUm {
            beside: self.inside(c.beside),
            planes: c.planes.map(|side| self.inside(side)),
            marks: c.marks,
        })
    }

    /// The charge of an end in fF. See [`rule::Rule::end`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn end(
        &self,
        p: &mut Prepared,
        mask: Mask,
        stop: &Stop,
        scratch: &mut Scratch,
    ) -> Result<End, Lack> {
        let metal = self.shapes(stop.metal);
        self.of_file.end(p, mask, &self.stop(stop, &metal), scratch)
    }

    /// See [`rule::Rule::longer`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn longer(&self, layer: LayerId, mask: Mask, stop: &Stop) -> Result<f64, Lack> {
        let metal = self.shapes(stop.metal);
        let um = self.of_file.longer(layer, mask, &self.stop(stop, &metal))?;
        Ok(um / self.scale)
    }

    /// See [`rule::Rule::via`].
    #[must_use]
    pub fn via(&self, lower: Option<LayerId>, upper: LayerId, size: [f64; 2]) -> Option<ViaId> {
        self.of_file.via(lower, upper, self.inside(size))
    }

    /// What a cut adds in fF. See [`rule::Rule::cut`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn cut(
        &self,
        via: ViaId,
        size: [f64; 2],
        around: &AroundCut,
    ) -> Result<(f64, Marks), Lack> {
        let pin = |p: Pin| Pin {
            width: p.width * self.scale,
            past: self.inside(p.past),
            ..p
        };
        let around = AroundCut {
            gaps: around.gaps.map(|g| self.inside(g)),
            ahead: around.ahead.map(|g| self.inside(g)),
            pin: around.pin.map(pin),
        };
        self.of_file.cut(via, self.inside(size), &around)
    }

    /// See [`rule::Rule::cut_reach`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn cut_reach(&self, via: ViaId) -> Result<[f64; 2], Lack> {
        Ok(self.outside(self.of_file.cut_reach(via)?))
    }

    /// The capacitance for each um2 of the design. See [`rule::Rule::plates`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn plates(&self, one: LayerId, other: LayerId) -> Result<Plates, Lack> {
        let p = self.of_file.plates(one, other)?;
        Ok(Plates {
            height: p.height / self.scale,
            per_area: p.per_area * self.scale * self.scale,
        })
    }

    /// The resistance in ohm for each um of the design. See [`rule::Rule::ohm_per_um`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn ohm_per_um(
        &self,
        w: &Wire,
        temperature: f64,
        density: Option<f64>,
    ) -> Result<(f64, Marks), Lack> {
        let (ohm, marks) = self
            .of_file
            .ohm_per_um(&self.wire(w), temperature, density)?;
        Ok((ohm * self.scale, marks))
    }

    /// The resistance of a cut in ohm. See [`rule::Rule::via_ohm`].
    ///
    /// # Errors
    /// Why there is none.
    pub fn via_ohm(
        &self,
        via: ViaId,
        size: [f64; 2],
        covers: &Covers,
        temperature: f64,
    ) -> Result<f64, Lack> {
        let covers = Covers {
            both: covers.both.map(|c| self.inside(c)),
            upper: covers.upper.map(|c| self.inside(c)),
        };
        self.of_file
            .via_ohm(via, self.inside(size), &covers, temperature)
    }
}
