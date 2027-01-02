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
//! The notes of the layers and the reserve come from the first placement that is measured, not
//! from the start: `take_notes` hands them over once the passes are done.
//!
//! Memory: the fine capacity (`4 L T` bytes), a copy of it with the edge capacity per update
//! (`8 L T`), the nominal capacity (`8 T`) and the router (see `sc-route`).

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_db::Snapshot;
use craft_kernel::{Env, Job};
use sc_grid::TileGrid;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_grid::congestion::{
    CongestionEstimator as _, DemandView, DirtySet, EstimatorMeta, PlacedView,
};
use sc_grid::resource::ResourceModel;
use sc_grid::usable::UsableBase;
use sc_place::{PlaceModel, Provision};
use sc_route::PatternEstimator;
use sc_route::host::{RouterSpec, pattern_provider_with, usable_at};
use sc_route::knobs::RouteEstimateKnobs;
use sc_timing::TimingKnobs;

/// What does not change between the placements.
struct Fixed {
    snap: Snapshot,
    base: UsableBase,
    nominal: Vec<i64>,
    knobs: RouteEstimateKnobs,
    tile_um: f64,
    pd: (usize, f64),
    dbu: u32,
    grid: TileGrid,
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
        let mut cap = usable_at(&self.base, view, notes)?;
        // The blockage of a tile is read on the capacity before the reserve.
        let unreserved = std::mem::take(&mut cap.unreserved);
        let spec = RouterSpec {
            tile_um: self.tile_um,
            pd_degree: self.pd.0,
            pd_alpha: self.pd.1,
            full: None,
            design: &self.snap.design,
        };
        let (est, res, layers) = pattern_provider_with(&self.knobs, cap, self.dbu, &spec, notes)?;
        let res = res
            .with_nominal(self.nominal.clone())?
            .with_unreserved(unreserved)?;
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
    /// The build of the last update; `None` until the first placement is measured.
    now: Option<Built>,
    /// The notes of the build of the first update.
    notes: Vec<Diagnostic>,
    first: bool,
}

impl PatternProvision {
    /// The provision over the blockers `base` with tiles of `tile_um` microns. Nothing is built
    /// until the first placement is measured.
    ///
    /// # Errors
    /// The errors of the knobs and the nominal capacity.
    pub(super) fn new(
        env: &Env,
        snap: &Snapshot,
        model: &PlaceModel,
        base: UsableBase,
        tile_um: f64,
    ) -> Result<Self, Diagnostic> {
        let knobs = RouteEstimateKnobs::from_values(&env.knobs)?;
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let nominal = base.nominal()?;
        let grid = base.grid();
        let fixed = Fixed {
            snap: snap.clone(),
            base,
            nominal,
            knobs,
            tile_um,
            pd: {
                let pd = sc_timing::wire::pd_knobs(&tk);
                (pd.pd_degree, pd.pd_alpha)
            },
            dbu: model.dbu_per_um,
            grid,
        };
        Ok(PatternProvision {
            fixed,
            now: None,
            notes: Vec::new(),
            first: true,
        })
    }

    /// The notes of the layers and the reserve, as the first measured placement built them; empty
    /// after the first call and before a placement is measured.
    pub(super) fn take_notes(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.notes)
    }

    fn built(&self) -> &Built {
        match &self.now {
            Some(b) => b,
            None => unreachable!("the passes measure a placement before they read its map"),
        }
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
        PatternEstimator::pattern_meta()
    }

    fn grid(&self) -> &TileGrid {
        &self.fixed.grid
    }

    fn update(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        let mut notes = Vec::new();
        let mut now = self.fixed.build(view, &mut notes)?;
        now.est.update(view, DirtySet::All, &now.res, job)?;
        if self.first {
            self.first = false;
            self.notes = notes;
        }
        self.now = Some(now);
        Ok(())
    }

    fn res(&self) -> &ResourceModel {
        &self.built().res
    }

    fn demand(&self) -> &dyn DemandView {
        self.built().est.demand()
    }

    fn widths(&self) -> &[i64] {
        &self.built().widths
    }

    fn usable_dbu(&self) -> f64 {
        self.built().usable
    }
}
