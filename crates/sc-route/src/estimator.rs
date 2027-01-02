//! The providers `pattern` and `global` of the congestion estimator interface of `sc-grid`:
//! thin adapters over [`PatternRouter`], in [`Mode::Estimate`] and [`Mode::Full`].
//!
//! The engine keeps its API ([`GlobalRouter::reroute`]); an adapter maps `DirtySet` and the
//! resource model onto it and hands the demand map out as a [`DemandView`]. Nothing is cached
//! beyond the router's own state, which is the incremental state of the provider.
//!
//! `pattern` is [`UpdateKind::ExactIncremental`]: the state after any sequence of updates equals
//! a fresh estimate of the final placement, at any thread count (the replay of the rip-up pass
//! in [`crate::router`]). `global` is the estimate followed by rip-up and reroute from empty
//! history and empty maze routes, so its state after an update equals a fresh run as well; it
//! is [`CostClass::SignOff`], not for a placement loop.
//!
//! Memory: the router's (see [`crate::router`]); the adapters add nothing. A transient layer
//! of the demand costs `8 * tiles` bytes when a consumer reads it with
//! [`DemandView::slice`].

use craft_api::diag::Diagnostic;
use std::sync::Arc;

use craft_kernel::Job;
use sc_grid::congestion::{
    Changed, CongestionEstimator, CostClass, DemandView, DirtySet, ESTIMATE_PHASES, EstimatorMeta,
    LayerDetail, PlacedView, UpdateKind,
};
use sc_grid::resource::ResourceModel;

use crate::codes::{ESTIMATOR_MODEL, ESTIMATOR_NET_COUNT};
use crate::router::{GlobalRouter, Mode, PatternRouter, RouterParts, State};

/// The provider `pattern`: the routing estimate, pattern routes with layer assignment.
pub struct PatternEstimator {
    router: PatternRouter,
    mode: Mode,
    id: &'static str,
    cost: CostClass,
    phase: &'static str,
    routed: bool,
}

impl PatternEstimator {
    /// The provider `pattern` over a router that has routed nothing.
    #[must_use]
    pub fn pattern(p: RouterParts) -> PatternEstimator {
        PatternEstimator {
            router: PatternRouter::new(p),
            mode: Mode::Estimate,
            id: "pattern",
            cost: CostClass::InLoop,
            phase: ESTIMATE_PHASES[1],
            routed: false,
        }
    }

    /// What the provider `pattern` is, without building one.
    #[must_use]
    pub fn pattern_meta() -> EstimatorMeta {
        EstimatorMeta {
            id: "pattern",
            layers: LayerDetail::PerLayer,
            update: UpdateKind::ExactIncremental,
            cost: CostClass::InLoop,
            phase: ESTIMATE_PHASES[1],
        }
    }

    /// The provider `global`: the estimate and then rip-up and reroute by maze.
    #[must_use]
    pub fn global(p: RouterParts) -> PatternEstimator {
        PatternEstimator {
            router: PatternRouter::new(p),
            mode: Mode::Full,
            id: "global",
            cost: CostClass::SignOff,
            phase: ESTIMATE_PHASES[2],
            routed: false,
        }
    }

    /// The router, for the figures only the engine gives (totals, routes, report).
    #[must_use]
    pub fn router(&self) -> &PatternRouter {
        &self.router
    }

    /// The router, for the engine calls the trait does not have (`route_with`).
    pub fn router_mut(&mut self) -> &mut PatternRouter {
        &mut self.router
    }

    /// The model must be the one the router plans on: the same grid, the same layers and the
    /// same edge capacity (a pointer test first, else equality of the maps).
    fn check(&self, res: &ResourceModel) -> Result<(), Diagnostic> {
        let g = self.router.grid();
        let Some(edge) = res.edge() else {
            return Err(Diagnostic::new(
                ESTIMATOR_MODEL,
                format!(
                    "the estimator `{}` routes {} layers and the resource model has none",
                    self.id,
                    g.layers()
                ),
            ));
        };
        let layers = edge.layers().len();
        if res.grid() != g.tiles() || layers != g.layers() {
            return Err(Diagnostic::new(
                ESTIMATOR_MODEL,
                format!(
                    "the estimator `{}` routes {} layers on {} by {} tiles and the resource model has {layers} layers on {} by {} tiles",
                    self.id,
                    g.layers(),
                    g.tiles().nx(),
                    g.tiles().ny(),
                    res.grid().nx(),
                    res.grid().ny()
                ),
            ));
        }
        if !Arc::ptr_eq(edge, g.cap_shared()) && **edge != **g.cap_shared() {
            return Err(Diagnostic::new(
                ESTIMATOR_MODEL,
                format!(
                    "the estimator `{}` plans on another capacity than the resource model (the same {layers} layers on {} by {} tiles, with other free tracks: another reserve or other blockers)",
                    self.id,
                    g.tiles().nx(),
                    g.tiles().ny()
                ),
            ));
        }
        Ok(())
    }
}

impl CongestionEstimator for PatternEstimator {
    fn meta(&self) -> EstimatorMeta {
        EstimatorMeta {
            id: self.id,
            layers: LayerDetail::PerLayer,
            update: UpdateKind::ExactIncremental,
            cost: self.cost,
            phase: self.phase,
        }
    }

    fn update(
        &mut self,
        view: &dyn PlacedView,
        dirty: DirtySet<'_>,
        res: &ResourceModel,
        job: &Job,
    ) -> Result<Changed, Diagnostic> {
        self.check(res)?;
        if let DirtySet::Nets(_) = dirty
            && self.routed
            && view.net_count() != self.router.net_count()
        {
            return Err(Diagnostic::new(
                ESTIMATOR_NET_COUNT,
                format!(
                    "the estimator `{}` has {} nets and the view has {}; update with every net dirty",
                    self.id,
                    self.router.net_count(),
                    view.net_count()
                ),
            ));
        }
        let nets = match dirty {
            DirtySet::All => {
                // A fresh estimate: every net, and for `global` the negotiation after it.
                self.router.seed(view, job, self.mode == Mode::Full)?;
                if self.mode == Mode::Full {
                    self.router
                        .negotiate(job, &craft_api::live::Live::none(), &mut |_, _| {})?;
                }
                (0..u32::try_from(self.router.net_count()).unwrap_or(u32::MAX)).collect()
            }
            DirtySet::Nets(n) => self.router.reroute(view, n, self.mode, job)?,
        };
        self.routed = true;
        Ok(Changed { nets })
    }

    fn demand(&self) -> &dyn DemandView {
        self.router.demand()
    }

    fn state_digest(&self) -> [u8; 32] {
        digest(&self.router.state())
    }
}

/// The digest of a router state: every array in field order, little endian, each with its
/// length.
fn digest(s: &State) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    let len = |h: &mut blake3::Hasher, n: usize| {
        h.update(&(n as u64).to_le_bytes());
    };
    for v in [&s.d1, &s.cur, &s.ripped] {
        len(&mut h, v.len());
        for x in v {
            h.update(&x.to_le_bytes());
        }
    }
    for v in [&s.first, &s.second] {
        len(&mut h, v.len());
        for r in v {
            h.update(&[r.kind, r.layers[0], r.layers[1], r.layers[2]]);
            h.update(&r.bend.to_le_bytes());
        }
    }
    let (nets, runs, vias) = &s.maze;
    len(&mut h, nets.len());
    for n in nets {
        h.update(&n.to_le_bytes());
    }
    len(&mut h, runs.len());
    for r in runs {
        h.update(&[r.layer]);
        h.update(&r.line.to_le_bytes());
        h.update(&r.lo.to_le_bytes());
        h.update(&r.hi.to_le_bytes());
    }
    len(&mut h, vias.len());
    for v in vias {
        h.update(&[v.layer]);
        h.update(&v.x.to_le_bytes());
        h.update(&v.y.to_le_bytes());
    }
    *h.finalize().as_bytes()
}
