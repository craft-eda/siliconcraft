//! The antenna rules of the library in the form the check reads: the routing and cut layers in
//! stack order, per layer and oxide model the ratios, factors and modifiers (LEF/DEF 6.0,
//! Layer (Routing) and Layer (Cut), antenna statements), and the lookups of pin values.
//!
//! A missing factor is 1 and a missing modifier is 0 (the values the reference publishes for the
//! statements). A ratio that is missing has the limit 0, which is no limit.

use craft_api::diag::Diagnostic;
use craft_db::library::{
    AntennaRatio, AntennaRules, Layer, LayerArea, LayerKind, LayerRatio, LayerRules,
};

use crate::codes::SIDE_RULE_WITHOUT_THICKNESS;

/// A piecewise linear function of the diffusion area, with the points ascending: linear between
/// points, and beyond the last point and below the first point the line of the last segment
/// (a table of one point is flat), as the reference checker evaluates a table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pwl(Vec<(f64, f64)>);

impl Pwl {
    /// The function of a stored ratio.
    #[must_use]
    pub fn of(r: Option<&AntennaRatio>) -> Self {
        match r {
            None => Pwl(Vec::new()),
            Some(AntennaRatio::Value(v)) => Pwl(vec![(0.0, *v)]),
            Some(AntennaRatio::Pwl(p)) => Pwl(p.clone()),
        }
    }

    /// The value at `x`, or `default` for a function without points. The reader refuses points
    /// that do not ascend strictly, so no segment has length 0.
    #[must_use]
    pub fn at_or(&self, x: f64, default: f64) -> f64 {
        let p = &self.0;
        match p.as_slice() {
            [] => default,
            [only] => only.1,
            _ => {
                // The segment [k - 1, k] that holds x; the last segment for x at or above the
                // last point and for x below the first point (the reference loop finds no
                // segment and keeps its last one).
                let last = p.len() - 1;
                let k = if x < p[0].0 {
                    last
                } else {
                    p.partition_point(|q| q.0 <= x).clamp(1, last)
                };
                let (a, b) = (p[k - 1], p[k]);
                a.1 + (x - a.0) * (b.1 - a.1) / (b.0 - a.0)
            }
        }
    }

    /// The value at `x`; 0 for a function without points.
    #[must_use]
    pub fn at(&self, x: f64) -> f64 {
        self.at_or(x, 0.0)
    }
}

/// The antenna rules of one oxide model on one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRule {
    /// The oxide model.
    pub oxide: u8,
    /// `ANTENNAAREARATIO`, 0 when missing.
    pub area_ratio: f64,
    /// `ANTENNADIFFAREARATIO`.
    pub diff_area_ratio: Pwl,
    /// `ANTENNACUMAREARATIO`, 0 when missing.
    pub cum_area_ratio: f64,
    /// `ANTENNACUMDIFFAREARATIO`.
    pub cum_diff_area_ratio: Pwl,
    /// `ANTENNASIDEAREARATIO`, 0 when missing.
    pub side_area_ratio: f64,
    /// `ANTENNADIFFSIDEAREARATIO`.
    pub diff_side_area_ratio: Pwl,
    /// `ANTENNACUMSIDEAREARATIO`, 0 when missing.
    pub cum_side_area_ratio: f64,
    /// `ANTENNACUMDIFFSIDEAREARATIO`.
    pub cum_diff_side_area_ratio: Pwl,
    /// The area factor of a metal layer without diffusion.
    pub metal_factor: f64,
    /// The area factor of a metal layer with diffusion.
    pub diff_metal_factor: f64,
    /// The area factor of a cut layer without diffusion.
    pub cut_factor: f64,
    /// The area factor of a cut layer with diffusion.
    pub diff_cut_factor: f64,
    /// The side area factor without diffusion.
    pub side_factor: f64,
    /// The side area factor with diffusion.
    pub diff_side_factor: f64,
    /// `ANTENNAAREAMINUSDIFF`.
    pub minus_diff: f64,
    /// `ANTENNAGATEPLUSDIFF`.
    pub plus_diff: f64,
    /// `ANTENNAAREADIFFREDUCEPWL`.
    pub reduce: Pwl,
    /// `ANTENNACUMROUTINGPLUSCUT`.
    pub cum_routing_plus_cut: bool,
    /// Whether the rule has a partial side area ratio (plain or `PWL`), which needs the thickness.
    pub has_side: bool,
}

impl ModelRule {
    /// The rule of a layer that has no statement for the model: no limits, factors 1.
    #[must_use]
    pub fn plain(oxide: u8) -> Self {
        Self::of(&AntennaRules {
            oxide,
            ..AntennaRules::default()
        })
    }

    /// The compiled form of the stored rules.
    #[must_use]
    pub fn of(r: &AntennaRules) -> Self {
        let (mut metal, mut diff_metal, mut cut, mut diff_cut) = (1.0, 1.0, 1.0, 1.0);
        if let Some(f) = &r.area_factor {
            diff_metal = f.value;
            diff_cut = f.value;
            if !f.diffuse_only {
                metal = f.value;
                cut = f.value;
            }
        }
        let (mut side, mut diff_side) = (1.0, 1.0);
        if let Some(f) = &r.side_area_factor {
            diff_side = f.value;
            if !f.diffuse_only {
                side = f.value;
            }
        }
        Self {
            oxide: r.oxide,
            area_ratio: r.area_ratio.unwrap_or(0.0),
            diff_area_ratio: Pwl::of(r.diff_area_ratio.as_ref()),
            cum_area_ratio: r.cum_area_ratio.unwrap_or(0.0),
            cum_diff_area_ratio: Pwl::of(r.cum_diff_area_ratio.as_ref()),
            side_area_ratio: r.side_area_ratio.unwrap_or(0.0),
            diff_side_area_ratio: Pwl::of(r.diff_side_area_ratio.as_ref()),
            cum_side_area_ratio: r.cum_side_area_ratio.unwrap_or(0.0),
            cum_diff_side_area_ratio: Pwl::of(r.cum_diff_side_area_ratio.as_ref()),
            metal_factor: metal,
            diff_metal_factor: diff_metal,
            cut_factor: cut,
            diff_cut_factor: diff_cut,
            side_factor: side,
            diff_side_factor: diff_side,
            minus_diff: r.area_minus_diff.unwrap_or(0.0),
            plus_diff: r.gate_plus_diff.unwrap_or(0.0),
            reduce: Pwl(r.area_diff_reduce_pwl.clone().unwrap_or_default()),
            cum_routing_plus_cut: r.cum_routing_plus_cut,
            has_side: r.side_area_ratio.is_some() || r.diff_side_area_ratio.is_some(),
        }
    }
}

/// One routing or cut layer of the stack.
#[derive(Clone, Debug)]
pub struct StackLayer {
    /// The index in the library layers.
    pub lib: u16,
    /// True for a cut layer.
    pub cut: bool,
    /// `THICKNESS` in microns.
    pub thickness_um: Option<f64>,
    /// The rules per oxide model, ascending by model.
    pub rules: Vec<ModelRule>,
}

/// The antenna rules of a library.
#[derive(Clone, Debug)]
pub struct AntennaTech {
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The routing and cut layers, bottom up.
    pub stack: Vec<StackLayer>,
    /// The stack position of each library layer.
    pos_of: Vec<Option<u16>>,
    /// The oxide models some layer has rules for, ascending.
    pub models: Vec<u8>,
}

impl AntennaTech {
    /// Compiles the rules; the warnings name each routing layer with a side area ratio and no
    /// thickness (`DRC0211`), whose side ratios are not checked.
    #[must_use]
    pub fn new(layers: &[Layer], rules: &[LayerRules], dbu_per_um: u32) -> (Self, Vec<Diagnostic>) {
        let mut stack = Vec::new();
        let mut pos_of = vec![None; layers.len()];
        let mut models: Vec<u8> = Vec::new();
        let mut diags = Vec::new();
        for (i, l) in layers.iter().enumerate() {
            let cut = match l.kind {
                LayerKind::Routing => false,
                LayerKind::Cut => true,
                _ => continue,
            };
            let Ok(lib) = u16::try_from(i) else { continue };
            let r = rules.get(i);
            let mut model_rules: Vec<ModelRule> = r
                .map(|r| r.antenna.iter().map(ModelRule::of).collect())
                .unwrap_or_default();
            model_rules.sort_by_key(|m| m.oxide);
            models.extend(model_rules.iter().map(|m| m.oxide));
            let thickness_um = r.and_then(|r| r.thickness_um).filter(|t| *t > 0.0);
            if !cut && thickness_um.is_none() && model_rules.iter().any(|m| m.has_side) {
                diags.push(Diagnostic::new(
                    SIDE_RULE_WITHOUT_THICKNESS,
                    format!(
                        "layer {} has a side area antenna rule and no THICKNESS; its side ratios are not checked",
                        l.name
                    ),
                ));
            }
            pos_of[i] = u16::try_from(stack.len()).ok();
            stack.push(StackLayer {
                lib,
                cut,
                thickness_um,
                rules: model_rules,
            });
        }
        models.sort_unstable();
        models.dedup();
        (
            Self {
                dbu_per_um: f64::from(dbu_per_um),
                stack,
                pos_of,
                models,
            },
            diags,
        )
    }

    /// The stack position of library layer `lib`, when it is a routing or cut layer.
    #[must_use]
    pub fn pos(&self, lib: u16) -> Option<usize> {
        self.pos_of
            .get(usize::from(lib))
            .copied()
            .flatten()
            .map(usize::from)
    }

    /// The rule of `oxide` on the layer at stack position `pos`.
    #[must_use]
    pub fn rule(&self, pos: usize, oxide: u8) -> Option<&ModelRule> {
        self.stack[pos].rules.iter().find(|r| r.oxide == oxide)
    }
}

/// The value of the last entry with the greatest layer at or below `layer`; an entry without a
/// layer applies below every layer; 0 when none (the layers are library indices).
#[must_use]
pub fn at_or_below(list: &[LayerArea], layer: usize) -> f64 {
    let mut best: Option<(i64, f64)> = None;
    for e in list {
        let n = e
            .layer
            .map_or(-1, |l| i64::try_from(l.index()).unwrap_or(i64::MAX));
        if n <= i64::try_from(layer).unwrap_or(i64::MAX) && best.is_none_or(|b| n >= b.0) {
            best = Some((n, e.area_um2));
        }
    }
    best.map_or(0.0, |b| b.1)
}

/// The value of the last entry on `layer`, else of the last entry without a layer, else 0.
#[must_use]
pub fn on_layer(list: &[LayerArea], layer: usize) -> f64 {
    let mut on = None;
    let mut any = None;
    for e in list {
        match e.layer {
            Some(l) if l.index() == layer => on = Some(e.area_um2),
            None => any = Some(e.area_um2),
            Some(_) => {}
        }
    }
    on.or(any).unwrap_or(0.0)
}

/// The ratio of the last entry on `layer`, 0 when none.
#[must_use]
pub fn ratio_on_layer(list: &[LayerRatio], layer: usize) -> f64 {
    list.iter()
        .rfind(|e| e.layer.index() == layer)
        .map_or(0.0, |e| e.ratio)
}
