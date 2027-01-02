//! An interconnect model file as a [`WireModel`].
//!
//! **Layers.** The metals of the extraction are matched to the layers of the file by name; the caller gives
//! the names. What the file knows of metal beside a layer is for the next routing layer of the file. Where that is not
//! the next metal of the design (the design leaves a layer of the file out), metal on that side has
//! no answer, with a warning (`EXT0122`) when the model is made.
//!
//! **Next layers.** The file takes all metal there as the rectangles that it is, by their places. One without a
//! mask on a layer with several gets the mask that the next one along the wire does not have.
//!
//! **Neighbours.** The width of a neighbour counts for what is made of it: its etch and its bottom. The charge is that of the
//! patterns of the file, where a neighbour is as wide as the wire.
//!
//! **Prepared wires.** What depends on a wire and its neighbours only is made once and kept in the
//! [`Scratch`] of a thread, up to [`KEPT`] of them. So the memory is at most that for each thread.
//!
//! **Ends.** The metal ahead of an end is part of the question where the file has patterns for it. Where it has none, an
//! end is asked for with nothing ahead, and that is counted ([`Scratch::no_front`]). Neighbours that end where the wire does count
//! as going on past it.
//!
//! **Vias.** The metal around a cut is that of the pads of the via definition.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use sc_rckit::Corner;
use sc_rckit::metals::{Metal, metals};
use sc_rcmodel::rule::{
    self, At, Beside, First, Marks, PerUm, Prepared, Second, Side, Stop, Third, Where, Wire, Word,
};

use crate::CC_MODEL;
use crate::cells::EITHER;
use crate::codes::{EXT0004, EXT0122, EXT0130};
use crate::model::{
    Ahead, Around, AtCut, Beyond, CutCap, LayerCap, Line, Mean, Near, Neighbour, NeighbourEnd,
    NoAnswer, Past, Tip, ViaCut, WireCap, WireEnd, WireModel,
};

/// Drawn sizes in um that differ by less are the same.
const ROUNDING: f64 = 1e-9;
/// The prepared wires that a [`Scratch`] keeps.
const KEPT: usize = 512;

/// A wire with its neighbours, as a key: the metal, the width, the mask, and for each side the spacing, the width and
/// the mask.
type Key = (u8, u64, u8, [Option<(u64, u64, u8)>; 2]);

/// What one thread asks a [`WireModel`] with again and again. It belongs to one model, and no answer depends
/// on what it holds.
#[derive(Debug, Default)]
pub struct Scratch {
    /// The capacitance to each rectangle of the next layers below and above: in fF per um after
    /// [`WireModel::capacitance`], in fF after [`WireModel::tip`].
    pub next: [Vec<f64>; 2],
    /// The capacitance in fF to each rectangle past an end, after [`WireModel::tip`].
    pub front: Vec<f64>,
    /// Why the metal past the end had no say in the last answer of [`WireModel::tip`]; `None` when it had.
    pub no_front: Option<NoAnswer>,
    /// The part of a plate that each shape two metals below and above is, after [`WireModel::capacitance`].
    pub parts: [Vec<f64>; 2],
    ready: BTreeMap<Key, Result<Prepared, NoAnswer>>,
    rule: rule::Scratch,
    metal: [Vec<rule::Shape>; 2],
    /// Why the file does not know how the metal of the window acts.
    no_window: [Option<NoAnswer>; 2],
    ahead: Vec<rule::Shape>,
    /// Whether the wires three metals away were known in the last answer.
    known: [bool; 2],
}

impl Scratch {
    /// Drops the last answer, and keeps what is made once.
    pub(crate) fn forget(&mut self) {
        for list in self.next.iter_mut().chain(&mut self.parts) {
            list.clear();
        }
    }
}

/// A file for the metals of a design.
pub struct FileModel {
    corner: Arc<Corner>,
    /// From metal 1.
    metals: Vec<Metal>,
    /// See [`FileModel::plates_note`].
    plates_only: bool,
}

/// A reason of the rule as that of an answer.
fn no(lack: rule::Lack) -> NoAnswer {
    NoAnswer { reason: lack.why }
}

fn ahead(a: Ahead) -> rule::Ahead {
    rule::Ahead {
        gap: a.gap_um,
        width: a.width_um,
        mask: mask(a.mask),
    }
}

/// Whether the rule has put a word below and above.
fn has(marks: Marks, word: Word) -> [bool; 2] {
    [Where::Below, Where::Above].map(|side| marks.has(word, side))
}

fn mask(m: u8) -> rule::Mask {
    (m > 0).then(|| u32::from(m))
}

impl FileModel {
    /// The model for a design whose metals, from 1 up, have the layers `layers` of the file. Also the
    /// warnings about metals whose neighbours in the file are not those of the design, and about those whose thickness
    /// follows the density (`RCM0305`).
    ///
    /// # Errors
    /// `EXT0004` for a name that the file does not have; the message has all of them.
    pub fn new(
        corner: impl Into<Arc<Corner>>,
        layers: &[&str],
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let corner = corner.into();
        let (metals, breaks) = metals(corner.rule(), layers).map_err(|lost| {
            Diagnostic::new(
                EXT0004,
                format!(
                    "the model file has no layer {}; its layers of wires are {}",
                    lost.join(", "),
                    corner.layer_names()
                ),
            )
        })?;
        let name = |l| corner.rule().info(l).map_or("", |l| l.name.as_str());
        let notes: Vec<Diagnostic> = breaks
            .iter()
            .map(|b| {
                Diagnostic::new(
                    EXT0122,
                    format!(
                        "the next metal {} {} in the design is {}, and in the model file {}; pieces with crossing wires there have no answer",
                        ["below", "above"][b.side],
                        name(b.layer),
                        name(b.design),
                        b.file.map_or("there is none", name)
                    ),
                )
            })
            .chain(corner.thickness_note(&metals))
            .collect();
        let mut model = Self {
            corner,
            metals,
            plates_only: false,
        };
        model.plates_only = model.knows_no_second();
        Ok((model, notes))
    }

    /// The corner of the file.
    #[must_use]
    pub fn corner(&self) -> &Corner {
        &self.corner
    }

    /// The note of a file that knows nothing about second layers, which are all solid plates then.
    /// Single layers that it lacks are reported with the length of wire.
    #[must_use]
    pub fn plates_note(&self) -> Option<Diagnostic> {
        self.plates_only.then(|| {
            Diagnostic::new(
                EXT0130,
                "the model file knows nothing about wires two layers away: each second layer is taken as a solid plate, and its wires get no coupling from there",
            )
        })
    }

    /// Whether the file has second layers and knows the wires of none.
    fn knows_no_second(&self) -> bool {
        let rule = self.corner.rule();
        let mut there = false;
        let mut ready = Prepared::default();
        for m in &self.metals {
            let wire = Wire {
                layer: m.layer,
                width: rule.info(m.layer).and_then(|l| l.width[0]).unwrap_or(0.0),
                mask: None,
                sides: [None; 2],
            };
            let known = rule.prepare(&wire, &mut ready).is_ok();
            for (on, side) in rule
                .second(m.layer)
                .into_iter()
                .zip([Side::Below, Side::Above])
            {
                if on.is_some() {
                    there = true;
                    if known && rule.second_reach(&ready, side).is_ok() {
                        return false;
                    }
                }
            }
        }
        there
    }

    fn metal(&self, metal: u8) -> Result<&Metal, NoAnswer> {
        usize::from(metal)
            .checked_sub(1)
            .and_then(|i| self.metals.get(i))
            .ok_or(NoAnswer {
                reason: "the metal has no layer in the model file",
            })
    }

    fn drawn(&self, line: &Line) -> Result<Wire, NoAnswer> {
        let side = |n: Option<Neighbour>| {
            n.map(|n| Beside {
                spacing: n.gap_um,
                width: n.width_um,
                mask: mask(n.mask),
            })
        };
        Ok(Wire {
            layer: self.metal(line.metal)?.layer,
            width: line.width_um,
            mask: mask(line.mask),
            sides: [side(line.left), side(line.right)],
        })
    }

    /// What is behind the next layers, as the rule asks for it. A layer that the design does not use has no metal;
    /// one that it uses and that nothing is known of is a plate.
    fn behind<'a>(
        &self,
        layer: rule::LayerId,
        around: &Around<'a>,
    ) -> ([Second<'a>; 2], [Third; 2]) {
        let rule = self.corner.rule();
        let used = |l| self.metals.iter().any(|m| m.layer == l);
        let (second, third) = (rule.second(layer), rule.third(layer));
        (
            [0, 1].map(|side| match (second[side], around.second[side]) {
                (None, _) => Second::NoLayer,
                (Some(l), _) if !used(l) => Second::Share(0.0),
                (Some(_), None) => Second::Share(1.0),
                (Some(_), Some(shapes)) => Second::Metal(shapes),
            }),
            [0, 1].map(|side| match (third[side], around.third[side]) {
                (None, _) => Third::NoLayer,
                (Some(l), _) if !used(l) => Third::Share(0.0),
                (Some(_), None) => Third::Share(1.0),
                (Some(_), Some(m)) if m.width_um <= 0.0 => Third::Share(0.0),
                (Some(_), Some(Mean { width_um, space_um })) => Third::Wires {
                    width: width_um,
                    spacing: space_um,
                },
            }),
        )
    }

    /// The planes of an answer as the sides of a wire. `next` are the rectangles of the next layers and `third`
    /// says whether wires are known three metals away; a plate there is ground.
    fn sides(
        &self,
        layer: rule::LayerId,
        planes: [[f64; 4]; 2],
        next: &[Vec<f64>; 2],
        known: [bool; 2],
    ) -> [LayerCap; 2] {
        let rule = self.corner.rule();
        let (second, third) = (rule.second(layer), rule.third(layer));
        [0, 1].map(|side| {
            let [near, behind, far, last] = planes[side];
            // A next layer without metal gets nothing, and the substrate can be the second plane.
            let crossing: f64 = next[side].iter().sum();
            // Without metal there what is given to the layer is ground; else the rectangles have all of it.
            let rest = if next[side].is_empty() { near } else { 0.0 };
            let behind_it = if second[side].is_some() { behind } else { 0.0 };
            let wires = third[side].is_some() && known[side];
            let of_third = if wires { far } else { 0.0 };
            LayerCap {
                crossing,
                ground: rest + (behind - behind_it) + (far - of_third) + last,
                behind: behind_it,
                third: of_third,
            }
        })
    }
}

/// Whether the layer has a rule for line ends. The rule has no question for it, so some ends are tried.
fn moves_ends(corner: &Corner, layer: rule::LayerId) -> bool {
    let of = corner.rule();
    let Some(info) = of.info(layer) else {
        return false;
    };
    let width = info.width[0].unwrap_or(0.0);
    let masks: Vec<rule::Mask> = if info.masks.is_empty() {
        vec![None]
    } else {
        info.masks.iter().copied().map(Some).collect()
    };
    let gaps = [None, Some(info.spacing), Some(3.0 * info.spacing)];
    masks.iter().any(|mask| {
        gaps.iter().any(|gap| {
            let ahead = gap.map(|gap| rule::Ahead {
                gap,
                width,
                mask: *mask,
            });
            let stop = Stop {
                at: At::End,
                width,
                run: 100.0 * width,
                ahead,
                metal: &[],
                stops: [false; 2],
            };
            of.longer(layer, *mask, &stop) != Ok(0.0)
        })
    })
}

/// Takes the rectangles of a side for the rule, those without a mask with one.
fn metal_of(near: &[Near], out: &mut Vec<rule::Shape>) {
    let middle = |n: &Near| n.shape.along[0] + n.shape.along[1];
    out.clear();
    out.extend(near.iter().map(|n| {
        let mask = if n.mask == EITHER {
            let known = near.iter().filter(|o| (1..=2).contains(&o.mask));
            let next = known.min_by(|a, b| {
                let far = |o: &Near| (middle(o) - middle(n)).abs();
                far(a).total_cmp(&far(b))
            });
            next.map_or(1, |o| 3 - o.mask)
        } else {
            n.mask
        };
        rule::Shape {
            across: n.shape.across,
            along: n.shape.along,
            mask: self::mask(mask),
        }
    }));
}

impl FileModel {
    /// The kind of via of a cut in the file, and its size.
    fn cut(&self, cut: &ViaCut) -> Result<(rule::ViaId, [f64; 2]), NoAnswer> {
        let lower = self.metal(cut.below)?.layer;
        let upper = self.metal(cut.below.saturating_add(1))?.layer;
        let size = cut.size_um.ok_or(NoAnswer {
            reason: "the via definition has no cut shape",
        })?;
        let via = self.corner.rule().via(Some(lower), upper, size);
        let via = via.ok_or(NoAnswer {
            reason: "the file has no via of this size between the two layers",
        })?;
        Ok((via, size))
    }

    /// The wire of a question, made ready once for all that is around it.
    fn ready<'s>(
        &self,
        line: &Line,
        kept: &'s mut BTreeMap<Key, Result<Prepared, NoAnswer>>,
    ) -> Result<&'s mut Prepared, NoAnswer> {
        let side =
            |n: Option<Neighbour>| n.map(|n| (n.gap_um.to_bits(), n.width_um.to_bits(), n.mask));
        let sides = [side(line.left), side(line.right)];
        let key = (line.metal, line.width_um.to_bits(), line.mask, sides);
        if kept.len() >= KEPT && !kept.contains_key(&key) {
            kept.clear();
        }
        let ready = kept.entry(key).or_insert_with(|| {
            let mut ready = Prepared::default();
            let wire = self.drawn(line)?;
            let made = self.corner.rule().prepare(&wire, &mut ready);
            made.map(|()| ready).map_err(no)
        });
        ready.as_mut().map_err(|e| *e)
    }
}

impl WireModel for FileModel {
    /// Ten of the smallest pitches of the layer, the window of the pattern tables. The file goes on
    /// to a lone wire without a step, so a neighbour just past it makes no jump.
    fn reach_um(&self, metal: u8) -> f64 {
        #[allow(clippy::cast_precision_loss, reason = "a small constant")]
        let pitches = CC_MODEL as f64;
        let layer = self.metal(metal).ok();
        let info = layer.and_then(|m| self.corner.rule().info(m.layer));
        info.map_or(0.0, |l| pitches * (l.width[0].unwrap_or(0.0) + l.spacing))
    }

    fn next_reach(&self, line: &Line, scratch: &mut Scratch) -> [[f64; 2]; 2] {
        // Without an answer for the wire there is none for the metal around it, and that is reported.
        let Ok(ready) = self.ready(line, &mut scratch.ready) else {
            return [[0.0; 2]; 2];
        };
        let rule = self.corner.rule();
        [Side::Below, Side::Above].map(|side| rule.next_reach(ready, side).unwrap_or_default())
    }

    fn tip_reach(&self, metal: u8) -> [f64; 2] {
        let Ok(metal) = self.metal(metal) else {
            return [0.0; 2];
        };
        let rule = self.corner.rule();
        [Side::Below, Side::Above].map(|side| rule.end_reach(metal.layer, side).unwrap_or_default())
    }

    fn end_rows(&self, metal: u8) -> [[f64; 2]; 2] {
        let Ok(metal) = self.metal(metal) else {
            return [[0.0; 2]; 2];
        };
        let rule = self.corner.rule();
        [Side::Below, Side::Above].map(|side| rule.end_rows(metal.layer, side).unwrap_or_default())
    }

    fn window(&self, metal: u8, next: [&[Near]; 2], scratch: &mut Scratch) {
        scratch.no_window = [None; 2];
        let Ok(metal) = self.metal(metal) else {
            return;
        };
        let rule = self.corner.rule();
        let on = rule.next(metal.layer);
        for (side, up) in [Side::Below, Side::Above].into_iter().zip([0, 1]) {
            if on[up].is_none() || next[up].is_empty() {
                continue;
            }
            metal_of(next[up], &mut scratch.metal[up]);
            let taken = rule.next_metal(metal.layer, side, &scratch.metal[up], &mut scratch.rule);
            scratch.no_window[up] = taken.err().map(no);
        }
    }

    /// As far to the side as ahead. An end that faces the wire is closer in silicon than drawn, by less than a width.
    fn front_reach(&self, metal: u8) -> [f64; 2] {
        let Ok(metal) = self.metal(metal) else {
            return [0.0; 2];
        };
        let rule = self.corner.rule();
        let width = rule.info(metal.layer).and_then(|l| l.width[0]);
        let reach = rule.ahead_reach(metal.layer);
        reach.map_or([0.0; 2], |r| [r + width.unwrap_or(0.0); 2])
    }

    fn capacitance(
        &self,
        line: &Line,
        around: &Around<'_>,
        scratch: &mut Scratch,
    ) -> Result<WireCap, NoAnswer> {
        let metal = self.metal(line.metal)?;
        // The rule has one reason for all drawn sizes.
        let smallest = self
            .corner
            .rule()
            .info(metal.layer)
            .map_or(0.0, |l| l.spacing);
        let gaps = [line.left, line.right].into_iter().flatten();
        if gaps.into_iter().any(|n| n.gap_um < smallest - ROUNDING) {
            return Err(NoAnswer {
                reason: "a gap is below the smallest spacing of the layer",
            });
        }
        for side in [0, 1] {
            // Metal on a layer that the file does not have next has no answer.
            if metal.next[side].is_none() && !around.next[side].is_empty() {
                return Err(NoAnswer {
                    reason: "the next metal of the design is not the next layer of the model file",
                });
            }
            if let Some(why) = scratch.no_window[side] {
                return Err(why);
            }
        }
        let ready = self.ready(line, &mut scratch.ready)?;
        let (second, third) = self.behind(metal.layer, around);
        let rule = self.corner.rule();
        let on = rule.next(metal.layer);
        let asked = rule::Around {
            // A layer of the file that the design does not use has no metal.
            first: [0, 1].map(|side| match (on[side], around.next[side]) {
                (None, _) | (_, []) => First::Nothing,
                _ => First::Window(around.from_um),
            }),
            second,
            third,
        };
        let found = rule.per_um(ready, &asked, around.length_um, &mut scratch.rule);
        let found: PerUm = found.map_err(no)?;
        for side in [0, 1] {
            let all = found.planes[side][0];
            let parts = &scratch.rule.next[side];
            scratch.next[side].clear();
            scratch.next[side].extend(parts.iter().map(|p| p * all));
            let shapes = around.second[side].map_or(0, <[_]>::len);
            scratch.parts[side].clear();
            scratch.parts[side].extend_from_slice(&scratch.rule.parts[side]);
            scratch.parts[side].resize(shapes, 0.0);
        }
        let known = around.third.map(|t| t.is_some());
        let [below, above] = self.sides(metal.layer, found.planes, &scratch.next, known);
        scratch.known = known;
        Ok(WireCap {
            left: found.beside[0],
            right: found.beside[1],
            below,
            above,
            nearest: has(found.marks, Word::Beyond),
        })
    }

    fn tip(&self, line: &Line, tip: &Tip<'_>, scratch: &mut Scratch) -> Result<WireCap, NoAnswer> {
        let layer = self.metal(line.metal)?.layer;
        let rule = self.corner.rule();
        let lack = rule.ahead_reach(layer).err().map(no);
        scratch.no_front = lack.filter(|_| tip.ahead.is_some());
        metal_of(lack.map_or(tip.front, |_| &[]), &mut scratch.ahead);
        let mut stop = Stop {
            at: if tip.at_end { At::End } else { At::Start },
            width: line.width_um,
            run: tip.run_um,
            ahead: tip.ahead.map(ahead),
            metal: &scratch.ahead,
            stops: [false; 2],
        };
        let ready = self.ready(line, &mut scratch.ready)?;
        let mut end = rule.end(ready, mask(line.mask), &stop, &mut scratch.rule);
        if let Err(why) = end
            && !stop.metal.is_empty()
        {
            // The end itself can still have an answer.
            stop.metal = &[];
            scratch.no_front = Some(no(why));
            end = rule.end(ready, mask(line.mask), &stop, &mut scratch.rule);
        }
        let end = end.map_err(no)?;
        for side in [0, 1] {
            scratch.next[side].clear();
            scratch.next[side].extend_from_slice(&scratch.rule.ends[side]);
        }
        scratch.front.clear();
        scratch.front.extend_from_slice(&scratch.rule.ahead);
        scratch.front.resize(tip.front.len(), 0.0);
        let [below, above] = self.sides(layer, end.planes, &scratch.next, scratch.known);
        Ok(WireCap {
            left: end.beside[0],
            right: end.beside[1],
            below,
            above,
            nearest: [false; 2],
        })
    }

    fn neighbour_width(&self, metal: u8) -> bool {
        let layer = self.metal(metal).map(|m| m.layer);
        layer.is_ok_and(|l| self.corner.rule().neighbour_width(l))
    }

    fn moves_ends(&self, metal: u8) -> bool {
        let layer = self.metal(metal).map(|m| m.layer);
        layer.is_ok_and(|l| moves_ends(&self.corner, l))
    }

    fn longer(&self, metal: u8, end: &WireEnd) -> Result<f64, NoAnswer> {
        let stop = Stop {
            at: At::End,
            width: end.width_um,
            run: end.run_um,
            ahead: end.ahead.map(ahead),
            metal: &[],
            stops: [false; 2],
        };
        let layer = self.metal(metal)?.layer;
        let found = self.corner.rule().longer(layer, mask(end.mask), &stop);
        found.map_err(no)
    }

    /// What the file knows of the second layers, where they are those of the design.
    fn second(&self, line: &Line, scratch: &mut Scratch) -> [Beyond; 2] {
        let Ok(metal) = self.metal(line.metal) else {
            return [Beyond::Nothing; 2];
        };
        let rule = self.corner.rule();
        let in_file = rule.second(metal.layer);
        // [`FileModel::plates_note`] has said so for all layers.
        if self.plates_only {
            return [Beyond::Nothing; 2];
        }
        // Without an answer for the wire there is none for the metal behind it, and that is reported.
        let Ok(ready) = self.ready(line, &mut scratch.ready) else {
            return [Beyond::Nothing; 2];
        };
        [0, 1].map(|side| {
            let next = metal.next[side];
            let next = next.and_then(|n| self.metals.iter().find(|m| m.layer == n));
            let (Some(next), Some(layer)) = (next, in_file[side]) else {
                return Beyond::Nothing;
            };
            if next.next[side] != Some(layer) {
                return Beyond::Plate(
                    "the second metal of the design is not that of the model file",
                );
            }
            match rule.second_reach(ready, [Side::Below, Side::Above][side]) {
                Ok([across_um, along_um]) => Beyond::Metal {
                    across_um,
                    along_um,
                },
                Err(lack) => Beyond::Plate(lack.why),
            }
        })
    }

    fn third(&self, metal: u8, around: &Around<'_>) -> [Option<f64>; 2] {
        let at = usize::from(metal);
        let Ok(metal) = self.metal(metal) else {
            return [None; 2];
        };
        let rule = self.corner.rule();
        let in_file = rule.third(metal.layer);
        // Counted from 1, so three down and three up, where the design has the layers of the file.
        let in_design = [at.checked_sub(4), Some(at + 2)];
        let in_design = in_design.map(|i| i.and_then(|i| self.metals.get(i)).map(|m| m.layer));
        let (second, _) = self.behind(metal.layer, around);
        [(0, Side::Below), (1, Side::Above)].map(|(i, side)| {
            let needed = in_design[i].is_some() && in_design[i] == in_file[i];
            // Behind a plate it is hidden.
            let hidden = match second[i] {
                Second::NoLayer => true,
                Second::Share(s) => s >= 1.0,
                Second::Metal(_) => false,
            };
            (needed && !hidden).then(|| rule.third_reach(metal.layer, side).ok())?
        })
    }

    fn past(&self, metal: u8) -> Result<Past, NoAnswer> {
        let layer = self.metal(metal)?.layer;
        let rule = self.corner.rule();
        Ok(Past {
            reach_um: rule.furthest_neighbour(layer).map_err(no)?.max(0.0),
            least_gap_um: rule.info(layer).map_or(0.0, |l| l.spacing),
        })
    }

    fn past_end(
        &self,
        line: &Line,
        end: &NeighbourEnd<'_>,
        scratch: &mut Scratch,
    ) -> Result<f64, NoAnswer> {
        if let Some(why) = scratch.no_window.into_iter().flatten().next() {
            return Err(why);
        }
        let metal = self.metal(line.metal)?;
        let on = self.corner.rule().next(metal.layer);
        let first = [0, 1].map(|side| match (on[side], end.next[side]) {
            (None, _) | (_, []) => First::Nothing,
            _ => First::Window(end.from_um),
        });
        let ready = self.ready(line, &mut scratch.ready)?;
        let end = rule::NeighbourEnd {
            side: usize::from(end.right),
            first,
            wire: end.wire_um,
            half: end.ahead_um.map(|um| 0.5 * um),
        };
        let rule = self.corner.rule();
        let found = rule.neighbour_reach(ready, &end, &mut scratch.rule);
        found.map_err(no)
    }

    fn wire_res(&self, line: &Line, temp_c: f64) -> Result<f64, NoAnswer> {
        let found = self.corner.kohm_per_um(&self.drawn(line)?, temp_c);
        found.map_err(|reason| NoAnswer { reason })
    }

    fn cut_reach(&self, cut: &ViaCut) -> [f64; 2] {
        let found = self.cut(cut).ok();
        let reach = found.and_then(|(via, _)| self.corner.rule().cut_reach(via).ok());
        reach.unwrap_or_default()
    }

    fn cut_cap(&self, cut: &ViaCut, around: &[AtCut; 2]) -> Result<Option<CutCap>, NoAnswer> {
        let (via, size) = self.cut(cut)?;
        // The rule has a pin on one side only: the one that has more of the cut.
        let [below, above] = around;
        let up = above.on_pin > below.on_pin;
        let on = if up { above } else { below };
        let none = |list: [Option<f64>; 2]| list.map(|um| um.unwrap_or(f64::INFINITY));
        let around = rule::AroundCut {
            gaps: around.map(|a| none(a.gaps_um)),
            ahead: around.map(|a| none(a.ahead_um)),
            pin: (on.on_pin > 0.0).then_some(rule::Pin {
                above: up,
                covers: on.on_pin,
                frame: on.pin_frame,
                width: on.pin_width_um,
                past: on.past_um,
            }),
        };
        let found = self.corner.rule().cut(via, size, &around);
        let cap = |(ff, marks)| CutCap {
            ff,
            other_pin: has(marks, Word::Replaced).contains(&true),
        };
        found.map(|c| Some(cap(c))).map_err(no)
    }

    fn via_res(&self, cut: &ViaCut, temp_c: f64) -> Result<f64, NoAnswer> {
        let lower = self.metal(cut.below)?.layer;
        let upper = self.metal(cut.below.saturating_add(1))?.layer;
        let size = cut.size_um.ok_or(NoAnswer {
            reason: "the via definition has no cut shape",
        })?;
        let pads = cut.pads.map(|p| [p.x, p.y]);
        let found = self.corner.via_kohm([lower, upper], size, pads, temp_c);
        found.map_err(|reason| NoAnswer { reason })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when a shape without a mask keeps none, gets that of the nearest one, or changes one that has it.
    #[test]
    fn a_shape_without_a_mask_gets_the_one_that_the_next_has_not() {
        let near = |at: f64, mask: u8| Near {
            shape: crate::model::Shape {
                across: [-1.0, 1.0],
                along: [at, at + 0.1],
            },
            mask,
        };
        let masks = |list: &[Near]| {
            let mut out = Vec::new();
            metal_of(list, &mut out);
            out.iter().map(|s| s.mask).collect::<Vec<_>>()
        };
        let list = [
            near(0.0, 1),
            near(0.2, EITHER),
            near(0.9, EITHER),
            near(1.0, 2),
        ];
        assert_eq!(masks(&list), [Some(1), Some(2), Some(1), Some(2)]);
        assert_eq!(masks(&list[1..2]), [Some(1)]);
        assert_eq!(masks(&[near(0.0, 0)]), [None]);
    }
}
