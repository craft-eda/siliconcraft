//! The unit resistance and capacitance of the two routing directions.
//!
//! One average per direction over the routing layers in use, as the timing engine design
//! says (section 5). The layers in use are a range of the routing layers named by its lowest
//! and its highest layer, or every routing layer. The mean is the arithmetic mean of the
//! per-layer values of each direction; vias are ignored. The layer values come from the
//! technology file, in kOhm and fF per micron.

use sc_api::diag::Diagnostic;
use sc_db::library::{Direction, Layer, LayerKind};

use crate::codes::{
    LAYER_NO_RC, LAYER_RANGE_COUNT, LAYER_RANGE_ORDER, LAYER_RANGE_UNKNOWN, NO_DIRECTION_LAYER,
    WIRE_RC_AND_RANGE, WIRE_RC_HALF, WIRE_RC_RANGE,
};

/// The unit resistance (kOhm per um) and capacitance (fF per um) of each direction, and the
/// stub of each sink pin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitRc {
    /// Horizontal: kOhm per um, fF per um.
    pub h: (f64, f64),
    /// Vertical: kOhm per um, fF per um.
    pub v: (f64, f64),
    /// The stub of each sink pin, in kOhm and fF: a wire from the place of the pin in the tree
    /// to the pin, with this resistance and capacitance (the pin access: vias and the short
    /// wire to the pin shape), whatever the length of the net. `(0, 0)` is no stub. Set for
    /// signal nets by `wire.signal_r_sink_kohm` and `wire.signal_c_sink_ff`; the clock estimate
    /// has none.
    pub sink: (f64, f64),
}

/// No stub at the sink pins.
pub const NO_SINK: (f64, f64) = (0.0, 0.0);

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
    /// capacitance of the table at that length in both directions; with a table `r`, the
    /// resistance of that table the same way; the rest, and the sink stub, unchanged. Without
    /// tables, the unit itself. The one place that applies a table to a unit.
    #[must_use]
    pub fn with_table(
        &self,
        c: Option<&super::c_table::CTable>,
        r: Option<&super::c_table::CTable>,
        length_um: f64,
    ) -> UnitRc {
        let mut u = *self;
        if let Some(t) = c {
            let v = t.rate(length_um);
            (u.h.1, u.v.1) = (v, v);
        }
        if let Some(t) = r {
            let v = t.rate(length_um);
            (u.h.0, u.v.0) = (v, v);
        }
        u
    }

    /// This unit RC with the resistance and the capacitance per um of both directions times
    /// `factor`: the wire of a net whose length is `factor` times its Steiner length, per um
    /// of the Steiner length. The sink stub does not grow with the length and is unchanged.
    /// The factor 1 gives the unit bit for bit.
    #[must_use]
    pub fn detoured(&self, factor: f64) -> UnitRc {
        UnitRc {
            h: (self.h.0 * factor, self.h.1 * factor),
            v: (self.v.0 * factor, self.v.1 * factor),
            sink: self.sink,
        }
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
            if v < 0.0 && v.to_bits() != (-1.0_f64).to_bits() {
                return Err(Diagnostic::new(
                    WIRE_RC_RANGE,
                    format!(
                        "`wire.{kind}_{what}` is {v}; -1 is unset and any other value must be at least 0"
                    ),
                ));
            }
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
                sink: NO_SINK,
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
            sink: NO_SINK,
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
    use sc_core::geom::Point;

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
