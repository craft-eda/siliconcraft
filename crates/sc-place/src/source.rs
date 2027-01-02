//! The placement model as the source of a congestion analysis: [`ModelSource`] opens the model
//! of a snapshot, [`ModelPlacement`] is the source of `sc_grid::CongestionAnalysis`.
//!
//! The source reads the pins of the model as they are at the epoch it was opened at; at another
//! epoch it builds the model again for the view. The nets of an instance come from the pin
//! tables of the model: one array of the net of each pin slot, built on first use (one serial
//! pass over the pins, only for a sync that asks which nets a moved instance has).
//!
//! Memory: the model is shared (`Arc`), the array of nets per slot is 4 bytes per pin.

use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::{Epoch, InstId, NetId, PinId};
use craft_db::{Db, Snapshot};
use craft_kernel::Job;
use sc_grid::congestion::{PlacedView, Point2};
use sc_grid::{Opened, PlacementSource, SourceFactory};

use crate::model::PlaceModel;
use crate::rudy::ModelView;

const NONE: u32 = u32::MAX;

/// The placed nets of a shared model.
#[derive(Clone, Debug)]
pub struct SharedView(pub Arc<PlaceModel>);

impl SharedView {
    fn view(&self) -> ModelView<'_> {
        ModelView::new(&self.0, &self.0.objs.at, &self.0.objs.orient)
    }
}

impl PlacedView for SharedView {
    fn net_count(&self) -> usize {
        self.0.net_count()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        self.view().pins(net, out);
    }

    fn pins_doubled(&self, net: usize, out: &mut Vec<Point2>) {
        self.view().pins_doubled(net, out);
    }

    fn access_pins(&self, net: usize, cell_pin: &dyn Fn(PinId) -> bool, out: &mut Vec<Point>) {
        self.view().access_pins(net, cell_pin, out);
    }

    fn instance_places(&self, out: &mut Vec<(InstId, Point, Orient)>) -> bool {
        self.view().instance_places(out)
    }
}

/// The source of a model at the epoch it was built at.
pub struct ModelPlacement {
    model: Arc<PlaceModel>,
    epoch: Epoch,
    /// The net of each pin slot, `NONE` for a slot on no net.
    net_of_slot: OnceLock<Vec<u32>>,
}

impl ModelPlacement {
    /// The source of `model`, built from the snapshot at `epoch`.
    #[must_use]
    pub fn new(model: Arc<PlaceModel>, epoch: Epoch) -> ModelPlacement {
        ModelPlacement {
            model,
            epoch,
            net_of_slot: OnceLock::new(),
        }
    }

    fn nets_of_slots(&self) -> &[u32] {
        self.net_of_slot.get_or_init(|| {
            let m = &self.model;
            let mut out = vec![NONE; m.pin_c2.len()];
            for net in 0..m.nets.rows() {
                for p in m.nets.row(net) {
                    out[p.slot as usize] = u32::try_from(net).unwrap_or(NONE);
                }
            }
            out
        })
    }
}

impl PlacementSource for ModelPlacement {
    fn view<'a>(&'a self, db: &'a Db, job: &Job) -> Result<Box<dyn PlacedView + 'a>, Diagnostic> {
        let snap = db.snapshot();
        if snap.epoch == self.epoch {
            return Ok(Box::new(SharedView(Arc::clone(&self.model))));
        }
        let (model, _) = PlaceModel::build(&snap, job)?;
        Ok(Box::new(SharedView(Arc::new(model))))
    }

    fn net_index(&self, net: NetId) -> Option<u32> {
        // Row `n` of the model is net `n`; a net with an empty row (dead, joined into another or
        // with no placed pin) is one whose change the rows do not name.
        let n = net.index();
        (n < self.model.nets.rows() && !self.model.nets.row(n).is_empty())
            .then(|| u32::try_from(n).ok())
            .flatten()
    }

    fn inst_nets(&self, _: &Db, inst: InstId, out: &mut Vec<u32>) -> bool {
        let Some(obj) = self.model.obj_of(inst) else {
            return false;
        };
        let by_slot = self.nets_of_slots();
        for &slot in self.model.obj_pins.row(obj) {
            let n = by_slot[slot as usize];
            if n != NONE {
                out.push(n);
            }
        }
        true
    }
}

/// The factory of [`ModelPlacement`]: the model of a snapshot, kept shared as the extra.
pub struct ModelSource;

impl SourceFactory for ModelSource {
    type Extra = Arc<PlaceModel>;

    fn open(snap: &Snapshot, job: &Job) -> Result<Opened<Arc<PlaceModel>>, Diagnostic> {
        let (model, notes) = PlaceModel::build(snap, job)?;
        let dbu_per_um = model.dbu_per_um;
        let model = Arc::new(model);
        Ok(Opened {
            source: Box::new(ModelPlacement::new(Arc::clone(&model), snap.epoch)),
            extra: model,
            notes,
            dbu_per_um,
        })
    }
}
