//! The congestion map of the routability passes of `place.global`: the provider `pattern` of
//! `route.estimate` on the usable capacity of the router, per layer, built again for every
//! placement it is asked about.
//!
//! The capacity depends on the placement: the pins of the cells are static demand on the layer
//! above the pin layer. The blockers do not, so they are built once ([`UsableBase`]); each
//! update counts the pins of the placement into a copy of the fine capacity, merges and
//! reserves it, and builds the router over that edge capacity. The router starts empty, so an
//! update is a fresh estimate of every net, at any thread count.
//!
//! Memory: the fine capacity (`4 L T` bytes), a copy of it with the edge capacity per update
//! (`8 L T`), the nominal capacity (`8 T`) and the router (see `sc-route`).

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_db::Snapshot;
use sc_grid::TileGrid;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::congestion::{
    CongestionEstimator as _, DemandView, DirtySet, EstimatorMeta, PlacedView,
};
use sc_grid::resource::ResourceModel;
use sc_grid::usable::UsableBase;
use sc_kernel::{Env, Job};
use sc_place::{PlaceModel, Provision};
use sc_route::PatternEstimator;
use sc_route::host::{RouterSpec, pattern_provider_with, usable_at};
use sc_route::knobs::RouteEstimateKnobs;
use sc_timing::TimingKnobs;

use crate::route::estimate::model_view;

/// What does not change between the placements.
struct Fixed {
    snap: Snapshot,
    base: UsableBase,
    nominal: Vec<i64>,
    knobs: RouteEstimateKnobs,
    tile_um: f64,
    pd: (usize, f64),
    dbu: u32,
}

/// What one placement builds: the provider, the model it plans on, the wire width of each layer
/// and the usable capacity in DBU.
struct Built {
    est: PatternEstimator,
    res: ResourceModel,
    widths: Vec<i64>,
    usable: f64,
}

impl Fixed {
    fn build(
        &self,
        view: &dyn PlacedView,
        notes: &mut Vec<Diagnostic>,
    ) -> Result<Built, Diagnostic> {
        let cap = usable_at(&self.base, view, notes)?;
        let spec = RouterSpec {
            tile_um: self.tile_um,
            pd_degree: self.pd.0,
            pd_alpha: self.pd.1,
            full: None,
            design: &self.snap.design,
        };
        let (est, res, layers) = pattern_provider_with(&self.knobs, cap, self.dbu, &spec, notes)?;
        let res = res.with_nominal(self.nominal.clone())?;
        let libs = self.snap.design.libs.clone();
        let widths = layers
            .iter()
            .map(|l| {
                libs.as_ref()
                    .map_or(1, |s| i64::from(s.layers()[l.id.index()].width))
            })
            .collect();
        let usable = res.edge().map_or(0.0, |e| {
            let sum: i128 = (0..e.layers().len()).map(|l| e.free_total(l)).sum();
            #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
            let v = sum as f64;
            v / f64::from(1_u32 << TRACK_FRAC_BITS)
        });
        Ok(Built {
            est,
            res,
            widths,
            usable,
        })
    }
}

/// The provider `pattern` over the usable capacity, rebuilt for each placement.
pub(super) struct PatternProvision {
    fixed: Fixed,
    now: Built,
}

impl PatternProvision {
    /// The provision over the blockers `base` with tiles of `tile_um` microns, with the capacity
    /// of the placement of `model` as the first one. Emits the notes of the reserve, once.
    ///
    /// # Errors
    /// The errors of the knobs, the capacity and the router.
    pub(super) fn new(
        env: &mut Env,
        snap: &Snapshot,
        model: &PlaceModel,
        base: UsableBase,
        tile_um: f64,
    ) -> Result<Self, Diagnostic> {
        let knobs = RouteEstimateKnobs::from_values(&env.knobs)?;
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let nominal = base.nominal()?;
        let fixed = Fixed {
            snap: snap.clone(),
            base,
            nominal,
            knobs,
            tile_um,
            pd: (
                usize::try_from(tk.pd_degree).unwrap_or(usize::MAX),
                tk.pd_alpha,
            ),
            dbu: model.dbu_per_um,
        };
        let mut notes = Vec::new();
        let now = fixed.build(&model_view(model), &mut notes)?;
        for n in notes {
            env.emit(n);
        }
        Ok(PatternProvision { fixed, now })
    }

    /// The usable capacity of the placement `view`, for a reader of the result.
    ///
    /// # Errors
    /// The errors of the reserve.
    pub(super) fn capacity_at(
        &self,
        view: &dyn PlacedView,
    ) -> Result<sc_grid::capacity::CapacityMap, Diagnostic> {
        Ok(usable_at(&self.fixed.base, view, &mut Vec::new())?.cap)
    }
}

impl Provision for PatternProvision {
    fn meta(&self) -> EstimatorMeta {
        self.now.est.meta()
    }

    fn grid(&self) -> &TileGrid {
        self.now.res.grid()
    }

    fn update(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        // The notes of the layers and the reserve were emitted with the first capacity.
        let mut now = self.fixed.build(view, &mut Vec::new())?;
        now.est.update(view, DirtySet::All, &now.res, job)?;
        self.now = now;
        Ok(())
    }

    fn res(&self) -> &ResourceModel {
        &self.now.res
    }

    fn demand(&self) -> &dyn DemandView {
        self.now.est.demand()
    }

    fn widths(&self) -> &[i64] {
        &self.now.widths
    }

    fn usable_dbu(&self) -> f64 {
        self.now.usable
    }
}
