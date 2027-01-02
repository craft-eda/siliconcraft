//! The provider `pattern` as an analysis of the typed store: [`PatternHost`] builds the
//! routing estimate of a placement on the grid, the usable capacity and the costs of a step, over
//! a source of the placement ([`SourceFactory`]).
//!
//! What is built. The placement is read through the source; the usable capacity
//! (`sc_grid::usable`) is built from the design of the snapshot and the pins of the placement
//! (the reserve counts them), then the router over the edge capacity of the resource model. The
//! capacity depends on the placement (the obstructions of the instances, the pins of the
//! reserve) and on the special wiring, so a change of either builds the value again
//! ([`Host::rebuild_on`]): the capacity is never stale. Only a change that touches neither
//! (constraints, for one) leaves the value as it is.
//!
//! The notes of a build (the model, the layers, the pin layer, the reserve, the layers without
//! a resistance) are emitted as they are produced and kept with the value, so a step that is
//! served the value emits them again and its output does not depend on reuse.
//!
//! The consumer of this host is `route.estimate`: it reads the demand of every layer at the
//! cost of a step, and a provider that cannot give that is refused before its first estimate
//! (`RTE0048`).

use std::marker::PhantomData;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValues, Knobs as _};
use craft_db::Design;
use craft_db::journal::Dirty;
use craft_kernel::Env;
use sc_grid::ResourceModel;
use sc_grid::congestion::{
    CongestionEstimator as _, CostClass, EstimatorMeta, LayerDetail, Need, PlacedView, admits,
};
use sc_grid::layers::RoutingLayer;
use sc_grid::usable::{Capacity, Item, ReserveParams, UsableError, UsableParams};
use sc_grid::{Host, Hosting, SourceFactory};

use crate::codes::{
    ESTIMATE_NEEDS, LAYER_NO_R, PIN_LAYER, RESERVE, RESERVE_ACCESS_LAYER, RESERVE_LAYER,
    RESERVE_ORDER,
};
use crate::estimator::PatternEstimator;
use crate::grid::RouteGrid;
use crate::knobs::{RouteEstimateKnobs, RouteGlobalKnobs, RouteMazeKnobs};
use crate::pattern::PatternDp;
use crate::router::RouterParts;
use crate::topology::global_topology;
use crate::{LogisticCost, Negotiation, RowUnits};

/// What `route.estimate` reads of a provider: the demand of every layer, at the cost of a step.
pub const ESTIMATE_NEED: Need = Need {
    layers: LayerDetail::PerLayer,
    max_cost: CostClass::PerStep,
};

/// Refuses a provider that cannot give what `route.estimate` reads (`RTE0048`).
///
/// # Errors
/// `RTE0048` naming the provider, what it gives and what the step needs.
pub fn check_estimator(meta: &EstimatorMeta) -> Result<(), Diagnostic> {
    if admits(meta, &ESTIMATE_NEED) {
        return Ok(());
    }
    Err(Diagnostic::new(
        ESTIMATE_NEEDS,
        format!(
            "the estimator `{}` gives {:?} demand at cost {:?} and `route.estimate` needs {:?} demand at cost {:?} or below",
            meta.id, meta.layers, meta.cost, ESTIMATE_NEED.layers, ESTIMATE_NEED.max_cost
        ),
    ))
}

/// The units of the loop rows of routing: the DBU per um and the layer names, lowest first.
#[must_use]
pub fn row_units(layers: &[RoutingLayer], dbu: u32) -> RowUnits {
    RowUnits {
        dbu_per_um: dbu,
        layers: layers.iter().map(|l| l.name.clone()).collect(),
    }
}

/// The cost of one via level in DBU of wire: `via_gcells` sides of the `GCell` of the grid routed.
#[must_use]
pub fn via_cost_dbu(via_gcells: f64, tile_um: f64, coarsen: i64, dbu_per_um: u32) -> u64 {
    #[allow(clippy::cast_precision_loss, reason = "a small factor")]
    let side_um = tile_um * coarsen as f64;
    let v = (via_gcells * side_um * f64::from(dbu_per_um)).round_ties_even();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a knob of at most 10000 GCell sides"
    )]
    let v = v.max(0.0) as u64;
    v
}

/// What one DBU of wire costs more on each routing layer, `weight * R / Rmax` in `1/256`, and the
/// layers without a resistance. With such a layer, or with weight 0, the term is off.
#[must_use]
pub fn layer_extra(
    all: &[craft_db::library::model::Layer],
    layers: &[RoutingLayer],
    weight: f64,
) -> (Vec<u32>, Vec<String>) {
    if weight <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let no_r: Vec<String> = layers
        .iter()
        .filter(|l| !all[l.id.index()].r_kohm_per_um.is_some_and(|r| r > 0.0))
        .map(|l| format!("`{}`", l.name))
        .collect();
    if !no_r.is_empty() {
        return (Vec::new(), no_r);
    }
    let r: Vec<f64> = layers
        .iter()
        .map(|l| all[l.id.index()].r_kohm_per_um.unwrap_or(0.0))
        .collect();
    let top = r.iter().copied().fold(0.0, f64::max);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive cost, below the range of the knob times 256"
    )]
    let extra = r
        .iter()
        .map(|v| (weight * v / top * f64::from(crate::cost::UNIT)).round_ties_even() as u32)
        .collect();
    (extra, Vec::new())
}

/// The reserve settings of the knobs `route.estimate.reserve_*`.
#[must_use]
pub fn reserve_params(k: &RouteEstimateKnobs) -> ReserveParams {
    ReserveParams {
        max: k.reserve_max,
        min: k.reserve_min,
        mid: k.reserve_mid,
        slope: k.reserve_slope,
        rudy_weight: k.reserve_rudy_weight,
        layers: k.reserve_layers.clone(),
    }
}

/// The diagnostic of an item of the build of the capacity.
fn item_note(i: Item) -> Diagnostic {
    match i {
        Item::Note(d) => d,
        Item::PinLayer(name) => Diagnostic::new(
            PIN_LAYER,
            format!("pins are taken on `{name}`, the lowest routing layer of the library"),
        ),
        Item::ReserveOnAccessLayer(name) => Diagnostic::new(
            RESERVE_ACCESS_LAYER,
            format!(
                "`{name}` in `route.estimate.reserve_layers` is the layer the pin accesses land on: its pins are static demand and it takes no reserve"
            ),
        ),
        Item::Reserve(n) => {
            let what = match n.counts {
                Some((pins, wire)) => format!(
                    "{pins} pins and {wire} DBU of wire spread over the nets; logistic ratio around {} with slope {}",
                    n.mid, n.slope
                ),
                None => "the same share in every GCell".to_owned(),
            };
            Diagnostic::new(
                RESERVE,
                format!(
                    "the capacity of {} keeps {} to {} of its free tracks ({what})",
                    n.layers.join(", "),
                    n.min,
                    n.max,
                ),
            )
        }
    }
}

/// The error of the build of the capacity with its code.
fn usable_error(e: UsableError) -> Diagnostic {
    match e {
        UsableError::Diag(d) => d,
        UsableError::ReserveLayer { want, names } => Diagnostic::new(
            RESERVE_LAYER,
            format!(
                "`{want}` in `route.estimate.reserve_layers` is not a routing layer of the estimate ({})",
                names.join(", ")
            ),
        ),
        UsableError::ReserveOrder { min, max } => Diagnostic::new(
            RESERVE_ORDER,
            format!("`route.estimate.reserve_min` ({min}) is above `reserve_max` ({max})"),
        ),
    }
}

/// The capacity that `route.estimate`, `route.global` and the wire ratio of `place.check` read:
/// the layers from `min` to `max`, the free tracks of a grid of `tile_um` `GCell`s over the die
/// without the blockers, merged and reserved by the knobs `route.estimate.*`. Emits the notes
/// as they are produced and appends a copy of each to `notes`.
///
/// # Errors
/// The errors of the die, the grid, the layers and the capacity, and `RTE0035`, `RTE0036`.
pub fn usable_capacity(
    env: &mut Env,
    design: &Design,
    view: &dyn PlacedView,
    dbu_per_um: u32,
    spec: (f64, &str, &str),
    pin_note: bool,
    notes: &mut Vec<Diagnostic>,
) -> Result<Capacity, Diagnostic> {
    let base = usable_base(env, design, dbu_per_um, spec, pin_note, notes)?;
    let mut made = Vec::new();
    let r = usable_at(&base, view, &mut made);
    // The notes come out in the order they were made, before an error if there is one.
    for n in made {
        env.emit(n.clone());
        notes.push(n);
    }
    r
}

/// The part of [`usable_capacity`] that does not depend on the placement: the layers and the
/// blockers, for a caller that asks for the capacity of many placements ([`usable_at`]). Emits
/// the notes as they are produced and appends a copy of each to `notes`.
///
/// # Errors
/// The errors of the die, the grid, the layers and the capacity.
pub fn usable_base(
    env: &mut Env,
    design: &Design,
    dbu_per_um: u32,
    (tile_um, min, max): (f64, &str, &str),
    pin_note: bool,
    notes: &mut Vec<Diagnostic>,
) -> Result<sc_grid::usable::UsableBase, Diagnostic> {
    let knobs = RouteEstimateKnobs::from_values(&env.knobs)?;
    let reserve = reserve_params(&knobs);
    let p = UsableParams {
        tile_um,
        min_layer: min,
        max_layer: max,
        coarsen: knobs.coarsen,
        reserve: &reserve,
        pin_note,
    };
    let mut made = Vec::new();
    let r = sc_grid::usable::usable_base(design, dbu_per_um, &p, &env.job, &mut |i| {
        made.push(item_note(i));
    });
    for n in made {
        env.emit(n.clone());
        notes.push(n);
    }
    r.map_err(usable_error)
}

/// The capacity of the placement `view` on a base ([`usable_base`]). The notes of the reserve
/// are appended to `notes`, not emitted.
///
/// # Errors
/// `RTE0035`, `RTE0036` and the errors of the pin count.
pub fn usable_at(
    base: &sc_grid::usable::UsableBase,
    view: &dyn PlacedView,
    notes: &mut Vec<Diagnostic>,
) -> Result<Capacity, Diagnostic> {
    base.at(view, &mut |i| notes.push(item_note(i)))
        .map_err(usable_error)
}

/// What the router of a step is built on.
pub struct RouterSpec<'a> {
    /// The side of a tile in microns before merging.
    pub tile_um: f64,
    /// The degree up to which a net gets the Prim-Dijkstra tree (`timing.pd_degree`).
    pub pd_degree: usize,
    /// The weight of the radius in that tree (`timing.pd_alpha`).
    pub pd_alpha: f64,
    /// The negotiation knobs of `route.global`, else the defaults, which an estimate never
    /// reads.
    pub full: Option<(RouteGlobalKnobs, RouteMazeKnobs)>,
    /// The design the layers belong to.
    pub design: &'a Design,
}

/// The provider `pattern` over `cap`: the resource model, the grid, the costs and the trees of
/// the step. Emits `RTE0033` when a layer has no resistance.
///
/// # Errors
/// The errors of the grid and the trees.
pub fn pattern_provider(
    env: &mut Env,
    cap: Capacity,
    dbu: u32,
    spec: &RouterSpec<'_>,
    notes: &mut Vec<Diagnostic>,
) -> Result<(PatternEstimator, ResourceModel, Vec<RoutingLayer>), Diagnostic> {
    let knobs = RouteEstimateKnobs::from_values(&env.knobs)?;
    let mut made = Vec::new();
    let r = pattern_provider_with(&knobs, cap, dbu, spec, &mut made);
    for n in made {
        env.emit(n.clone());
        notes.push(n);
    }
    r
}

/// [`pattern_provider`] with the knobs given, which emits nothing: the notes it makes are
/// appended to `notes`, for a caller that builds the provider again and reports once.
///
/// # Errors
/// The errors of the grid and the trees.
pub fn pattern_provider_with(
    knobs: &RouteEstimateKnobs,
    cap: Capacity,
    dbu: u32,
    spec: &RouterSpec<'_>,
    notes: &mut Vec<Diagnostic>,
) -> Result<(PatternEstimator, ResourceModel, Vec<RoutingLayer>), Diagnostic> {
    let Capacity { layers, cap, .. } = cap;
    let Some(libs) = spec.design.libs.clone() else {
        return Err(Diagnostic::new(
            sc_grid::codes::NOT_A_ROUTING_LAYER,
            "no library is loaded, so there are no routing layers",
        ));
    };
    // The pins: on the lowest routing layer of the library, as an index into the layers of the
    // estimate (below 0 when it is under `min_layer`).
    let all = libs.layers();
    let routing: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].kind == craft_db::library::model::LayerKind::Routing)
        .collect();
    let first = layers[0].id.index();
    let below = routing.iter().take_while(|&&i| i < first).count();
    let pin_layer = -i32::try_from(below).unwrap_or(i32::MAX);
    let res = ResourceModel::new(cap);
    // The router plans on the edge capacity of the model: one capacity, one use function.
    let grid = RouteGrid::from_model(&res)?;
    let via_dbu = via_cost_dbu(knobs.via_gcells, spec.tile_um, knobs.coarsen, dbu);
    let (extra, no_r) = layer_extra(all, &layers, knobs.layer_r_weight);
    if !no_r.is_empty() {
        let n = Diagnostic::new(
            LAYER_NO_R,
            format!(
                "the routing layers {} have no resistance, so wire costs the same on every layer",
                no_r.join(", ")
            ),
        );
        notes.push(n);
    }
    let base =
        LogisticCost::new(knobs.congestion_weight, knobs.slope, via_dbu).with_layer_extra(extra);
    let (gk, mk) = spec.full.clone().unwrap_or_default();
    let negotiation =
        Negotiation::from_knobs(&gk, &mk, base.clone(), via_dbu, row_units(&layers, dbu));
    let est = PatternEstimator::pattern(RouterParts {
        grid,
        cost: Box::new(base),
        topology: Box::new(global_topology(
            spec.full
                .as_ref()
                .map_or("maze", |(g, _)| g.engine.as_str()),
            spec.pd_degree,
            spec.pd_alpha,
        )?),
        assign: Box::new(PatternDp),
        pin_layer,
        z: knobs.z,
        window: crate::router::WINDOW,
        schedule: crate::router::Schedule::from_knob(&knobs.schedule),
        negotiation,
    });
    Ok((est, res, layers))
}

/// What the estimate covers: the grid and the layers of the step, and the trees. The provider is
/// `pattern`.
#[derive(Clone, Debug, PartialEq)]
pub struct PatternScope {
    /// The side of a tile in microns before merging.
    pub tile_um: f64,
    /// The lowest routing layer, by name.
    pub min_layer: String,
    /// The highest routing layer, by name.
    pub max_layer: String,
    /// `timing.pd_degree`.
    pub pd_degree: usize,
    /// `timing.pd_alpha`.
    pub pd_alpha: f64,
}

/// What the host keeps beside the provider: what the output of a step reads.
pub struct PatternExtra<X> {
    /// The routing layers of the step.
    pub layers: Vec<RoutingLayer>,
    /// Database units per micron.
    pub dbu: u32,
    /// What the source factory kept of the placement (the model).
    pub placement: X,
}

/// The host of the provider `pattern` over the placement a source factory reads.
pub struct PatternHost<S: SourceFactory>(PhantomData<fn() -> S>);

impl<S: SourceFactory> Host for PatternHost<S> {
    type Estimator = PatternEstimator;
    type Scope = PatternScope;
    type Extra = PatternExtra<S::Extra>;
    const NAME: &'static str = "route_estimate";

    fn rebuild_on(d: &Dirty) -> bool {
        // The capacity reads the obstructions of the instances and the pins of the reserve
        // (the placement) and the metal of the special wiring (the nets).
        d.all_placement
            || !(d.moved.is_empty()
                && d.footprint.is_empty()
                && d.added.is_empty()
                && d.removed.is_empty()
                && d.nets.is_empty())
    }

    fn open(
        scope: &PatternScope,
        db: &craft_db::Db,
        env: &mut Env,
        _: &KnobValues,
    ) -> Result<Hosting<PatternEstimator, Self::Extra>, Diagnostic> {
        let snap = db.snapshot();
        let mut notes = Vec::new();
        let opened = S::open(&snap, &env.job)?;
        for n in opened.notes {
            env.emit(n.clone());
            notes.push(n);
        }
        let cap = {
            let view = opened.source.view(db, &env.job)?;
            usable_capacity(
                env,
                &snap.design,
                &*view,
                opened.dbu_per_um,
                (scope.tile_um, &scope.min_layer, &scope.max_layer),
                true,
                &mut notes,
            )?
        };
        let spec = RouterSpec {
            tile_um: scope.tile_um,
            pd_degree: scope.pd_degree,
            pd_alpha: scope.pd_alpha,
            full: None,
            design: &snap.design,
        };
        let (est, res, layers) = pattern_provider(env, cap, opened.dbu_per_um, &spec, &mut notes)?;
        // Before the first estimate: a provider that cannot give what the step reads is refused.
        check_estimator(&est.meta())?;
        Ok(Hosting {
            estimator: est,
            res,
            source: opened.source,
            extra: PatternExtra {
                layers,
                dbu: opened.dbu_per_um,
                placement: opened.extra,
            },
            notes,
        })
    }
}
#[cfg(test)]
mod tests {
    use craft_core::geom::Point;
    use craft_core::id::LayerId;
    use craft_db::library::model::{Layer, LayerKind};
    use sc_grid::capacity::TrackLayer;
    use sc_grid::layers::RoutingLayer;

    use super::{check_estimator, layer_extra, via_cost_dbu};

    #[test]
    fn route_estimate_refuses_a_summed_map_and_a_sign_off_cost() {
        use sc_grid::congestion::{CostClass, EstimatorMeta, LayerDetail, UpdateKind};
        let meta = |layers, cost| EstimatorMeta {
            id: "stub",
            layers,
            update: UpdateKind::Rebuild,
            cost,
            phase: "congestion.estimate.pattern",
        };
        assert!(check_estimator(&meta(LayerDetail::PerLayer, CostClass::InLoop)).is_ok());
        let e = check_estimator(&meta(LayerDetail::Summed, CostClass::InLoop)).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0048");
        assert_eq!(
            e.message,
            "the estimator `stub` gives Summed demand at cost InLoop and `route.estimate` needs PerLayer demand at cost PerStep or below"
        );
        let e = check_estimator(&meta(LayerDetail::PerLayer, CostClass::SignOff)).unwrap_err();
        assert!(e.message.contains("at cost SignOff"), "{}", e.message);
    }

    fn layer(name: &str, r: Option<f64>) -> Layer {
        Layer {
            masks: None,
            name: name.to_owned(),
            kind: LayerKind::Routing,
            direction: None,
            pitch: Point { x: 1, y: 1 },
            offset: Point { x: 0, y: 0 },
            width: 1,
            r_kohm_per_um: r,
            c_ff_per_um: None,
            via_r_kohm: None,
        }
    }

    fn routing(all: &[Layer]) -> Vec<RoutingLayer> {
        all.iter()
            .enumerate()
            .map(|(k, l)| RoutingLayer {
                id: LayerId::new(u32::try_from(k).unwrap_or(0)),
                name: l.name.clone(),
                tracks: TrackLayer {
                    horizontal: k % 2 == 0,
                    patterns: Vec::new(),
                    bloat: 0,
                },
                from_pitch: false,
            })
            .collect()
    }

    #[test]
    fn the_term_of_a_layer_follows_its_resistance() {
        let all = [
            layer("a", Some(0.8)),
            layer("b", Some(0.2)),
            layer("c", Some(0.05)),
        ];
        // 0.5 * R / 0.8 in 1/256.
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.5),
            (vec![128, 32, 8], Vec::new())
        );
        // Weight 0 is off, with no note.
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.0),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_layer_without_a_resistance_turns_the_term_off_and_is_named() {
        let all = [
            layer("a", Some(0.8)),
            layer("b", None),
            layer("c", Some(0.0)),
        ];
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.5),
            (Vec::new(), vec!["`b`".to_owned(), "`c`".to_owned()])
        );
    }

    #[test]
    fn the_via_cost_scales_with_the_grid() {
        assert_eq!(via_cost_dbu(0.435, 6.9, 1, 1000), 3002);
        assert_eq!(via_cost_dbu(0.435, 0.57, 1, 1000), 248);
        // Coarsening doubles the side.
        assert_eq!(via_cost_dbu(0.435, 6.9, 2, 1000), 6003);
        assert_eq!(via_cost_dbu(0.0, 6.9, 1, 1000), 0);
    }
}
