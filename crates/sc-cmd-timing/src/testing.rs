//! The stage estimates of `opt.repair_timing` for the agreement tests: the stage of each cell on
//! the worst path of an endpoint is read from the timer exactly as a round reads it, and every
//! candidate the estimates give is returned (a round keeps only the best one).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_buffer::Sizes;
use sc_core::id::{LibCellId, NetId, PinId};
use sc_db::Db;
use sc_opt::setup::{Candidate, Dirs, Env, Stage, candidates};
use sc_timing::stage::StageWire;
use sc_timing::types::El;
use sc_timing::{Scenario, Timer};

use sc_opt::buffers::{buffer_list, cells_of, sites_of};
use sc_opt::engine::read::{Read, Reader, StageCells, edges, pins};
use sc_opt::swap::best_swap;

/// What a read of the stages asks for.
#[derive(Clone, Debug)]
pub struct Opts {
    /// Whether a sequential driver is read (`opt.repair_timing` with `size_sequential`).
    pub sequential: bool,
    /// The buffers a split may use.
    pub buffers: Vec<LibCellId>,
    /// The share of the design-rule limits a candidate may use.
    pub limit_share: f64,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            sequential: false,
            buffers: Vec::new(),
            limit_share: 1.0,
        }
    }
}

/// The pins of a pin swap.
#[derive(Clone, Copy, Debug)]
pub struct SwapPins {
    /// The path pin and its net.
    pub a: (PinId, NetId),
    /// The pin it trades with and its net.
    pub b: (PinId, NetId),
}

/// One stage of the path with its candidates.
#[derive(Clone, Debug)]
pub struct Proposal {
    /// The stage as the estimates read it.
    pub stage: Stage,
    /// Every resize and split with a positive estimated gain, best first.
    pub candidates: Vec<Candidate>,
    /// The pin of each load of the net, parallel to `stage.sinks` (what a split moves).
    pub sink_pins: Vec<Option<PinId>>,
    /// The best swap of the path pin and its pins.
    pub swap: Option<(Candidate, SwapPins)>,
}

/// The area of one core site in um^2.
fn site_um2(libs: &sc_db::LibSet) -> Option<f64> {
    let dbu = f64::from(libs.dbu_per_micron());
    libs.sites()
        .iter()
        .filter(|s| s.class == sc_db::library::SiteClass::Core)
        .map(|s| f64::from(s.size.x) * f64::from(s.size.y) / (dbu * dbu))
        .filter(|a| a.is_finite() && *a > 0.0)
        .min_by(f64::total_cmp)
}

/// The stages of the worst late path of endpoint `endpoint` of `timer`, which is up to date with
/// the committed design of `db`, with their candidates and swaps.
///
/// # Errors
/// What the timer or the stage model reports.
pub fn proposals(
    timer: &mut Timer,
    db: &Db,
    endpoint: usize,
    o: &Opts,
) -> Result<Vec<Proposal>, Diagnostic> {
    let snap = db.snapshot();
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let at = sc_db::DesignPlacement::of(db.id(), &snap);
    let guard = timer.timing_ready(Scenario(0))?;
    let tr = guard.ready();
    let paths = tr.worst_paths(&[endpoint], El::Late)?;
    let Some(path) = paths[0].as_ref() else {
        return Ok(Vec::new());
    };
    let drc = tr.drc()?;
    let ix = drc.drc_index();
    let rd = Reader {
        tr,
        drc,
        ix: &ix,
        design,
        libs,
        at: &at,
        fallback: None,
        sequential: o.sequential,
    };
    let (pv, pe) = (pins(path), edges(path));
    let inputs = drc.driver_inputs();
    let model = tr
        .timer()
        .stage_calc(Scenario(0), StageWire::of(!tr.has_wire_model()))?
        .with_inputs(&inputs);
    let sizes = Sizes::new(libs, |_| false);
    let Some(site) = site_um2(libs) else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the library set has no core site",
        ));
    };
    let (bufs, _) = buffer_list(tr.timer(), libs, &o.buffers);
    let widths: Vec<u32> = bufs
        .iter()
        .map(|b| sites_of(libs, b.cell).unwrap_or(1))
        .collect();
    let dirs = Dirs::new();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, rq) in rd.requests(&pv).into_iter().enumerate() {
        if !seen.insert(pv[rq.output].0) {
            continue;
        }
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        let Read::Stage(b) = rd.stage(id, path, &pv, &pe, rq) else {
            continue;
        };
        let (stage, extra) = *b;
        let cells = StageCells {
            rd: &rd,
            extra: &extra,
        };
        let blist = if bufs.is_empty() {
            Vec::new()
        } else {
            cells_of(&drc, &extra.nl.generic, &bufs, &widths, None)
        };
        let env = Env {
            model: &model,
            sizes: &sizes,
            cells: &cells,
            buffers: &blist,
            limit_share: o.limit_share,
            split_margin_ps: 0.0,
            site_um2: site,
        };
        let cands = candidates(&stage, &env, &dirs)?;
        let pin_swap = best_swap(&env, libs, &stage, &extra)?.map(|(c, p)| {
            (
                c,
                SwapPins {
                    a: (p.pin_a, p.net_a),
                    b: (p.pin_b, p.net_b),
                },
            )
        });
        out.push(Proposal {
            stage,
            candidates: cands,
            sink_pins: extra.sink_pins,
            swap: pin_swap,
        });
    }
    Ok(out)
}
