//! The unit resistance and capacitance of the two routing directions.
//!
//! One average per direction over the routing layers in use, as the timing engine design
//! says (section 5). The layers in use are a range of the routing layers named by its lowest
//! and its highest layer, or every routing layer. The mean is the arithmetic mean of the
//! per-layer values of each direction. The layer values come from the technology file, in kOhm
//! and fF per micron.
//!
//! The resistance of signal wires per segment ([`segment_r`]) is not a mean: each direction
//! takes the resistance per micron of one routing layer, and a path pays the via stack between
//! two layers where it changes layer or lands on a pin ([`Vias`]).

use craft_api::diag::Diagnostic;
use craft_db::library::{Direction, Layer, LayerKind};

use crate::codes::{
    LAYER_NO_RC, LAYER_RANGE_COUNT, LAYER_RANGE_ORDER, LAYER_RANGE_UNKNOWN, NO_CUT_LAYER,
    NO_DIRECTION_LAYER, SEGMENT_LAYER_NO_R, SEGMENT_NO_LAYER, VIA_NO_R, WIRE_RC_AND_RANGE,
    WIRE_RC_HALF, WIRE_RC_RANGE,
};

/// The unit resistance (kOhm per um) and capacitance (fF per um) of each direction, the via
/// stacks of a path and the stub capacitance of each sink pin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitRc {
    /// Horizontal: kOhm per um, fF per um.
    pub h: (f64, f64),
    /// Vertical: kOhm per um, fF per um.
    pub v: (f64, f64),
    /// The via stacks of the resistance per segment ([`segment_r`]); [`NO_VIA`] for a rate per
    /// um alone (an explicit resistance, the clock estimate).
    pub via: Vias,
    /// The capacitance in fF of the stub of each sink pin: wire capacitance between the place
    /// of the pin in the tree and the pin (the pin access), whatever the length of the net. 0
    /// is no stub. Set for signal nets by `wire.signal_c_sink_ff`; the clock estimate has none.
    pub sink_c: f64,
}

/// The resistance in kOhm of the via stacks a signal wire passes: between the layer of the pins
/// and the layer of each direction, and between the layers of the two directions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vias {
    /// From the pin layer to the layer of the horizontal wires (`[0]`) and to that of the
    /// vertical wires (`[1]`): paid once where a wire leaves the driver pin and once where it
    /// lands on a sink pin.
    pub pin: [f64; 2],
    /// Between the layers of the two directions: paid at each bend of a path and where a branch
    /// leaves a wire of the other direction.
    pub bend: f64,
    /// The capacitance in fF of a stack from a pin to the wire, as `pin`: the landings and the end
    /// of the wire, for a library with a model of its wires; else 0.
    pub pin_c: [f64; 2],
    /// The same of a bend, with the ends of both wires.
    pub bend_c: f64,
    /// The part of these that is the end of a horizontal and of a vertical wire, which a wire that goes
    /// on past the stack does not have.
    pub end_c: [f64; 2],
}

/// No via: the wire is a rate per um alone.
pub const NO_VIA: Vias = Vias {
    pin: [0.0, 0.0],
    bend: 0.0,
    pin_c: [0.0, 0.0],
    bend_c: 0.0,
    end_c: [0.0, 0.0],
};

impl Vias {
    /// Whether no stack has a resistance or a capacitance, bit for bit [`NO_VIA`] up to the sign of a
    /// zero.
    #[must_use]
    pub fn is_none(&self) -> bool {
        let [pin, pin_c] = [self.pin, self.pin_c].map(|p| p[0] == 0.0 && p[1] == 0.0);
        pin && pin_c && self.bend == 0.0 && self.bend_c == 0.0
    }
}

/// The resistance of signal wires per segment, from the layers of the technology: the rate per
/// um of the layer of each direction and the via stacks between the layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentR {
    /// The resistance in kOhm per um of the horizontal layer.
    pub h: f64,
    /// The resistance in kOhm per um of the vertical layer.
    pub v: f64,
    /// The via stacks.
    pub via: Vias,
}

/// The resistance per segment of the signal wires of a library with the layers `layers` (every
/// layer of the technology, from the lowest).
///
/// The layer assignment is one layer per direction: the lowest horizontal and the lowest
/// vertical routing layer in use. In use are the layers of `range` (lowest and highest routing
/// layer, both included), or, for `None`, every routing layer above the lowest one, which holds
/// the pins (the rule of the routing estimate, which takes every pin on the lowest routing
/// layer). A via stack is the sum of the resistance of one cut of every cut layer between its
/// two routing layers. A cut layer of a stack that has no resistance in the library counts 0
/// and is named in the warning `TIM0456`; two layers of a stack with no cut layer between them
/// in the library give a stack of 0 and the warning `TIM0459`. The warnings are the second
/// value. `knob` names the range in the messages.
///
/// # Errors
/// `TIM0416` and `TIM0417` for the range; `TIM0458` when the layers in use lack a direction;
/// `TIM0457` when the layer of a direction has no resistance.
pub fn segment_r(
    layers: &[Layer],
    range: Option<(&str, &str)>,
    knob: &str,
) -> Result<(SegmentR, Vec<Diagnostic>), Diagnostic> {
    let (pin, [h, v]) = segment_layers(layers, range, knob)?;
    let rate = |i: usize| {
        layers[i].r_kohm_per_um.ok_or_else(|| {
            Diagnostic::new(
                SEGMENT_LAYER_NO_R,
                format!(
                    "routing layer `{}`, the lowest {} layer of the signal wires, has no \
                     resistance per micron",
                    layers[i].name,
                    if i == h { "horizontal" } else { "vertical" }
                ),
            )
        })
    };
    let (via, warnings) = stacks(layers, pin, h, v);
    Ok((
        SegmentR {
            h: rate(h)?,
            v: rate(v)?,
            via,
        },
        warnings,
    ))
}

/// Gives the via stacks of [`segment_r`] the capacitance that the model of a library has for them.
/// The warning `TIM0462` names the layers without a number for their part of it, which counts 0. A
/// library without a model changes nothing.
///
/// # Errors
/// As [`segment_r`] for the layers.
pub(crate) fn stack_c(
    lib: &craft_db::library::Library,
    (range, knob): (Option<(&str, &str)>, &str),
    via: &mut Vias,
) -> Result<Option<Diagnostic>, Diagnostic> {
    let Some(rc) = &lib.rc_model else {
        return Ok(None);
    };
    let (pin, [h, v]) = segment_layers(&lib.layers, range, knob)?;
    let dbu = f64::from(lib.dbu_per_micron);
    // The build of the library has asked for the same wires.
    let bad = |what: String| Diagnostic::new(crate::codes::INVARIANT, what);
    let stack = rc.stack(&lib.layers, dbu).map_err(|lost| {
        bad(format!(
            "the model {}",
            lost.text(&rc.corner().layer_names())
        ))
    })?;
    let all = stack
        .stacks(rc, &lib.layers, &lib.route.vias, dbu)
        .map_err(|(m, why)| bad(format!("the model has no wire of metal {m}: {why:?}")))?;
    let metal = |i: usize| stack.metal_of_layer.get(i).copied().flatten();
    // A layer that the model leaves out has no capacitance, so no wire of the estimate is on it.
    let (Some(mh), Some(mv)) = (metal(h), metal(v)) else {
        return Ok(None);
    };
    // The pins can be on such a layer. A stack then begins at the first one above it that the model has.
    let p = (pin..lib.layers.len())
        .find_map(metal)
        .unwrap_or(mh.min(mv));
    for (k, m) in [mh, mv].into_iter().enumerate() {
        via.end_c[k] = all.wire_end(m, metal(pin) == Some(m));
        via.pin_c[k] = if m == p {
            via.end_c[k]
        } else {
            all.stack(p, m, [false, true])
        };
    }
    via.bend_c = all.stack(mh, mv, [true; 2]);
    let unknown: Vec<&str> = (pin.min(h).min(v)..=h.max(v))
        .filter(|&i| lib.layers[i].kind == LayerKind::Routing)
        .filter(|&i| metal(i).is_none_or(|m| all.unknown.contains(&m)))
        .map(|i| lib.layers[i].name.as_str())
        .collect();
    Ok(no_stack_c(&unknown))
}

/// The warning `TIM0462` about the layers `names`, whose part of the capacitance of a via stack is not in the
/// model; `None` without one.
#[must_use]
pub fn no_stack_c(names: &[&str]) -> Option<Diagnostic> {
    (!names.is_empty()).then(|| {
        Diagnostic::new(
            crate::codes::NO_STACK_C,
            format!(
                "the model of the wires leaves a layer out, or has no ends of its wires or no overlap with the next layer: {}; the via stacks of signal wires have no capacitance from there",
                names.join(", ")
            ),
        )
    })
}

/// The positions in `layers` of the pin layer and of the layers of the horizontal and the vertical
/// wires ([`segment_r`]).
///
/// # Errors
/// `TIM0416` and `TIM0417` for the range; `TIM0458` when the layers in use lack a direction.
fn segment_layers(
    layers: &[Layer],
    range: Option<(&str, &str)>,
    knob: &str,
) -> Result<(usize, [usize; 2]), Diagnostic> {
    // The positions of the routing layers in `layers`, from the lowest.
    let routing: Vec<usize> = (0..layers.len())
        .filter(|&i| layers[i].kind == LayerKind::Routing)
        .collect();
    let in_use: &[usize] = match range {
        Some(_) => {
            let named = routing_layers(layers, range, knob)?;
            let first = named.first().map_or(0, |l| position(layers, l));
            let last = named.last().map_or(0, |l| position(layers, l));
            let a = routing.partition_point(|&i| i < first);
            let b = routing.partition_point(|&i| i <= last);
            &routing[a..b]
        }
        None => routing.get(1..).unwrap_or(&[]),
    };
    let of = |want: Direction, name: &str| {
        in_use
            .iter()
            .copied()
            .find(|&i| layers[i].direction == Some(want))
            .ok_or_else(|| {
                Diagnostic::new(
                    SEGMENT_NO_LAYER,
                    format!(
                        "the routing layers of the signal wires have no {name} layer{}",
                        if range.is_none() {
                            " above the lowest routing layer, which holds the pins \
                             (`wire.signal_layer_range` is not set)"
                        } else {
                            " in `wire.signal_layer_range`"
                        }
                    ),
                )
            })
    };
    let (h, v) = (
        of(Direction::Horizontal, "horizontal")?,
        of(Direction::Vertical, "vertical")?,
    );
    Ok((routing.first().copied().unwrap_or(h.min(v)), [h, v]))
}

/// The capacitance per um of the horizontal and the vertical wires on the layers of [`segment_r`].
/// For a library whose layers have the values of a model, so that the resistance and the
/// capacitance of a wire are those of one layer.
///
/// # Errors
/// As [`segment_r`] for the layers; `TIM0403` for a layer without a capacitance.
pub fn segment_c(
    layers: &[Layer],
    range: Option<(&str, &str)>,
    knob: &str,
) -> Result<(f64, f64), Diagnostic> {
    let (_, in_use) = segment_layers(layers, range, knob)?;
    let [h, v] = in_use.map(|i| {
        layers[i].c_ff_per_um.ok_or_else(|| {
            Diagnostic::new(
                LAYER_NO_RC,
                format!(
                    "routing layer `{}` has no capacitance per micron",
                    layers[i].name
                ),
            )
        })
    });
    Ok((h?, v?))
}

/// The via stacks between the positions `pin`, `h` and `v` of `layers` (the pin layer and the
/// layers of the horizontal and the vertical wires), with their warnings. A stack is one cut of
/// every cut layer between its two positions. A cut layer without a resistance counts 0
/// (`TIM0456`), and two positions with no cut layer between them give a stack of 0
/// (`TIM0459`).
fn stacks(layers: &[Layer], pin: usize, h: usize, v: usize) -> (Vias, Vec<Diagnostic>) {
    let mut missing: Vec<&str> = Vec::new();
    let mut no_cut: Vec<(usize, usize)> = Vec::new();
    let mut stack = |a: usize, b: usize| -> f64 {
        let (lo, hi) = (a.min(b), a.max(b));
        let mut sum = 0.0;
        let mut cuts = 0;
        for l in &layers[lo..hi] {
            if l.kind != LayerKind::Cut {
                continue;
            }
            cuts += 1;
            match l.via_r_kohm {
                Some(r) => sum += r,
                None if missing.contains(&l.name.as_str()) => {}
                None => missing.push(&l.name),
            }
        }
        if lo != hi && cuts == 0 && !no_cut.contains(&(lo, hi)) {
            no_cut.push((lo, hi));
        }
        sum
    };
    let via = Vias {
        pin: [stack(pin, h), stack(pin, v)],
        bend: stack(h, v),
        ..NO_VIA
    };
    let mut warnings = Vec::new();
    if !missing.is_empty() {
        warnings.push(Diagnostic::new(
            VIA_NO_R,
            format!(
                "the via stacks of the signal wires, from the pin layer `{}` to `{}` \
                 (horizontal) and `{}` (vertical), pass cut layers with no resistance in the \
                 library, which count 0 kOhm: {}",
                layers[pin].name,
                layers[h].name,
                layers[v].name,
                missing.join(", ")
            ),
        ));
    }
    if !no_cut.is_empty() {
        let pairs: Vec<String> = no_cut
            .iter()
            .map(|&(lo, hi)| format!("`{}` and `{}`", layers[lo].name, layers[hi].name))
            .collect();
        warnings.push(Diagnostic::new(
            NO_CUT_LAYER,
            format!(
                "the library has no cut layer between routing layers of the signal wires, so \
                 the via stack between them counts 0 kOhm: {}",
                pairs.join(", ")
            ),
        ));
    }
    (via, warnings)
}

/// The position of `layer`, an element of `layers`, in it.
fn position(layers: &[Layer], layer: &Layer) -> usize {
    layers
        .iter()
        .position(|l| std::ptr::eq(l, layer))
        .unwrap_or(0)
}

/// The value of a layer range knob (`knob` is its name): no name is every routing layer, two
/// names are the lowest and the highest routing layer in use, in this order. `None` for no
/// name.
///
/// # Errors
/// `TIM0415` for any other number of names.
pub fn layer_range<'a>(
    knob: &str,
    names: &'a [String],
) -> Result<Option<(&'a str, &'a str)>, Diagnostic> {
    match names {
        [] => Ok(None),
        [low, high] => Ok(Some((low.as_str(), high.as_str()))),
        _ => Err(Diagnostic::new(
            LAYER_RANGE_COUNT,
            format!(
                "`{knob}` has {}; it takes none (every routing layer) or two, the lowest and the \
                 highest routing layer in use",
                if names.len() == 1 {
                    "one name".to_owned()
                } else {
                    format!("{} names", names.len())
                }
            ),
        )),
    }
}

/// The routing layers in use, in layer order: those from the lowest to the highest layer of
/// `range`, both included, or every routing layer for `None`. `knob` names the range in the
/// messages.
///
/// # Errors
/// `TIM0416` when a name of the range is not a routing layer of `layers`; `TIM0417` when the
/// lowest layer of the range is above its highest.
pub fn routing_layers<'a>(
    layers: &'a [Layer],
    range: Option<(&str, &str)>,
    knob: &str,
) -> Result<Vec<&'a Layer>, Diagnostic> {
    let routing: Vec<&Layer> = layers
        .iter()
        .filter(|l| l.kind == LayerKind::Routing)
        .collect();
    let Some((low, high)) = range else {
        return Ok(routing);
    };
    let find = |name: &str| {
        routing.iter().position(|l| l.name == name).ok_or_else(|| {
            let names: Vec<&str> = routing.iter().map(|l| l.name.as_str()).collect();
            Diagnostic::new(
                LAYER_RANGE_UNKNOWN,
                format!(
                    "`{knob}` names `{name}`, which is not a routing layer; the routing layers \
                     are, from the lowest: {}",
                    names.join(", ")
                ),
            )
        })
    };
    let (lo, hi) = (find(low)?, find(high)?);
    if lo > hi {
        return Err(Diagnostic::new(
            LAYER_RANGE_ORDER,
            format!(
                "`{knob}` goes from `{low}` to `{high}`, and `{low}` is above `{high}`; name the \
                 lowest layer first"
            ),
        ));
    }
    Ok(routing[lo..=hi].to_vec())
}

impl UnitRc {
    /// This unit RC for a data net of Steiner length `length_um`: with a table `c`, the
    /// capacitance of the table at that length in both directions; the rest unchanged. Without
    /// a table, the unit itself. The one place that applies a table to a unit.
    #[must_use]
    pub fn with_table(&self, c: Option<&super::c_table::CTable>, length_um: f64) -> UnitRc {
        let mut u = *self;
        if let Some(t) = c {
            let v = t.rate(length_um);
            (u.h.1, u.v.1) = (v, v);
        }
        u
    }

    /// This unit RC with the resistance and the capacitance per um of both directions times
    /// `factor`: the wire of a net whose length is `factor` times its Steiner length, per um
    /// of the Steiner length. The via stacks and the sink stub do not grow with the length and
    /// are unchanged. The factor 1 gives the unit bit for bit.
    #[must_use]
    pub fn detoured(&self, factor: f64) -> UnitRc {
        UnitRc {
            h: (self.h.0 * factor, self.h.1 * factor),
            v: (self.v.0 * factor, self.v.1 * factor),
            via: self.via,
            sink_c: self.sink_c,
        }
    }

    /// The value of one explicit wire knob `wire.<kind>_<what>`: `None` for -1, which is
    /// unset.
    ///
    /// # Errors
    /// `TIM0414` for a negative value that is not -1.
    pub fn explicit_value(kind: &str, what: &str, v: f64) -> Result<Option<f64>, Diagnostic> {
        if v < 0.0 && v.to_bits() != (-1.0_f64).to_bits() {
            return Err(Diagnostic::new(
                WIRE_RC_RANGE,
                format!(
                    "`wire.{kind}_{what}` is {v}; -1 is unset and any other value must be at least 0"
                ),
            ));
        }
        Ok((v >= 0.0).then_some(v))
    }

    /// The explicit RC of one kind of net (`kind` is `signal` or `clock`): `r` kOhm per um and
    /// `c` fF per um, the same in both directions. -1 is unset. `None` when
    /// both are unset (the layer average applies). `range_set` is whether the layer range of
    /// the same kind (`wire.<kind>_layer_range`) is set.
    ///
    /// # Errors
    /// `TIM0414` for a negative value that is not -1; `TIM0413` when only one of the two is
    /// set; `TIM0418` when both are set and so is the layer range.
    pub fn explicit(
        kind: &str,
        r: f64,
        c: f64,
        range_set: bool,
    ) -> Result<Option<UnitRc>, Diagnostic> {
        for (what, v) in [("r_kohm_per_um", r), ("c_ff_per_um", c)] {
            UnitRc::explicit_value(kind, what, v)?;
        }
        match (r >= 0.0, c >= 0.0) {
            (false, false) => Ok(None),
            (true, false) | (false, true) => {
                let (set, missing) = if r >= 0.0 { ('r', 'c') } else { ('c', 'r') };
                let unit = |k: char| if k == 'r' { "kohm_per_um" } else { "ff_per_um" };
                Err(Diagnostic::new(
                    WIRE_RC_HALF,
                    format!(
                        "`wire.{kind}_{set}_{}` is set and `wire.{kind}_{missing}_{}` is not",
                        unit(set),
                        unit(missing)
                    ),
                ))
            }
            (true, true) if range_set => Err(Diagnostic::new(
                WIRE_RC_AND_RANGE,
                format!(
                    "`wire.{kind}_r_kohm_per_um` and `wire.{kind}_c_ff_per_um` are set, and so \
                     is `wire.{kind}_layer_range`; set one of them"
                ),
            )),
            (true, true) => Ok(Some(UnitRc {
                h: (r, c),
                v: (r, c),
                via: NO_VIA,
                sink_c: 0.0,
            })),
        }
    }

    /// The mean over the routing layers in use (from [`routing_layers`]).
    ///
    /// # Errors
    /// `TIM0403` naming a layer in use that has no resistance, no capacitance, or a direction
    /// that is not horizontal or vertical; `TIM0408` when the layers in use have no layer of
    /// one direction.
    pub fn from_layers(in_use: &[&Layer]) -> Result<UnitRc, Diagnostic> {
        // Sums and counts per direction: [horizontal, vertical].
        let mut sum = [(0.0_f64, 0.0_f64); 2];
        let mut n = [0_u32; 2];
        for l in in_use {
            let missing = |what: &str| {
                Diagnostic::new(
                    LAYER_NO_RC,
                    format!("routing layer `{}` has no {what}", l.name),
                )
            };
            let d = match l.direction {
                Some(Direction::Horizontal) => 0,
                Some(Direction::Vertical) => 1,
                Some(Direction::Diag45 | Direction::Diag135) => {
                    return Err(missing("horizontal or vertical direction (it is diagonal)"));
                }
                None => return Err(missing("direction")),
            };
            let r = l
                .r_kohm_per_um
                .ok_or_else(|| missing("resistance per micron"))?;
            let c = l
                .c_ff_per_um
                .ok_or_else(|| missing("capacitance per micron"))?;
            sum[d].0 += r;
            sum[d].1 += c;
            n[d] += 1;
        }
        let mean = |d: usize, name: &str| {
            if n[d] == 0 {
                Err(Diagnostic::new(
                    NO_DIRECTION_LAYER,
                    format!("the routing layers in use have no {name} layer"),
                ))
            } else {
                let k = f64::from(n[d]);
                Ok((sum[d].0 / k, sum[d].1 / k))
            }
        };
        Ok(UnitRc {
            h: mean(0, "horizontal")?,
            v: mean(1, "vertical")?,
            via: NO_VIA,
            sink_c: 0.0,
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]
mod tests {
    use craft_core::geom::Point;

    use super::*;

    const KNOB: &str = "wire.signal_layer_range";

    fn layer(name: &str, kind: LayerKind, dir: Option<Direction>, r: f64, c: f64) -> Layer {
        Layer {
            masks: None,
            name: name.to_owned(),
            kind,
            direction: dir,
            pitch: Point { x: 0, y: 0 },
            offset: Point { x: 0, y: 0 },
            width: 0,
            r_kohm_per_um: Some(r),
            c_ff_per_um: Some(c),
            via_r_kohm: None,
        }
    }

    fn stack() -> Vec<Layer> {
        use Direction::{Horizontal as H, Vertical as V};
        vec![
            layer("li1", LayerKind::Routing, Some(V), 0.1, 0.2),
            layer("mcon", LayerKind::Cut, None, 9.0, 9.0),
            layer("met1", LayerKind::Routing, Some(H), 0.3, 0.4),
            layer("met2", LayerKind::Routing, Some(V), 0.5, 0.6),
            layer("met3", LayerKind::Routing, Some(H), 0.7, 0.8),
        ]
    }

    /// The unit RC of `layers` over `range`.
    fn unit(layers: &[Layer], range: Option<(&str, &str)>) -> Result<UnitRc, Diagnostic> {
        UnitRc::from_layers(&routing_layers(layers, range, KNOB)?)
    }

    #[test]
    fn mean_over_routing_layers_of_each_direction() {
        let u = unit(&stack(), None).unwrap();
        assert_eq!(u.h, ((0.3 + 0.7) / 2.0, (0.4 + 0.8) / 2.0));
        assert_eq!(u.v, ((0.1 + 0.5) / 2.0, (0.2 + 0.6) / 2.0));
    }

    #[test]
    fn the_range_limits_the_layers() {
        // From li1 to met2: the cut layer between them does not count.
        let u = unit(&stack(), Some(("li1", "met2"))).unwrap();
        assert_eq!(u.h, (0.3, 0.4));
        assert_eq!(u.v, ((0.1 + 0.5) / 2.0, (0.2 + 0.6) / 2.0));
        // A range can leave out the lowest layer too.
        let u = unit(&stack(), Some(("met1", "met2"))).unwrap();
        assert_eq!((u.h, u.v), ((0.3, 0.4), (0.5, 0.6)));
        let s = stack();
        let names: Vec<&str> = routing_layers(&s, Some(("met2", "met3")), KNOB)
            .unwrap()
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        assert_eq!(names, ["met2", "met3"]);
    }

    #[test]
    fn the_knob_takes_none_or_two_names() {
        let names = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(layer_range(KNOB, &[]).unwrap(), None);
        let two = names(&["met1", "met3"]);
        assert_eq!(layer_range(KNOB, &two).unwrap(), Some(("met1", "met3")));
        for (n, want) in [
            (names(&["met1"]), "one name"),
            (names(&["li1", "met1", "met2"]), "3 names"),
        ] {
            let e = layer_range(KNOB, &n).unwrap_err();
            assert_eq!(*e.code(), LAYER_RANGE_COUNT);
            assert!(
                e.message
                    .contains(&format!("`wire.signal_layer_range` has {want};")),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn a_name_that_is_no_routing_layer_is_tim0416() {
        // A cut layer is no routing layer, and neither is a name the stack lacks.
        for (range, bad) in [(("mcon", "met3"), "mcon"), (("li1", "met9"), "met9")] {
            let e = routing_layers(&stack(), Some(range), KNOB).unwrap_err();
            assert_eq!(*e.code(), LAYER_RANGE_UNKNOWN);
            assert!(
                e.message.contains(&format!(
                    "`wire.signal_layer_range` names `{bad}`, which is not a routing layer"
                )),
                "{}",
                e.message
            );
            assert!(
                e.message.ends_with("li1, met1, met2, met3"),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn a_range_from_high_to_low_is_tim0417() {
        let e =
            routing_layers(&stack(), Some(("met2", "met1")), "wire.clock_layer_range").unwrap_err();
        assert_eq!(*e.code(), LAYER_RANGE_ORDER);
        assert!(
            e.message.contains(
                "`wire.clock_layer_range` goes from `met2` to `met1`, and `met2` is above `met1`"
            ),
            "{}",
            e.message
        );
        // One layer is a range.
        assert_eq!(
            routing_layers(&stack(), Some(("met1", "met1")), KNOB)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn layer_without_rc_is_tim0403() {
        let mut s = stack();
        s[3].c_ff_per_um = None;
        let e = unit(&s, None).unwrap_err();
        assert_eq!(*e.code(), LAYER_NO_RC);
        assert!(e.message.contains("`met2`"), "{}", e.message);
        assert!(e.message.contains("capacitance"), "{}", e.message);
        let mut s = stack();
        s[2].r_kohm_per_um = None;
        let e = unit(&s, None).unwrap_err();
        assert!(e.message.contains("`met1`") && e.message.contains("resistance"));
        let mut s = stack();
        s[4].direction = None;
        let e = unit(&s, None).unwrap_err();
        assert!(e.message.contains("`met3`") && e.message.contains("direction"));
        // Outside the range the bad layer is not in use.
        assert!(unit(&s, Some(("li1", "met2"))).is_ok());
    }

    #[test]
    fn explicit_rc_is_the_same_in_both_directions_and_checks_its_knobs() {
        assert_eq!(UnitRc::explicit("signal", -1.0, -1.0, true).unwrap(), None);
        let u = UnitRc::explicit("clock", 0.02, 0.15, false)
            .unwrap()
            .unwrap();
        assert_eq!((u.h, u.v), ((0.02, 0.15), (0.02, 0.15)));
        // Zero is a value, not unset.
        assert!(
            UnitRc::explicit("clock", 0.0, 0.0, false)
                .unwrap()
                .is_some()
        );
        let e = UnitRc::explicit("signal", -1.0, 0.1, false).unwrap_err();
        assert_eq!(*e.code(), WIRE_RC_HALF);
        assert!(
            e.message.contains(
                "`wire.signal_c_ff_per_um` is set and `wire.signal_r_kohm_per_um` is not"
            ),
            "{}",
            e.message
        );
        let e = UnitRc::explicit("clock", 0.1, 0.1, true).unwrap_err();
        assert_eq!(*e.code(), WIRE_RC_AND_RANGE);
        assert!(
            e.message.contains("so is `wire.clock_layer_range`"),
            "{}",
            e.message
        );
        // Only exactly -1 is unset.
        let e = UnitRc::explicit("signal", -0.5, -0.5, false).unwrap_err();
        assert_eq!(*e.code(), WIRE_RC_RANGE);
        assert!(
            e.message.contains("`wire.signal_r_kohm_per_um` is -0.5"),
            "{}",
            e.message
        );
        let e = UnitRc::explicit("clock", 0.1, -2.0, false).unwrap_err();
        assert_eq!(*e.code(), WIRE_RC_RANGE);
        assert!(
            e.message.contains("`wire.clock_c_ff_per_um`"),
            "{}",
            e.message
        );
    }

    /// A stack of four routing layers with a cut layer between each two: V, H, V, H from the
    /// lowest, the cuts 0.009, 0.0045 and 0.003 kOhm.
    fn cut_stack() -> Vec<Layer> {
        use Direction::{Horizontal as H, Vertical as V};
        let cut = |name: &str, r: f64| Layer {
            via_r_kohm: Some(r),
            r_kohm_per_um: None,
            c_ff_per_um: None,
            ..layer(name, LayerKind::Cut, None, 0.0, 0.0)
        };
        vec![
            layer("l0", LayerKind::Routing, Some(V), 0.1, 0.2),
            cut("c0", 0.009),
            layer("l1", LayerKind::Routing, Some(H), 0.3, 0.4),
            cut("c1", 0.0045),
            layer("l2", LayerKind::Routing, Some(V), 0.5, 0.6),
            cut("c2", 0.003),
            layer("l3", LayerKind::Routing, Some(H), 0.7, 0.8),
        ]
    }

    #[test]
    fn the_segments_take_the_lowest_layer_of_each_direction_above_the_pins() {
        let (s, warnings) = segment_r(&cut_stack(), None, KNOB).unwrap();
        assert_eq!(warnings, Vec::new());
        // l1 and l2; the pins are on l0.
        assert_eq!((s.h, s.v), (0.3, 0.5));
        assert_eq!(s.via.pin, [0.009, 0.009 + 0.0045]);
        assert_eq!(s.via.bend, 0.0045);
    }

    #[test]
    fn a_range_chooses_the_layers_of_the_segments() {
        // With the pin layer in the range, a vertical wire is on it and needs no stack.
        let (s, _) = segment_r(&cut_stack(), Some(("l0", "l2")), KNOB).unwrap();
        assert_eq!((s.h, s.v), (0.3, 0.1));
        assert_eq!((s.via.pin, s.via.bend), ([0.009, 0.0], 0.009));
        // The upper pair: the stacks go through every cut layer below.
        let (s, _) = segment_r(&cut_stack(), Some(("l2", "l3")), KNOB).unwrap();
        assert_eq!((s.h, s.v), (0.7, 0.5));
        assert_eq!(s.via.pin, [0.009 + 0.0045 + 0.003, 0.009 + 0.0045]);
        assert_eq!(s.via.bend, 0.003);
        // The names are checked as for the mean.
        let e = segment_r(&cut_stack(), Some(("l2", "l9")), KNOB).unwrap_err();
        assert_eq!(*e.code(), LAYER_RANGE_UNKNOWN);
    }

    #[test]
    fn a_cut_layer_without_resistance_counts_zero_with_the_warning_tim0456() {
        let mut s = cut_stack();
        s[3].via_r_kohm = None;
        let (r, mut warnings) = segment_r(&s, None, KNOB).unwrap();
        // The stack to l2 and the bend pass c1: they count the rest.
        assert_eq!((r.via.pin, r.via.bend), ([0.009, 0.009], 0.0));
        assert_eq!(warnings.len(), 1);
        let w = warnings.remove(0);
        assert_eq!(*w.code(), VIA_NO_R);
        assert_eq!(w.severity(), craft_api::diag::Severity::Warning);
        assert_eq!(
            w.message,
            "the via stacks of the signal wires, from the pin layer `l0` to `l1` (horizontal) \
             and `l2` (vertical), pass cut layers with no resistance in the library, which \
             count 0 kOhm: c1"
        );
        // A cut layer above the layers of the segments is not read.
        let mut s = cut_stack();
        s[5].via_r_kohm = None;
        assert_eq!(segment_r(&s, None, KNOB).unwrap().1, Vec::new());
    }

    #[test]
    fn routing_layers_with_no_cut_layer_between_them_are_tim0459() {
        // The cut layer between l1 and l2 is not in the library: the bend and the upper part
        // of the stack to l2 count 0, with a warning that names the pairs.
        let mut s = cut_stack();
        s.remove(3);
        let (r, warnings) = segment_r(&s, None, KNOB).unwrap();
        assert_eq!((r.via.pin, r.via.bend), ([0.009, 0.009], 0.0));
        assert_eq!(warnings.len(), 1);
        assert_eq!(*warnings[0].code(), NO_CUT_LAYER);
        assert_eq!(warnings[0].severity(), craft_api::diag::Severity::Warning);
        assert_eq!(
            warnings[0].message,
            "the library has no cut layer between routing layers of the signal wires, so the \
             via stack between them counts 0 kOhm: `l1` and `l2`"
        );
        // Two cut layers between two routing layers are both in the stack.
        let mut s = cut_stack();
        let mut extra = s[1].clone();
        extra.name = "c0b".to_owned();
        extra.via_r_kohm = Some(0.001);
        s.insert(2, extra);
        let (r, warnings) = segment_r(&s, None, KNOB).unwrap();
        assert_eq!(r.via.pin[0], 0.009 + 0.001);
        assert_eq!(warnings, Vec::new());
        // One routing layer: no layer above the pins.
        let e = segment_r(&cut_stack()[..1], None, KNOB).unwrap_err();
        assert_eq!(*e.code(), SEGMENT_NO_LAYER);
    }

    #[test]
    fn a_segment_layer_without_resistance_is_tim0457() {
        let mut s = cut_stack();
        s[4].r_kohm_per_um = None;
        let e = segment_r(&s, None, KNOB).unwrap_err();
        assert_eq!(*e.code(), SEGMENT_LAYER_NO_R);
        assert_eq!(
            e.message,
            "routing layer `l2`, the lowest vertical layer of the signal wires, has no \
             resistance per micron"
        );
        // The other layers need none: the pin layer and the upper layer are not read.
        let mut s = cut_stack();
        s[0].r_kohm_per_um = None;
        s[6].r_kohm_per_um = None;
        s[2].c_ff_per_um = None;
        assert!(segment_r(&s, None, KNOB).is_ok());
    }

    #[test]
    fn no_layer_of_a_direction_is_tim0458() {
        // Above the pin layer only a horizontal layer.
        let s = &cut_stack()[..3];
        let e = segment_r(s, None, KNOB).unwrap_err();
        assert_eq!(*e.code(), SEGMENT_NO_LAYER);
        assert_eq!(
            e.message,
            "the routing layers of the signal wires have no vertical layer above the lowest \
             routing layer, which holds the pins (`wire.signal_layer_range` is not set)"
        );
        let e = segment_r(&cut_stack(), Some(("l1", "l1")), KNOB).unwrap_err();
        assert_eq!(*e.code(), SEGMENT_NO_LAYER);
        assert!(
            e.message
                .ends_with("have no vertical layer in `wire.signal_layer_range`"),
            "{}",
            e.message
        );
    }

    #[test]
    fn diagonal_layer_is_tim0403() {
        let mut s = stack();
        s[2].direction = Some(Direction::Diag45);
        let e = unit(&s, None).unwrap_err();
        assert_eq!(*e.code(), LAYER_NO_RC);
        assert!(e.message.contains("`met1`") && e.message.contains("diagonal"));
    }

    #[test]
    fn missing_direction_is_tim0408() {
        // The lowest layer is vertical only.
        let e = unit(&stack(), Some(("li1", "li1"))).unwrap_err();
        assert_eq!(*e.code(), NO_DIRECTION_LAYER);
        assert!(e.message.contains("horizontal"), "{}", e.message);
    }
}
