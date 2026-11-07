//! The antenna statements of a layer (LEF/DEF 6.0 p108, Layer (Cut); p333, Layer (Routing)).
//!
//! `ANTENNAMODEL` sets the oxide model of the statements that follow it in the layer. A
//! statement before any `ANTENNAMODEL` belongs to `OXIDE1`, the published default "for a new
//! LAYER statement" (6.0 p340), with a folded note (`LEF0011`). A statement given twice for one
//! model keeps the last value (same page).

use sc_db::library::{AntennaFactor, AntennaRatio, AntennaRules};

use super::super::{Bad, Frame, Reader, bad};
use super::Cur;
use crate::Span;
use crate::codes::LEF0011;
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
            "ANTENNAMODEL" => {
                let at = c.here();
                let w = self.c_word(c)?;
                let n = w
                    .strip_prefix("OXIDE")
                    .filter(|d| d.bytes().all(|b| b.is_ascii_digit()) && !d.starts_with('0'))
                    .and_then(|d| d.parse::<u8>().ok())
                    .filter(|n| (1..=MAX_OXIDE).contains(n))
                    .ok_or_else(|| bad("expected `OXIDE1` to `OXIDE32`", at))?;
                Set::Model(n)
            }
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
        Ok(out)
    }
}
