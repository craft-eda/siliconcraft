//! What a model of the wires has no answer for, of all that the technology of a library allows.
//!
//! An extraction says what had no value after the fact, for the nets that a design has. This asks before: every routing layer
//! with its widths, masks and gaps, alone, between neighbours and between crossing wires; its ends with and without metal
//! ahead; the ends of neighbours; and the cut of every via of the library, without a pin, on one and under one. So a file with
//! a hole is found when a kit is set up, and not by a net that is too low.
//!
//! The work is some hundred questions for a layer, in one thread.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::id::LayerId;
use craft_db::LibSet;
use craft_db::library::{Direction, Layer, LayerKind, RcModel, ViaDef};

use crate::file_model::FileModel;
use crate::model::{
    Ahead, Around, AtCut, Line, Near, Neighbour, NeighbourEnd, NoAnswer, Pad, Scratch, Shape, Tip,
    ViaCut, WireEnd, WireModel,
};

/// A kind of question on a layer or a via that has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unanswered {
    /// The layer or the via, and what was asked for.
    pub what: String,
    /// The reason of the model.
    pub reason: &'static str,
    /// The first such question.
    pub first: String,
    /// How many there were.
    pub count: usize,
}

/// The questions without an answer, in the order of the first one of each kind.
#[derive(Default)]
struct Found {
    places: BTreeMap<(String, &'static str), usize>,
    all: Vec<Unanswered>,
}

impl Found {
    fn add<T>(
        &mut self,
        what: &str,
        question: impl FnOnce() -> String,
        answer: &Result<T, NoAnswer>,
    ) {
        let Err(NoAnswer { reason }) = *answer else {
            return;
        };
        let next = self.all.len();
        let at = *self.places.entry((what.to_owned(), reason)).or_insert(next);
        if at == next {
            self.all.push(Unanswered {
                what: what.to_owned(),
                reason,
                first: question(),
                count: 0,
            });
        }
        self.all[at].count += 1;
    }
}

/// A routing layer of the library that the model has.
struct Metal<'a> {
    layer: &'a Layer,
    id: LayerId,
    /// Its widths in um: the one of a wire each way, and twice that.
    widths: Vec<f64>,
    masks: Vec<u8>,
}

/// Wires of a layer across a place, at three times their width from each other.
fn crossing(of: Option<&Metal<'_>>, count: i32) -> Vec<Near> {
    let Some(m) = of else { return Vec::new() };
    let (width, far) = (m.widths[0], 1e3);
    let place = |k: i32| {
        let middle = f64::from(k) * 3.0 * width;
        Near {
            shape: Shape {
                across: [-far, far],
                along: [middle - 0.5 * width, middle + 0.5 * width],
            },
            mask: m.masks[k.unsigned_abs() as usize % m.masks.len()],
        }
    };
    (-count..=count).map(place).collect()
}

/// The questions about the wires of one metal.
struct Wires<'a> {
    model: &'a FileModel,
    temp_c: f64,
    /// Its number, from 1.
    number: u8,
    metal: &'a Metal<'a>,
    next: [Option<&'a Metal<'a>>; 2],
    found: &'a mut Found,
}

impl Wires<'_> {
    fn ask(&mut self, least: f64, scratch: &mut Scratch) {
        let gaps = [Some(1.0), Some(1.5), Some(3.0), None].map(|g| g.map(|g| g * least));
        for &width_um in &self.metal.widths {
            for &mask in &self.metal.masks {
                for &other in &self.metal.masks {
                    for left in gaps {
                        for right in gaps {
                            // Two shapes of one mask keep further apart than the smallest spacing.
                            let close = |gap: Option<f64>| gap.is_some_and(|g| g < 3.0 * least);
                            if mask == other && mask > 0 && (close(left) || close(right)) {
                                continue;
                            }
                            let side = |gap: Option<f64>| {
                                gap.map(|gap_um| Neighbour {
                                    gap_um,
                                    width_um: self.metal.widths[0],
                                    mask: other,
                                })
                            };
                            let line = Line {
                                metal: self.number,
                                width_um,
                                mask,
                                left: side(left),
                                right: side(right),
                            };
                            self.wire(&line, least, scratch);
                        }
                    }
                }
            }
        }
    }

    fn wire(&mut self, line: &Line, least: f64, scratch: &mut Scratch) {
        let name = &self.metal.layer.name;
        let model = self.model;
        let text = || {
            let gap = |n: Option<Neighbour>| {
                n.map_or("nothing".to_owned(), |n| format!("{} um", n.gap_um))
            };
            format!(
                "{} um wide on mask {}, {} to the left and {} to the right",
                line.width_um,
                line.mask,
                gap(line.left),
                gap(line.right)
            )
        };
        let ohm = model.wire_res(line, self.temp_c);
        self.found.add(
            &format!("layer {name}: the resistance of a wire"),
            text,
            &ohm,
        );
        let length_um = 10.0 * line.width_um;
        for count in [None, Some(0), Some(20)] {
            let near = [0, 1].map(|k| count.map_or_else(Vec::new, |n| crossing(self.next[k], n)));
            let next = [&near[0][..], &near[1][..]];
            let under = ["nothing", "one wire across", "wires across"]
                [count.map_or(0, |n| if n == 0 { 1 } else { 2 })];
            model.window(line.metal, next, scratch);
            self.neighbours(line, (next, length_um, least), under, scratch);
            let around = Around {
                length_um,
                next,
                from_um: 0.0,
                second: [None; 2],
                third: [None; 2],
            };
            let what = format!("layer {name}: a piece of wire, {under} on the next layers");
            let piece = model.capacitance(line, &around, scratch);
            let known = piece.is_ok();
            self.found.add(&what, text, &piece);
            if !known {
                // An end is beside its piece.
                continue;
            }
            self.ends(line, (length_um, least), under, scratch);
        }
    }

    /// The ends of the neighbours. The extraction asks for them before the piece, whose ends need it as the last one.
    fn neighbours(
        &mut self,
        line: &Line,
        (next, length_um, least): ([&[Near]; 2], f64, f64),
        under: &str,
        scratch: &mut Scratch,
    ) {
        let (name, model) = (&self.metal.layer.name, self.model);
        for gap in [None, Some(least), Some(3.0 * least)] {
            let text = || {
                format!(
                    "beside a wire {} um wide on mask {}",
                    line.width_um, line.mask
                )
            };
            for right in [false, true] {
                if [line.left, line.right][usize::from(right)].is_none() {
                    continue;
                }
                let end = NeighbourEnd {
                    right,
                    next,
                    from_um: 0.5 * length_um,
                    wire_um: [-0.5 * length_um, 0.5 * length_um],
                    ahead_um: gap,
                };
                self.found.add(
                    &format!("layer {name}: an end of a neighbour, {under} on the next layers"),
                    text,
                    &model.past_end(line, &end, scratch),
                );
            }
        }
    }

    fn ends(
        &mut self,
        line: &Line,
        (length_um, least): (f64, f64),
        under: &str,
        scratch: &mut Scratch,
    ) {
        let (name, model) = (&self.metal.layer.name, self.model);
        for gap in [None, Some(least), Some(3.0 * least)] {
            let text = || {
                let ahead = gap.map_or("nothing".to_owned(), |g| format!("metal at {g} um"));
                format!(
                    "{} um wide on mask {}, {ahead} ahead",
                    line.width_um, line.mask
                )
            };
            let ahead = gap.map(|gap_um| Ahead {
                gap_um,
                width_um: line.width_um,
                mask: line.mask,
            });
            let front: Vec<Near> = gap
                .map(|g| Near {
                    shape: Shape {
                        across: [-0.5 * line.width_um, 0.5 * line.width_um],
                        along: [length_um + g, 2.0 * length_um + g],
                    },
                    mask: line.mask,
                })
                .into_iter()
                .collect();
            let tip = Tip {
                at_end: true,
                run_um: length_um,
                ahead,
                front: &front,
            };
            let end = model.tip(line, &tip, scratch);
            let without = scratch.no_front.filter(|_| end.is_ok());
            self.found.add(
                &format!("layer {name}: an end of a wire, {under} on the next layers"),
                text,
                &end,
            );
            self.found.add(
                &format!("layer {name}: metal ahead of an end of a wire"),
                text,
                &without.map_or(Ok(()), Err),
            );
            if model.moves_ends(line.metal) {
                let end = WireEnd {
                    width_um: line.width_um,
                    mask: line.mask,
                    run_um: length_um,
                    ahead,
                };
                self.found.add(
                    &format!("layer {name}: where a wire ends in silicon"),
                    text,
                    &model.longer(line.metal, &end),
                );
            }
        }
    }
}

/// The cut of a via definition and its pads in um, from the middle of its first cut.
fn cut_of(def: &ViaDef, below: u8, dbu: f64) -> ViaCut {
    let on = |layer: LayerId| def.shapes.iter().filter(move |s| s.layer == layer);
    let first = on(def.cut).next().map(|s| s.rect);
    let um = |v: i32| f64::from(v) / dbu;
    let middle = first.map_or([0.0; 2], |r| {
        [um(r.lo.x) + um(r.hi.x), um(r.lo.y) + um(r.hi.y)].map(|v| 0.5 * v)
    });
    let pad = |layer: LayerId| {
        let all = on(layer).map(|s| s.rect).reduce(|a, b| a.union(&b));
        let end = |lo: i32, hi: i32, k: usize| [um(lo) - middle[k], um(hi) - middle[k]];
        all.map_or(
            Pad {
                x: [0.0; 2],
                y: [0.0; 2],
            },
            |r| Pad {
                x: end(r.lo.x, r.hi.x, 0),
                y: end(r.lo.y, r.hi.y, 1),
            },
        )
    };
    ViaCut {
        below,
        size_um: first.map(|r| [um(r.hi.x - r.lo.x), um(r.hi.y - r.lo.y)]),
        pads: [pad(def.bottom), pad(def.top)],
    }
}

/// Asks for a cut: with others close, far and nowhere, and without a pin, on one and under one of three widths.
fn cut(
    model: &FileModel,
    (name, cut): (&str, &ViaCut),
    (temp_c, least): (f64, [f64; 2]),
    found: &mut Found,
) {
    let text = || match cut.size_um {
        Some([x, y]) => format!("{x} by {y} um"),
        None => "without a cut shape".to_owned(),
    };
    found.add(
        &format!("via {name}: its resistance"),
        text,
        &model.via_res(cut, temp_c),
    );
    let side = cut.size_um.map_or(0.0, |[x, y]| x.min(y));
    for (pin, what) in [
        (None, "without a pin"),
        (Some(0), "on a pin"),
        (Some(1), "under a pin"),
    ] {
        for far in [Some(1.0), Some(3.0), None] {
            for (wide, past) in [(1.0, 0.5), (2.0, 1.0), (4.0, 4.0)] {
                let around = [0, 1].map(|k| {
                    let gap = far.map(|f| f * least[k]);
                    let of_pin = f64::from(u8::from(pin == Some(k)));
                    AtCut {
                        gaps_um: [gap, None],
                        ahead_um: [gap, None],
                        on_pin: of_pin,
                        pin_frame: of_pin,
                        pin_width_um: of_pin * wide * side,
                        past_um: [of_pin * past * side; 2],
                    }
                });
                found.add(
                    &format!("via {name}: the capacitance of its cuts {what}"),
                    text,
                    &model.cut_cap(cut, &around),
                );
            }
        }
    }
}

/// What the model `rc` of `libs` has no answer for, of all that the routing layers and the vias of `libs` allow. A layer that
/// the choices of the model leave out is not asked for, nor a via to one.
///
/// # Errors
/// The model does not fit the layers.
pub fn unanswered(libs: &LibSet, rc: &RcModel) -> Result<Vec<Unanswered>, Diagnostic> {
    let dbu = f64::from(libs.dbu_per_micron());
    let (temp_c, choices) = (rc.choices().temp_c, rc.choices());
    let routing = (0..).map(LayerId::new).zip(libs.layers());
    let routing = routing.filter(|(_, l)| l.kind == LayerKind::Routing);
    let (mut metals, mut names) = (Vec::new(), Vec::new());
    for ((id, layer), name) in routing.zip(&choices.layers) {
        let Some(name) = name else { continue };
        let along = layer.direction == Some(Direction::Horizontal);
        let mut widths = [along, !along]
            .map(|x| f64::from(libs.wire_width(id, x)) / dbu)
            .to_vec();
        widths.push(2.0 * widths[0]);
        widths.dedup();
        let masks = match u8::try_from(layer.mask_count()) {
            Ok(n) if n > 1 => (1..=n).collect(),
            _ => vec![0],
        };
        names.push(name.as_str());
        metals.push(Metal {
            layer,
            id,
            widths,
            masks,
        });
    }
    let (model, _) = FileModel::new(std::sync::Arc::clone(rc.corner()), &names)?;
    let mut found = Found::default();
    let mut scratch = Scratch::default();
    let mut least = Vec::with_capacity(metals.len());
    for (number, (i, metal)) in (1..).zip(metals.iter().enumerate()) {
        let past = model.past(number);
        least.push(past.map_or(0.0, |p| p.least_gap_um));
        let what = format!(
            "layer {}: how far a neighbour acts past its end",
            metal.layer.name
        );
        found.add(&what, String::new, &past);
        let mut wires = Wires {
            model: &model,
            temp_c,
            number,
            metal,
            next: [i.checked_sub(1), Some(i + 1)].map(|i| metals.get(i?)),
            found: &mut found,
        };
        wires.ask(least[i], &mut scratch);
    }
    for def in libs.vias() {
        let at = |id: LayerId| metals.iter().position(|m| m.id == id);
        let (Some(low), Some(high)) = (at(def.bottom), at(def.top)) else {
            continue;
        };
        if let (Ok(below), true) = (u8::try_from(low + 1), high == low + 1) {
            let of = cut_of(def, below, dbu);
            cut(
                &model,
                (&def.name, &of),
                (temp_c, [least[low], least[high]]),
                &mut found,
            );
        }
    }
    Ok(found.all)
}
