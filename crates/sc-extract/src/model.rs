//! The interface of a wire model that knows whole neighbourhoods.
//!
//! The pattern tables ([`craft_rcx_rules::Rules`]) look up each side of a wire alone and know only
//! which metal is above and below. A [`WireModel`] is asked for a straight piece of wire with
//! both neighbours and the wires that cross below and above at once, and gives the coupling to
//! each of them. [`crate::extract_model`] cuts the wires, asks the model and shares the answers
//! out over the nets; `around.rs` says how a wire is cut.
//!
//! Lengths are drawn lengths in um, capacitances fF per um of wire, resistances kOhm. A metal
//! is a routing layer number from 1, the lowest routing layer, as in the tables. The left side
//! of a wire is the side of the lower coordinate: the lower y of a wire along x, the lower x of
//! a wire along y. A mask is the number of the DEF `MASK`, 0 for none.

use std::sync::{Mutex, PoisonError};

pub use craft_rcmodel::rule::Rect as Shape;

pub use crate::file_model::Scratch;

/// The masks a model is asked for: none and the masks 1 to 3. The extraction reports a piece
/// with a higher mask number as not covered and does not ask.
pub const MASKS: usize = 4;

/// A wire beside a piece of wire: the nearest one on its side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbour {
    /// The distance from edge to edge.
    pub gap_um: f64,
    /// The width of the neighbour across the piece. Where [`WireModel::neighbour_width`] says that it counts, it is with all
    /// metal of its net that it touches there, pins too, else that of its joined wires or of the nearest pin alone.
    pub width_um: f64,
    /// The mask of the neighbour.
    pub mask: u8,
}

/// A straight piece of wire and the wires beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    /// The metal.
    pub metal: u8,
    /// The width of the wire.
    pub width_um: f64,
    /// The mask of the wire.
    pub mask: u8,
    /// The neighbour on the side of the lower coordinate, `None` for none in reach.
    pub left: Option<Neighbour>,
    /// The neighbour on the side of the higher coordinate, `None` for none in reach.
    pub right: Option<Neighbour>,
}

/// A rectangle of metal on the next layer of a side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Near {
    /// Across from the middle of the wire, and along it from one place for all rectangles, in um. It can lie beside
    /// the wire, and before or past the piece.
    pub shape: Shape,
    /// The mask of the metal; `u8::MAX` for a shape that gives none on a layer with several.
    pub mask: u8,
}

/// The wires of a metal around a piece of wire that they do not touch, by their mean.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mean {
    /// The width in um, 0 for no wires.
    pub width_um: f64,
    /// The distance from one to the next in um, 0 for a solid plate.
    pub space_um: f64,
}

/// The metal below and above a piece of wire.
///
/// Rectangles are those of all nets, that of the wire too, as they are drawn. They can touch and lie on each
/// other; only what they cover together counts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Around<'a> {
    /// The length of the piece in um.
    pub length_um: f64,
    /// On the next metal around several pieces of the wire: what [`WireModel::window`] was given last.
    pub next: [&'a [Near]; 2],
    /// Where the piece begins along the wire, in the places of `next`.
    pub from_um: f64,
    /// Two metals away; `None` for a solid plate.
    pub second: [Option<&'a [Shape]>; 2],
    /// Three metals away; `None` for a solid plate.
    pub third: [Option<Mean>; 2],
}

/// The metal in front of the end of a wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ahead {
    /// The distance in um.
    pub gap_um: f64,
    /// Its width across the wire in um.
    pub width_um: f64,
    /// Its mask.
    pub mask: u8,
}

/// An end of a wire, as far as its length depends on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireEnd {
    /// The width of the wire in um.
    pub width_um: f64,
    /// Its mask.
    pub mask: u8,
    /// How long the metal has the two sides that it has here, seen from the end, in um.
    pub run_um: f64,
    /// The nearest metal in front of it.
    pub ahead: Option<Ahead>,
}

/// An end of the metal of a net, at an end of a piece.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tip<'a> {
    /// At the end of the piece, not at its start.
    pub at_end: bool,
    /// How long the metal has the two sides that it has here, seen from the end, in um.
    pub run_um: f64,
    /// The nearest metal in front of it.
    pub ahead: Option<Ahead>,
    /// All metal of its own layer past it, as far as [`WireModel::front_reach`] says, that of the net too: across
    /// from the middle of the wire as drawn, and along from the start of the piece. An end of a rectangle that faces
    /// the wire is where the process puts it.
    pub front: &'a [Near],
}

/// The capacitance towards one side in fF per um.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayerCap {
    /// To all metal on the next layer.
    pub crossing: f64,
    /// To what lies behind them, which the extraction adds to ground.
    pub ground: f64,
    /// To the second metal, whether it is a plate or has shapes.
    pub behind: f64,
    /// To the wires of the third metal.
    pub third: f64,
}

/// What a model knows of the metal two metals away on one side of the wires of a metal.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Beyond {
    /// Nothing to say: there is none, or the model takes all of it as a solid plate.
    #[default]
    Nothing,
    /// It is a solid plate because the model lacks numbers for it, and why. The extraction reports the
    /// length of wire (`EXT0130`).
    Plate(&'static str),
    /// It knows how the metal acts. Metal further out than this has no say.
    Metal {
        /// From the middle of the wire to each side in um.
        across_um: f64,
        /// Past each end of the piece in um.
        along_um: f64,
    },
}

/// The capacitance of a piece of wire in fF per um. A value for a neighbour or a crossing that
/// the question does not have is added to ground.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WireCap {
    /// To the left neighbour.
    pub left: f64,
    /// To the right neighbour.
    pub right: f64,
    /// Downwards.
    pub below: LayerCap,
    /// Upwards.
    pub above: LayerCap,
    /// Downwards and upwards: the metal on the next layer has a size that the model does not have, and the nearest one that
    /// it has counts.
    pub nearest: [bool; 2],
}

impl WireCap {
    fn values(&self) -> [f64; 10] {
        [
            self.left,
            self.right,
            self.below.crossing,
            self.below.ground,
            self.below.behind,
            self.below.third,
            self.above.crossing,
            self.above.ground,
            self.above.behind,
            self.above.third,
        ]
    }

    /// True when every value is a finite number of at least 0.
    pub(crate) fn usable(&self) -> bool {
        self.values().into_iter().all(usable)
    }

    /// True when every value is a finite number.
    pub(crate) fn finite(&self) -> bool {
        self.values().into_iter().all(f64::is_finite)
    }
}

/// True for a finite number of at least 0.
pub(crate) fn usable(v: f64) -> bool {
    v.is_finite() && v >= 0.0
}

/// The metal of one layer around a cut: the ends of a rectangle along x and y in um, from the
/// centre of the cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pad {
    /// The ends along x.
    pub x: [f64; 2],
    /// The ends along y.
    pub y: [f64; 2],
}

/// One cut of a via, as it is placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViaCut {
    /// The metal below; the cut joins it to the next metal.
    pub below: u8,
    /// The size along x and y in um, `None` when the via definition has no cut shape.
    pub size_um: Option<[f64; 2]>,
    /// The pads of the via definition on the metal below and above. The wires that end on the
    /// via are not in them.
    pub pads: [Pad; 2],
}

/// What is around a cut on one of the two metals that it joins.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AtCut {
    /// The gaps in um to the nearest metal of other nets on both sides, across the way that the wires of the layer run, from
    /// the edge of the metal of the net at the cut. `None` without any within [`WireModel::cut_reach`].
    pub gaps_um: [Option<f64>; 2],
    /// The distance in um to the next metal of other nets along that way, from each end of the metal of the net there, over
    /// its width. `None` without any within that reach, and where the metal goes on.
    pub ahead_um: [Option<f64>; 2],
    /// The part of the cut that pins of the net cover, from 0 to 1. Their charge is that of the cell.
    pub on_pin: f64,
    /// The part that they cover of a frame around the cut, half of the cut wide on each side, from 0 to 1.
    pub pin_frame: f64,
    /// How wide these pins are in um across the way that the wires run, through the middle of the cut.
    pub pin_width_um: f64,
    /// How far these pins go past the cut in um, to both sides along the way that the wires run.
    pub past_um: [f64; 2],
}

/// What the cuts of a via add.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CutCap {
    /// In fF, for both pads.
    pub ff: f64,
    /// The cut is on a pin, and the model knows pins of one length only, so this is the value for a pin of that length.
    pub other_pin: bool,
}

/// How a wire acts on the ones beside it past its end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Past {
    /// The furthest in um that any neighbour acts past its end as if it went on.
    pub reach_um: f64,
    /// The least gap in um at which it does. A wire that ends before another one begins can lie
    /// closer to its line than any two wires beside each other, and is taken at this gap there.
    pub least_gap_um: f64,
}

/// An end of a neighbour beside a wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NeighbourEnd<'a> {
    /// Whether it is the right neighbour.
    pub right: bool,
    /// The metal on the next layer below and above, as [`WireModel::window`] got it last.
    pub next: [&'a [Near]; 2],
    /// Where the neighbour ends in silicon, along the wire from where the places of that metal are from.
    pub from_um: f64,
    /// Where the wire begins and ends, from the end of the neighbour.
    pub wire_um: [f64; 2],
    /// The distance in silicon to the next metal of the layer in line with the neighbour, whatever its net.
    pub ahead_um: Option<f64>,
}

/// A value of a model that is no value.
pub(crate) const BAD_VALUE: &str =
    "the model gave a value that is not a finite number of at least 0";

/// A model has no answer for a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoAnswer {
    /// Why, as a fixed text without numbers: the diagnostics of a run are folded by it, and the
    /// extraction adds the numbers of the first question itself.
    pub reason: &'static str,
}

/// A source of the resistance and capacitance of wires by their whole neighbourhood.
///
/// The extraction calls it from many threads in any order: the same question must have the same
/// answer. What a model cannot answer is a [`NoAnswer`], never a 0; a value that is negative or
/// not finite counts as no answer.
///
/// It is a trait and not a list of known sources, so that a test can give closed formulas. The
/// pattern tables are not an implementation of it: they pair wires with the neighbour as the
/// source and fold the coupling, which these questions and answers cannot say.
pub trait WireModel: Sync {
    /// The largest gap in um at which a wire beside a wire of `metal` is its neighbour. A side
    /// with no wire within it has none.
    fn reach_um(&self, metal: u8) -> f64;

    /// How far metal on the next layer below and above a wire with its neighbours has a say, in um: across, from
    /// the middle of the wire, and along, past each end of a piece.
    fn next_reach(&self, line: &Line, scratch: &mut Scratch) -> [[f64; 2]; 2];

    /// The capacitance per um of a piece of wire. That to each rectangle of the next layers goes into
    /// [`Scratch::next`], and the part of a plate that each shape two metals away is into [`Scratch::parts`],
    /// in their order. `scratch` keeps what one thread can use again; the answer does not depend on it.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model does not cover the question.
    fn capacitance(
        &self,
        line: &Line,
        around: &Around<'_>,
        scratch: &mut Scratch,
    ) -> Result<WireCap, NoAnswer>;

    /// Takes the metal on the next layers around a stretch of a wire of `metal`, whose neighbours' ends and pieces are asked
    /// for next, each with these lists. What a model makes of it once for all of them it keeps in `scratch`.
    fn window(&self, _metal: u8, _next: [&[Near]; 2], _scratch: &mut Scratch) {}

    /// How far past an end of a wire of `metal` metal of its own layer has a say, in um: across, from the middle of
    /// the wire, and along, from the end. 0 for a model that says nothing about it, the default.
    fn front_reach(&self, _metal: u8) -> [f64; 2] {
        [0.0; 2]
    }

    /// How far back along a wire of `metal` from an end, and how far past it, all metal on the next layer below and above
    /// has a say for the end, in um, as far across as [`Self::next_reach`] says. The larger one of this and
    /// [`Self::next_reach`] counts.
    fn end_rows(&self, _metal: u8) -> [[f64; 2]; 2] {
        [[0.0; 2]; 2]
    }

    /// How far along a wire of `metal` metal on the line of the wire, on the next layer below and above, has to be given
    /// at a piece with an end, in um past each end of the piece. The larger one of this and [`Self::next_reach`] counts.
    fn tip_reach(&self, _metal: u8) -> [f64; 2] {
        [0.0; 2]
    }

    /// The capacitance in fF of an end of the piece that [`Self::capacitance`] answered for last with this
    /// `scratch`, beside that of its length. The one to each rectangle of the next layers goes into
    /// [`Scratch::next`], and the one to each rectangle of [`Tip::front`] into [`Scratch::front`]. A value can be below 0, where an end has less to something than the piece up to it.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model has no numbers for it.
    fn tip(&self, line: &Line, tip: &Tip<'_>, scratch: &mut Scratch) -> Result<WireCap, NoAnswer>;

    /// Whether the width of a neighbour can change an answer on `metal`; the default is that it can. Where it does, a wire
    /// is asked for in one piece more for each change of that width, and an end has another last piece.
    fn neighbour_width(&self, _metal: u8) -> bool {
        true
    }

    /// Whether the metal of the wires of `metal` ends elsewhere than it is drawn; the default is that it does not,
    /// and [`Self::longer`] is not asked then.
    fn moves_ends(&self, _metal: u8) -> bool {
        false
    }

    /// How much longer than drawn the metal is at an end of a wire of `metal`, in um.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model has no number for it.
    fn longer(&self, _metal: u8, _end: &WireEnd) -> Result<f64, NoAnswer> {
        Ok(0.0)
    }

    /// What is known of the metal two metals below and above a wire with its neighbours. The default is a
    /// model that takes it as a solid plate.
    fn second(&self, _line: &Line, _scratch: &mut Scratch) -> [Beyond; 2] {
        [Beyond::Nothing; 2]
    }

    /// How far in um to look for the wires three metals below and above those of `metal`: to each side of the
    /// middle, and past each end of the piece. `None` where it does not matter what is there, so that the
    /// extraction need not look; the default.
    fn third(&self, _metal: u8, _around: &Around<'_>) -> [Option<f64>; 2] {
        [None; 2]
    }

    /// How far in um from the metal of the net at a cut, below and above, other metal has a say for [`Self::cut_cap`].
    fn cut_reach(&self, _cut: &ViaCut) -> [f64; 2] {
        [0.0; 2]
    }

    /// The capacitance in fF that the cuts of a via have in addition to its pads, once for both pads
    /// whatever the number of cuts, with what is around the first cut on the metal below and above. `None` for a model that
    /// says nothing about cuts, the default.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model has numbers for cuts, and none for this one.
    fn cut_cap(&self, _cut: &ViaCut, _around: &[AtCut; 2]) -> Result<Option<CutCap>, NoAnswer> {
        Ok(None)
    }

    /// How a wire of `metal` acts past its end on the ones beside it.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model has no numbers for the layer.
    fn past(&self, metal: u8) -> Result<Past, NoAnswer>;

    /// How far in um a neighbour of the wire acts past its end. `line` has both neighbours as they are at that end. The
    /// default is [`Past::reach_um`] for all.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model has no number for it.
    fn past_end(
        &self,
        line: &Line,
        _end: &NeighbourEnd<'_>,
        _scratch: &mut Scratch,
    ) -> Result<f64, NoAnswer> {
        self.past(line.metal).map(|p| p.reach_um)
    }

    /// The resistance per um of a piece of wire at `temp_c` degrees Celsius.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model does not cover the question.
    fn wire_res(&self, line: &Line, temp_c: f64) -> Result<f64, NoAnswer>;

    /// The resistance of one cut of a via at `temp_c` degrees Celsius. The extraction asks for the
    /// first cut and divides the answer by the number of cuts.
    ///
    /// # Errors
    /// [`NoAnswer`] when the model does not cover the question.
    fn via_res(&self, cut: &ViaCut, temp_c: f64) -> Result<f64, NoAnswer>;
}

/// A model with the temperature of the run.
#[derive(Clone, Copy)]
pub(crate) struct ModelRun<'a> {
    pub model: &'a dyn WireModel,
    pub temp_c: f64,
    /// What no task asks with at the moment: one for each thread at most.
    pub idle: &'a Mutex<Vec<Scratch>>,
}

impl ModelRun<'_> {
    /// What a task can ask with.
    pub(crate) fn scratch(&self) -> Scratch {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.pop().unwrap_or_default()
    }

    /// Takes it back for the next task.
    pub(crate) fn give_back(&self, scratch: Scratch) {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.push(scratch);
    }
}
