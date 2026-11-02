//! `plan`: checks patterns and strategies given in microns and layer names and turns them into
//! the stored plan in DBU and layer indexes.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_core::units::DbuPerMicron;
use sc_db::library::{LayerKind, PinUse};
use sc_db::{LibSet, Snapshot};

use super::data::{Axis, Pattern, PatternKind, PdnData, Strategy, ViaChoice};
use crate::codes;

/// The geometry of a pattern as given.
#[derive(Clone, Debug, PartialEq)]
pub enum PatternSpec {
    /// Rails along the rows. `layer: None` takes the lowest routing layer that holds a rail pin
    /// of the cells.
    Rails {
        /// The layer name.
        layer: Option<String>,
    },
    /// Straps.
    Straps {
        /// The layer name.
        layer: String,
        /// The direction.
        axis: Axis,
        /// The strap width.
        width_um: f64,
        /// The gap between the edges of two straps of one group.
        spacing_um: f64,
        /// The distance between groups.
        pitch_um: f64,
        /// From the lower or left edge of the region to the centre line of the first strap.
        offset_um: f64,
    },
}

/// A pattern as given.
#[derive(Clone, Debug, PartialEq)]
pub struct PatternParams {
    /// The name.
    pub name: String,
    /// The geometry.
    pub spec: PatternSpec,
}

/// A via rule choice as given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaRuleParams {
    /// The lower routing layer.
    pub bottom: String,
    /// The upper routing layer, the next one above `bottom`.
    pub top: String,
    /// The generate via rule.
    pub rule: String,
}

/// A strategy as given.
#[derive(Clone, Debug, PartialEq)]
pub struct StrategyParams {
    /// The name.
    pub name: String,
    /// The pattern name.
    pub pattern: String,
    /// The nets; `None` is every supply net in declaration order.
    pub nets: Option<Vec<String>>,
    /// The region `[x0, y0, x1, y1]` in microns; `None` is the core.
    pub region_um: Option<[f64; 4]>,
    /// Via rules that replace the defaults.
    pub via_rules: Vec<ViaRuleParams>,
    /// Blockages `[x0, y0, x1, y1]` in microns, on every layer.
    pub blockages_um: Vec<[f64; 4]>,
}

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(codes::PLAN, msg)
}

fn dbu(scale: DbuPerMicron, v: f64, what: &str) -> Result<i32, Diagnostic> {
    if !v.is_finite() {
        return Err(bad(format!("{what} is not a number")));
    }
    scale.to_dbu(v).map_err(|e| bad(format!("{what}: {e}")))
}

fn rect_um(scale: DbuPerMicron, r: [f64; 4], what: &str) -> Result<Rect, Diagnostic> {
    let [x0, y0, x1, y1] = r;
    let lo = Point {
        x: dbu(scale, x0, what)?,
        y: dbu(scale, y0, what)?,
    };
    let hi = Point {
        x: dbu(scale, x1, what)?,
        y: dbu(scale, y1, what)?,
    };
    if lo.x >= hi.x || lo.y >= hi.y {
        return Err(bad(format!("{what} is empty")));
    }
    Ok(Rect { lo, hi })
}

fn routing_layer(libs: &LibSet, name: &str, what: &str) -> Result<u32, Diagnostic> {
    let id = libs
        .layer(name)
        .filter(|l| libs.layers()[l.index()].kind == LayerKind::Routing)
        .ok_or_else(|| {
            let names: Vec<&str> = libs
                .layers()
                .iter()
                .filter(|l| l.kind == LayerKind::Routing)
                .map(|l| l.name.as_str())
                .collect();
            bad(format!(
                "{what}: `{name}` is not a routing layer; the routing layers are {}",
                names.join(", ")
            ))
        })?;
    Ok(id.raw())
}

/// The lowest routing layer that holds a rail pin of a cell of the design: a power or ground
/// pin shape that spans the whole width of its master.
fn rail_layer(snap: &Snapshot) -> Option<u32> {
    let d = &snap.design;
    let libs = d.libs.as_deref()?;
    let top = d.top?;
    let mut best: Option<u32> = None;
    let mut seen = std::collections::BTreeSet::new();
    for (_, c) in super::supply::top_cells(d, top) {
        if !seen.insert(c) {
            continue;
        }
        let m = libs.master(c);
        for p in m
            .pins
            .iter()
            .filter(|p| matches!(p.use_, PinUse::Power | PinUse::Ground))
        {
            for s in &p.shapes {
                let routing =
                    libs.layers().get(s.layer.index()).map(|l| l.kind) == Some(LayerKind::Routing);
                if routing && s.rect.lo.x <= 0 && s.rect.hi.x >= m.size.x {
                    let l = s.layer.raw();
                    best = Some(best.map_or(l, |b| b.min(l)));
                }
            }
        }
    }
    best
}

/// The generate via rules of the library for the adjacent routing layers `bottom` and `top`,
/// in library order.
pub(crate) fn generate_rules(
    libs: &LibSet,
    bottom: u32,
    top: u32,
) -> impl Iterator<Item = &sc_db::library::ViaRule> {
    libs.via_rules().iter().filter(move |r| {
        if !r.generate {
            return false;
        }
        let routing: Vec<u32> = r
            .layers
            .iter()
            .map(|l| l.layer.raw())
            .filter(|&l| libs.layers().get(l as usize).map(|x| x.kind) == Some(LayerKind::Routing))
            .collect();
        routing.len() == 2 && routing.contains(&bottom) && routing.contains(&top)
    })
}

/// The next routing layer above `l`.
pub(crate) fn next_routing(libs: &LibSet, l: u32) -> Option<u32> {
    libs.layers()
        .iter()
        .enumerate()
        .skip(l as usize + 1)
        .find(|(_, x)| x.kind == LayerKind::Routing)
        .and_then(|(i, _)| u32::try_from(i).ok())
}

/// Builds the plan. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010`, `FLP0023` without supply nets, `FLP0024` when a strategy is built,
/// `FLP0022` for a pattern or strategy that breaks a rule.
#[allow(clippy::too_many_lines, reason = "one check after the other")]
pub fn plan(
    snap: &Snapshot,
    patterns: &[PatternParams],
    strategies: &[StrategyParams],
) -> Result<PdnData, Diagnostic> {
    let (d, libs, _) = super::context(snap)?;
    let old = super::data_of(d)
        .filter(|x| !x.supplies.is_empty())
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_SUPPLY,
                "the design has no supply nets; run `floorplan.supply_nets` first",
            )
        })?;
    if old.any_built() {
        return Err(Diagnostic::new(
            codes::BUILT,
            "the power grid has built strategies; remove them with `floorplan.pdn_remove` before changing the plan",
        ));
    }
    let scale = DbuPerMicron::new(libs.dbu_per_micron())
        .map_err(|e| bad(format!("the library set: {e}")))?;
    if strategies.is_empty() {
        return Err(bad("the plan has no strategy".into()));
    }
    let mut out_patterns = Vec::new();
    for (i, p) in patterns.iter().enumerate() {
        if p.name.is_empty() {
            return Err(bad(format!("pattern {i} has an empty name")));
        }
        if patterns[..i].iter().any(|o| o.name == p.name) {
            return Err(bad(format!("pattern `{}` is given twice", p.name)));
        }
        let what = format!("pattern `{}`", p.name);
        let kind = match &p.spec {
            PatternSpec::Rails { layer } => {
                let layer = match layer {
                    Some(l) => routing_layer(libs, l, &what)?,
                    None => rail_layer(snap).ok_or_else(|| {
                        bad(format!(
                            "{what}: no cell of the design has a power or ground pin that spans its width, so the rail layer is not known; name it"
                        ))
                    })?,
                };
                PatternKind::Rails { layer }
            }
            PatternSpec::Straps {
                layer,
                axis,
                width_um,
                spacing_um,
                pitch_um,
                offset_um,
            } => {
                let layer = routing_layer(libs, layer, &what)?;
                let width = dbu(scale, *width_um, &format!("{what}: the width"))?;
                let spacing = dbu(scale, *spacing_um, &format!("{what}: the spacing"))?;
                let pitch = dbu(scale, *pitch_um, &format!("{what}: the pitch"))?;
                let offset = dbu(scale, *offset_um, &format!("{what}: the offset"))?;
                if width <= 0 || pitch <= 0 || spacing < 0 || offset < 0 {
                    return Err(bad(format!(
                        "{what}: width and pitch must be above 0, spacing and offset 0 or more"
                    )));
                }
                if width % 2 != 0 {
                    return Err(bad(format!(
                        "{what}: the width of {width} DBU is odd, so the centre line is off the DBU grid"
                    )));
                }
                PatternKind::Straps {
                    layer,
                    axis: *axis,
                    width,
                    spacing,
                    pitch,
                    offset,
                }
            }
        };
        out_patterns.push(Pattern {
            name: p.name.clone(),
            kind,
        });
    }
    let mut out = Vec::new();
    for (i, s) in strategies.iter().enumerate() {
        if s.name.is_empty() {
            return Err(bad(format!("strategy {i} has an empty name")));
        }
        if strategies[..i].iter().any(|o| o.name == s.name) {
            return Err(bad(format!("strategy `{}` is given twice", s.name)));
        }
        let what = format!("strategy `{}`", s.name);
        let Some(pat) = out_patterns.iter().find(|p| p.name == s.pattern) else {
            return Err(bad(format!(
                "{what} names an unknown pattern `{}`",
                s.pattern
            )));
        };
        let nets = match &s.nets {
            Some(n) => n.clone(),
            None => old.supplies.iter().map(|x| x.net.clone()).collect(),
        };
        if nets.is_empty() {
            return Err(bad(format!("{what} has no net")));
        }
        for (k, n) in nets.iter().enumerate() {
            if old.supply(n).is_none() {
                return Err(bad(format!(
                    "{what} names `{n}`, which is not a supply net"
                )));
            }
            if nets[..k].contains(n) {
                return Err(bad(format!("{what} names `{n}` twice")));
            }
        }
        if let PatternKind::Straps {
            width,
            spacing,
            pitch,
            ..
        } = pat.kind
        {
            let n = i64::try_from(nets.len()).unwrap_or(i64::MAX);
            let group = n * i64::from(width) + (n - 1) * i64::from(spacing);
            if group > i64::from(pitch) {
                return Err(bad(format!(
                    "{what}: a group of {n} straps is {group} DBU wide, more than the pitch of {pitch} DBU of pattern `{}`",
                    pat.name
                )));
            }
        }
        let region = match s.region_um {
            Some(r) => Some(rect_um(scale, r, &format!("{what}: the region"))?),
            None => None,
        };
        let mut blockages = Vec::new();
        for b in &s.blockages_um {
            blockages.push(rect_um(scale, *b, &format!("{what}: a blockage"))?);
        }
        let mut via_rules = Vec::new();
        for v in &s.via_rules {
            let bottom = routing_layer(libs, &v.bottom, &what)?;
            let top = routing_layer(libs, &v.top, &what)?;
            if next_routing(libs, bottom) != Some(top) {
                return Err(bad(format!(
                    "{what}: `{}` is not the routing layer right above `{}`",
                    v.top, v.bottom
                )));
            }
            if !generate_rules(libs, bottom, top).any(|r| r.name == v.rule) {
                return Err(bad(format!(
                    "{what}: `{}` is not a generate via rule between `{}` and `{}`",
                    v.rule, v.bottom, v.top
                )));
            }
            if via_rules.iter().any(|c: &ViaChoice| c.bottom == bottom) {
                return Err(bad(format!(
                    "{what}: two via rules for `{}` and `{}`",
                    v.bottom, v.top
                )));
            }
            via_rules.push(ViaChoice {
                bottom,
                top,
                rule: v.rule.clone(),
            });
        }
        out.push(Strategy {
            name: s.name.clone(),
            pattern: s.pattern.clone(),
            nets,
            region,
            via_rules,
            blockages,
        });
    }
    let data = PdnData {
        supplies: old.supplies.clone(),
        patterns: out_patterns,
        built: vec![None; out.len()],
        strategies: out,
    };
    data.validate().map_err(|e| bad(format!("the plan {e}")))?;
    Ok(data)
}
