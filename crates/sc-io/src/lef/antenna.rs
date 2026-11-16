//! The antenna statements of a layer (LEF/DEF 6.0 p108, Layer (Cut); p333, Layer (Routing)).
//!
//! `ANTENNAMODEL` sets the oxide model of the statements that follow it in the layer. A
//! statement before any `ANTENNAMODEL` belongs to `OXIDE1`, the published default "for a new
//! LAYER statement" (6.0 p340), with a folded note (`LEF0011`). A statement given twice for one
//! model keeps the last value (same page).

use sc_db::library::{
    AntennaFactor, AntennaRatio, AntennaRules, LayerArea, LayerRatio, PinAntenna,
};

use super::super::{Bad, Frame, Reader, bad};
use super::Cur;
use crate::Span;
use crate::codes::{LEF0011, LEF0012, LEF0013};
use crate::lef::scan::Tok;

/// The most oxide models of the reference (`OXIDE1` to `OXIDE32`).
const MAX_OXIDE: u8 = 32;

/// One parsed antenna statement.
enum Set {
    Model(u8),
    Real(fn(&mut AntennaRules) -> &mut Option<f64>, f64),
    Ratio(
        fn(&mut AntennaRules) -> &mut Option<AntennaRatio>,
        AntennaRatio,
    ),
    Factor(
        fn(&mut AntennaRules) -> &mut Option<AntennaFactor>,
        AntennaFactor,
    ),
    PlusCut,
    ReducePwl(Vec<(f64, f64)>),
}

impl Reader<'_> {
    /// An antenna statement of a layer.
    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one arm per antenna statement, each a field setter"
    )]
    pub(crate) fn antenna_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        let c = &mut Cur::new(args, span);
        let set = match kw {
            "ANTENNAMODEL" => Set::Model(self.oxide(c, MAX_OXIDE)?),
            "ANTENNAAREARATIO" => Set::Real(|a| &mut a.area_ratio, self.c_num(c)?),
            "ANTENNACUMAREARATIO" => Set::Real(|a| &mut a.cum_area_ratio, self.c_num(c)?),
            "ANTENNASIDEAREARATIO" => Set::Real(|a| &mut a.side_area_ratio, self.c_num(c)?),
            "ANTENNACUMSIDEAREARATIO" => Set::Real(|a| &mut a.cum_side_area_ratio, self.c_num(c)?),
            "ANTENNAGATEPLUSDIFF" => Set::Real(|a| &mut a.gate_plus_diff, self.c_num(c)?),
            "ANTENNAAREAMINUSDIFF" => Set::Real(|a| &mut a.area_minus_diff, self.c_num(c)?),
            "ANTENNADIFFAREARATIO" => Set::Ratio(|a| &mut a.diff_area_ratio, self.ratio(c)?),
            "ANTENNACUMDIFFAREARATIO" => Set::Ratio(|a| &mut a.cum_diff_area_ratio, self.ratio(c)?),
            "ANTENNADIFFSIDEAREARATIO" => {
                Set::Ratio(|a| &mut a.diff_side_area_ratio, self.ratio(c)?)
            }
            "ANTENNACUMDIFFSIDEAREARATIO" => {
                Set::Ratio(|a| &mut a.cum_diff_side_area_ratio, self.ratio(c)?)
            }
            "ANTENNAAREAFACTOR" => Set::Factor(|a| &mut a.area_factor, self.factor(c)?),
            "ANTENNASIDEAREAFACTOR" => Set::Factor(|a| &mut a.side_area_factor, self.factor(c)?),
            "ANTENNACUMROUTINGPLUSCUT" => Set::PlusCut,
            _ => Set::ReducePwl(self.pwl(c)?),
        };
        self.c_end(c, kw)?;
        let Some(Frame::Layer(l)) = self.stack.last_mut() else {
            return Ok(());
        };
        if let Set::Model(n) = set {
            l.antenna_model = Some(n);
            return Ok(());
        }
        let oxide = if let Some(n) = l.antenna_model {
            n
        } else {
            let name = l.name.clone();
            self.folds.add(LEF0011, "LAYER", kw, span, || {
                    format!(
                        "`{kw}` before any `ANTENNAMODEL` (first on layer `{}`) takes the published default `OXIDE1`",
                        super::super::clip(&name)
                    )
                });
            1
        };
        let Some(Frame::Layer(l)) = self.stack.last_mut() else {
            return Ok(());
        };
        let list = &mut l.rules.antenna;
        let i = if let Some(i) = list.iter().position(|a| a.oxide == oxide) {
            i
        } else {
            list.push(AntennaRules {
                oxide,
                ..AntennaRules::default()
            });
            list.len() - 1
        };
        let a = &mut list[i];
        match set {
            Set::Model(_) => {}
            Set::Real(field, v) => *field(a) = Some(v),
            Set::Ratio(field, v) => *field(a) = Some(v),
            Set::Factor(field, v) => *field(a) = Some(v),
            Set::PlusCut => a.cum_routing_plus_cut = true,
            Set::ReducePwl(p) => a.area_diff_reduce_pwl = Some(p),
        }
        Ok(())
    }

    /// `value` or `PWL ( ( d1 r1 ) ( d2 r2 ) ... )`.
    fn ratio(&self, c: &mut Cur<'_>) -> Result<AntennaRatio, Bad> {
        if self.c_eat(c, "PWL") {
            Ok(AntennaRatio::Pwl(self.pwl(c)?))
        } else {
            Ok(AntennaRatio::Value(self.c_num(c)?))
        }
    }

    /// `value [DIFFUSEONLY]`.
    fn factor(&self, c: &mut Cur<'_>) -> Result<AntennaFactor, Bad> {
        let value = self.c_num(c)?;
        Ok(AntennaFactor {
            value,
            diffuse_only: self.c_eat(c, "DIFFUSEONLY"),
        })
    }

    /// `( ( x1 y1 ) ( x2 y2 ) ... )` up to the end of the statement, at least one point. A
    /// parenthesis may be glued to a number.
    fn pwl(&self, c: &mut Cur<'_>) -> Result<Vec<(f64, f64)>, Bad> {
        let at = c.here();
        let mut words: Vec<String> = Vec::new();
        while !c.done() {
            let w = self.c_word(c)?;
            let spaced = w.replace('(', " ( ").replace(')', " ) ");
            words.extend(spaced.split_whitespace().map(str::to_owned));
        }
        let shape = || bad("expected `( ( x y ) ... )`", at);
        let num = |w: &str| crate::num::parse_f64(w).ok_or_else(shape);
        let inner = words
            .strip_prefix(&["(".to_owned()])
            .and_then(|w| w.strip_suffix(&[")".to_owned()]))
            .ok_or_else(shape)?;
        if inner.is_empty() || inner.len() % 4 != 0 {
            return Err(shape());
        }
        let mut out = Vec::with_capacity(inner.len() / 4);
        for p in inner.chunks(4) {
            if p[0] != "(" || p[3] != ")" {
                return Err(shape());
            }
            out.push((num(&p[1])?, num(&p[2])?));
        }
        if out.windows(2).any(|w| w[1].0 <= w[0].0) {
            return Err(Bad {
                code: LEF0013,
                why: "the diffusion areas of a `PWL` table must ascend".to_owned(),
                span: at,
            });
        }
        Ok(out)
    }
}

/// The most oxide models of a pin (`OXIDE1` to `OXIDE4`, LEF/DEF 6.0 p65).
const MAX_PIN_OXIDE: u8 = 4;

impl Reader<'_> {
    /// `OXIDEn` with `n` from 1 to `max`.
    fn oxide(&self, c: &mut Cur<'_>, max: u8) -> Result<u8, Bad> {
        let at = c.here();
        let w = self.c_word(c)?;
        w.strip_prefix("OXIDE")
            .filter(|d| d.bytes().all(|b| b.is_ascii_digit()) && !d.starts_with('0'))
            .and_then(|d| d.parse::<u8>().ok())
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| bad(format!("expected `OXIDE1` to `OXIDE{max}`"), at))
    }

    /// A value that is not negative: an area or a ratio.
    pub(super) fn c_area(&self, c: &mut Cur<'_>) -> Result<f64, Bad> {
        let at = c.here();
        let v = self.c_num(c)?;
        if v < 0.0 {
            return Err(bad("expected a value that is not negative", at));
        }
        Ok(v)
    }

    /// An antenna statement of a pin (LEF/DEF 6.0 p64 to p67). `ANTENNAMODEL` sets the oxide
    /// model of the gate areas and cumulative ratios that follow it; such a statement before
    /// any `ANTENNAMODEL` belongs to `OXIDE1`, the published default "for a new PIN
    /// statement", with a folded note (`LEF0012`). The partial areas and the diffusion area do
    /// not depend on the model. A statement given twice for one layer (and model) keeps the
    /// last value.
    #[allow(clippy::many_single_char_names, reason = "cursor, area and list names")]
    pub(crate) fn pin_antenna_stmt(
        &mut self,
        kw: &str,
        args: &[Tok],
        span: Span,
    ) -> Result<(), Bad> {
        let c = &mut Cur::new(args, span);
        if kw == "ANTENNAMODEL" {
            let n = self.oxide(c, MAX_PIN_OXIDE)?;
            self.c_end(c, kw)?;
            if let Some(Frame::Pin(p)) = self.stack.last_mut() {
                p.antenna_model = Some(n);
            }
            return Ok(());
        }
        let value = self.c_area(c)?;
        let layer = if self.c_eat(c, "LAYER") {
            Some(self.c_word(c)?)
        } else {
            None
        };
        self.c_end(c, kw)?;
        let car = matches!(
            kw,
            "ANTENNAMAXAREACAR" | "ANTENNAMAXSIDEAREACAR" | "ANTENNAMAXCUTCAR"
        );
        if car && layer.is_none() {
            return Err(bad(format!("`{kw}` needs `LAYER layerName`"), span));
        }
        let by_model = kw == "ANTENNAGATEAREA" || car;
        let Some(Frame::Pin(p)) = self.stack.last_mut() else {
            return Ok(());
        };
        let oxide = match (by_model, p.antenna_model) {
            (false, _) => 0,
            (true, Some(n)) => n,
            (true, None) => {
                let name = p.name.clone();
                self.folds.add(LEF0012, "PIN", kw, span, || {
                    format!(
                        "`{kw}` before any `ANTENNAMODEL` (first on pin `{}`) takes the published default `OXIDE1`",
                        super::super::clip(&name)
                    )
                });
                1
            }
        };
        let Some(Frame::Pin(p)) = self.stack.last_mut() else {
            return Ok(());
        };
        let a = &mut p.antenna;
        let area = LayerArea {
            layer: layer.clone(),
            area_um2: value,
        };
        match kw {
            "ANTENNADIFFAREA" => PinAntenna::set_area(&mut a.diff_area, area),
            "ANTENNAPARTIALMETALAREA" => PinAntenna::set_area(&mut a.partial_metal_area, area),
            "ANTENNAPARTIALMETALSIDEAREA" => {
                PinAntenna::set_area(&mut a.partial_metal_side_area, area);
            }
            "ANTENNAPARTIALCUTAREA" => PinAntenna::set_area(&mut a.partial_cut_area, area),
            "ANTENNAGATEAREA" => PinAntenna::set_area(&mut a.model_mut(oxide).gate_area, area),
            _ => {
                let Some(layer) = layer else {
                    return Ok(());
                };
                let r = LayerRatio {
                    layer,
                    ratio: value,
                };
                let m = a.model_mut(oxide);
                let list = match kw {
                    "ANTENNAMAXAREACAR" => &mut m.max_area_car,
                    "ANTENNAMAXSIDEAREACAR" => &mut m.max_side_area_car,
                    _ => &mut m.max_cut_car,
                };
                PinAntenna::set_ratio(list, r);
            }
        }
        Ok(())
    }
}
