//! The buffered-net model of a command (`timing.buffered`): characterised once per command,
//! before the timer is built, through the stage calculation of the timer's delay mode.
//!
//! The characterisation always builds its own wire context from the unit RC of the `wire.*`
//! knobs, whatever `timing.wire` says: with `timing.wire = none` (synthesis) there is no timer
//! wire context, and a chain without wire RC would be meaningless. The fingerprint of the model
//! covers that unit RC, so a change of `wire.*` gives a new model and drops every cached entry.
//!
//! Serial and edit-sized: a few thousand stage estimates for a list of about ten cells, in list
//! order (`sc_buffer::buffered`, "characterise").

use std::sync::Arc;

use crate::knobs::OptBufferKnobs;
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_buffer::BufferCell;
use sc_buffer::buffered::{
    Branch, BufKnobs, BufferedModel, Characterised, Depth, SlewRule, Variant,
};
use sc_core::geom::Point;
use sc_db::LibSet;
use sc_kernel::Env;
use sc_synth::{DontUse, MapKnobs};
use sc_timing::delay::gain::{gain_model, reference_buffer};
use sc_timing::delay::{DelayMode, PackedLib};
use sc_timing::stage::{StageCalc, StageWire, pin_offset};
use sc_timing::{BufWireKind, Buffered, TimingKnobs, WireKnobs};

use crate::codes::BUFFERED_CELL_DROPPED;

/// The model when `timing.buffered` is on, with its notes: `None` when it is off.
///
/// # Errors
/// What the buffer list (`opt.buffers`, `synth.dont_use`) reports; `TIM0403`, `TIM0408` or
/// another wire knob error from the unit RC; what the stage model reports.
pub fn of_knobs(
    env: &Env,
    libs: &LibSet,
    tk: &TimingKnobs,
    wk: &WireKnobs,
) -> Result<Option<(Buffered, Vec<Diagnostic>)>, Diagnostic> {
    Ok(of_knobs_spacing(env, libs, tk, wk)?.map(|(b, n, _)| (b, n)))
}

/// The model, its notes, and the optimal spacing of the best cell in um with its steady slew in
/// ps (the units of the bins of the `buffered-model` harness; `None` when no cell has a chain).
pub type Characterised3 = (Buffered, Vec<Diagnostic>, Option<(f64, f64)>);

/// As [`of_knobs`], with the spacing and the steady slew.
///
/// # Errors
/// As [`of_knobs`].
pub fn of_knobs_spacing(
    env: &Env,
    libs: &LibSet,
    tk: &TimingKnobs,
    wk: &WireKnobs,
) -> Result<Option<Characterised3>, Diagnostic> {
    if tk.buffered != "on" {
        return Ok(None);
    }
    let ok = crate::OptKnobs::from_values(&env.knobs)?;
    let bk = OptBufferKnobs::from_values(&env.knobs)?;
    let gain = if ok.fanout_gain > 0.0 {
        ok.fanout_gain
    } else {
        MapKnobs::from_values(&env.knobs)?.gain
    };
    let dont_use = DontUse::from_knobs(&env.knobs).map_err(|d| first(&d))?;
    let ids = crate::usable_buffers(libs, &ok.buffers, &dont_use).map_err(|d| first(&d))?;
    Ok(Some(characterise(env, libs, &ids, tk, wk, &bk, gain)?))
}

fn first(ds: &[Diagnostic]) -> Diagnostic {
    let found = ds
        .iter()
        .find(|d| d.severity() == sc_api::diag::Severity::Error)
        .or_else(|| ds.first())
        .cloned();
    found.unwrap_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::INVARIANT,
            "the buffer list failed without a diagnostic",
        )
    })
}

/// The model of the cells `ids`, characterised on a stage calculation of its own.
fn characterise(
    env: &Env,
    libs: &LibSet,
    ids: &[sc_core::id::LibCellId],
    tk: &TimingKnobs,
    wk: &WireKnobs,
    bk: &OptBufferKnobs,
    gain: f64,
) -> Result<Characterised3, Diagnostic> {
    let mode = DelayMode::from_knob(&tk.delay_calc).ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::INVARIANT,
            format!("unknown delay mode `{}`", tk.delay_calc),
        )
    })?;
    let (mut lib, _) = PackedLib::build_with_job(libs, &env.job)?;
    if mode == DelayMode::Gain {
        let (buffer, _) = reference_buffer(libs, "")?;
        lib.set_family_caps(libs);
        lib.gain = Some(gain_model(libs, &lib, tk.gain_target, buffer));
    }
    // No wire density term: this context has no placement, so the rows of the model give the
    // flat rate to a net timed through them (`sc_timing::para::density`).
    let ctx = sc_timing::para::wire_ctx(libs, tk, wk)?;
    let calc = StageCalc::new(&lib, Some(&ctx), StageWire::Signal, mode)?;
    let (cells, mut notes) = buffer_cells(libs, ids, &lib, &calc);
    let knobs = BufKnobs {
        share: bk.limit_share,
        gain,
        dbu_per_um: ctx.dbu_per_um,
        variant: variant_of(&tk.buffered_variant),
        branch: if tk.buffered_branch == "isolate" {
            Branch::Isolate
        } else {
            Branch::Free
        },
        slew: if tk.buffered_slew == "limit" {
            SlewRule::Limit
        } else {
            SlewRule::Steady
        },
        depth: if tk.buffered_depth == "continuous" {
            Depth::Continuous
        } else {
            Depth::Ceil
        },
        steiner: ctx.knobs,
        curve_terms: usize::try_from(bk.curve_terms).unwrap_or(usize::MAX),
    };
    let model = Characterised::build(&[&calc], &cells, &knobs)?;
    // The optimal spacing of the best cell of the signal group in um and its steady slew in ps.
    #[allow(clippy::cast_precision_loss, reason = "a spacing in database units")]
    let spacing_um = model.tail(0).and_then(|c| model.chain(0, c)).map(|c| {
        (
            c.x_dbu as f64 / ctx.dbu_per_um,
            c.slew_ps[0].max(c.slew_ps[1]),
        )
    });
    notes.extend(model.dropped().iter().map(|d| {
        Diagnostic::new(
            BUFFERED_CELL_DROPPED,
            format!(
                "`{}` is left out of the buffered-net model: {:?}",
                libs.master(d.cell).name,
                d.why
            ),
        )
    }));
    Ok((
        Buffered {
            model: Arc::new(model) as Arc<dyn BufferedModel>,
            wire: if tk.buffered_wire == "bound" {
                BufWireKind::Bound
            } else {
                BufWireKind::Tree
            },
        },
        notes,
        spacing_um,
    ))
}

fn variant_of(v: &str) -> Variant {
    match v {
        "chain_gain" => Variant::ChainGain,
        "all" => Variant::All,
        "cluster_tree" => Variant::ClusterTree,
        _ => Variant::ChainBranch,
    }
}

/// The record of each cell of `ids` the stage calculation sees as a buffer, with the Liberty
/// limits of its pins (the limits of a net, SDC included, are the stage `buffer`'s; the harness reports
/// where the two disagree). A cell without a buffer arc or an area is left out, with a note.
#[must_use]
pub fn buffer_cells(
    libs: &LibSet,
    ids: &[sc_core::id::LibCellId],
    lib: &PackedLib,
    calc: &StageCalc<'_>,
) -> (Vec<BufferCell>, Vec<Diagnostic>) {
    let mut out = Vec::with_capacity(ids.len());
    let mut notes = Vec::new();
    for &c in ids {
        let m = libs.master(c);
        let (Some(t), Some(area)) = (calc.buffer_timing(c), m.area_um2) else {
            notes.push(Diagnostic::new(
                BUFFERED_CELL_DROPPED,
                format!(
                    "`{}` is left out of the buffered-net model: it has no buffer arc or no area",
                    m.name
                ),
            ));
            continue;
        };
        let pins = lib.pins_of(c);
        let value = |x: Option<f64>| x.unwrap_or(f64::INFINITY);
        let (i, o) = (
            &pins[usize::from(t.in_pin)].limits,
            &pins[usize::from(t.out_pin)].limits,
        );
        out.push(BufferCell {
            cell: c,
            name: m.name.clone(),
            area_um2: area,
            in_cap_ff: t.in_cap_ff,
            in_fanout: t.in_fanout_load.unwrap_or(1.0),
            in_max_trans: value(i.max_transition.map(|l| l.value)),
            out_max_cap: value(o.max_cap.map(|l| l.value)),
            out_max_fanout: value(o.max_fanout.map(|l| l.value)),
            out_max_trans: value(o.max_transition.map(|l| l.value)),
            in_off: offset(m, t.in_pin),
            out_off: offset(m, t.out_pin),
            width_sites: 0,
        });
    }
    (out, notes)
}

fn offset(m: &sc_db::library::Master, pin: u16) -> Point {
    pin_offset(m, usize::from(pin))
}
