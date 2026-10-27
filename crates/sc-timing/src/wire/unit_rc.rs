//! The unit resistance and capacitance of the two routing directions.
//!
//! One average per direction over the routing layers in use, as the timing engine design
//! says (section 5). The mean is the arithmetic mean of the per-layer values of each
//! direction; vias are ignored. The layer values come from the technology file, in kOhm and
//! fF per micron.

use sc_api::diag::Diagnostic;
use sc_db::library::{Direction, Layer, LayerKind};

use crate::codes::{LAYER_NO_RC, NO_DIRECTION_LAYER};

/// The unit resistance (kOhm per um) and capacitance (fF per um) of each direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitRc {
    /// Horizontal: kOhm per um, fF per um.
    pub h: (f64, f64),
    /// Vertical: kOhm per um, fF per um.
    pub v: (f64, f64),
}

impl UnitRc {
    /// The mean over the routing layers, limited to the lowest `lowest_n` of them in layer
    /// order (0 takes all).
    ///
    /// # Errors
    /// `TIM0403` naming a layer in use that has no resistance, no capacitance, or a direction
    /// that is not horizontal or vertical; `TIM0408` when the layers in use have no layer of
    /// one direction.
    pub fn from_layers(layers: &[Layer], lowest_n: u32) -> Result<UnitRc, Diagnostic> {
        let limit = if lowest_n == 0 {
            usize::MAX
        } else {
            lowest_n as usize
        };
        // Sums and counts per direction: [horizontal, vertical].
        let mut sum = [(0.0_f64, 0.0_f64); 2];
        let mut n = [0_u32; 2];
        for l in layers
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .take(limit)
        {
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

    fn layer(name: &str, kind: LayerKind, dir: Option<Direction>, r: f64, c: f64) -> Layer {
        Layer {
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

    #[test]
    fn mean_over_routing_layers_of_each_direction() {
        let u = UnitRc::from_layers(&stack(), 0).unwrap();
        assert_eq!(u.h, ((0.3 + 0.7) / 2.0, (0.4 + 0.8) / 2.0));
        assert_eq!(u.v, ((0.1 + 0.5) / 2.0, (0.2 + 0.6) / 2.0));
    }

    #[test]
    fn lowest_n_limits_the_layers() {
        // The three lowest routing layers are li1, met1, met2; the cut layer does not count.
        let u = UnitRc::from_layers(&stack(), 3).unwrap();
        assert_eq!(u.h, (0.3, 0.4));
        assert_eq!(u.v, ((0.1 + 0.5) / 2.0, (0.2 + 0.6) / 2.0));
    }

    #[test]
    fn layer_without_rc_is_tim0403() {
        let mut s = stack();
        s[3].c_ff_per_um = None;
        let e = UnitRc::from_layers(&s, 0).unwrap_err();
        assert_eq!(*e.code(), LAYER_NO_RC);
        assert!(e.message.contains("`met2`"), "{}", e.message);
        assert!(e.message.contains("capacitance"), "{}", e.message);
        let mut s = stack();
        s[2].r_kohm_per_um = None;
        let e = UnitRc::from_layers(&s, 0).unwrap_err();
        assert!(e.message.contains("`met1`") && e.message.contains("resistance"));
        let mut s = stack();
        s[4].direction = None;
        let e = UnitRc::from_layers(&s, 0).unwrap_err();
        assert!(e.message.contains("`met3`") && e.message.contains("direction"));
        // Below `wire.layers` the bad layer is not in use.
        assert!(UnitRc::from_layers(&s, 3).is_ok());
    }

    #[test]
    fn diagonal_layer_is_tim0403() {
        let mut s = stack();
        s[2].direction = Some(Direction::Diag45);
        let e = UnitRc::from_layers(&s, 0).unwrap_err();
        assert_eq!(*e.code(), LAYER_NO_RC);
        assert!(e.message.contains("`met1`") && e.message.contains("diagonal"));
    }

    #[test]
    fn missing_direction_is_tim0408() {
        // The lowest layer is vertical only.
        let e = UnitRc::from_layers(&stack(), 1).unwrap_err();
        assert_eq!(*e.code(), NO_DIRECTION_LAYER);
        assert!(e.message.contains("horizontal"), "{}", e.message);
    }
}
