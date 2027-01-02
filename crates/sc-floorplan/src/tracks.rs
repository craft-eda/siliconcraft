//! Routing tracks of a floorplan: the track rules of a step, checked and in DBU, and the track
//! patterns they make over a die.
//!
//! A rule names a routing layer and gives an offset and a pitch per axis in microns, as the
//! reference floorplanner's `make_tracks <layer> -x_offset -x_pitch -y_offset -y_pitch`
//! (`OpenROAD` `ifp` at commit `6556255d`). The rules of a step are the platform's list (kit
//! data), or, when the step is given none, the default rule of every routing layer: its LEF pitch
//! and offset, as `make_tracks` without arguments (note `FLP0045`). The tracks of a rule are
//! `craft_db::tracks::make_tracks`, the one copy of the reference rule.
//!
//! Several rules may name one layer (the ASAP7 platform gives its `M2` seven): each adds its
//! patterns. The patterns are grouped by layer in the order of the first rule of each layer,
//! the vertical ones (`X`) before the horizontal ones (`Y`), each in rule order, and a pattern
//! equal to one already made for the layer and direction is made once (our convention: the
//! reference adds it again, the same tracks twice).
//!
//! On a layer with several masks a rule may give the mask of its first track; [`masks`] chooses
//! it from the cell pins where it does not.
//!
//! Work: a few rules per layer, each O(1), so planning is serial and does not grow with the
//! design. Memory: one pattern (12 bytes plus layer and direction) per rule and axis.

use std::num::NonZeroU8;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Rect};
use craft_core::id::{LayerId, TrackId};
use craft_core::units::DbuPerMicron;
use craft_db::library::{Layer, LayerKind};
use craft_db::tracks::{Made, TrackMask, TrackPattern, TrackRule, make_tracks};
use craft_db::{Design, LibSet, TrackDir};

use crate::codes;

pub mod masks;

/// A track rule of a step, in microns.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackRuleUm {
    /// The routing layer.
    pub layer: String,
    /// The offset of the first vertical track from the die's left edge, 0 or more (0 is one
    /// pitch).
    pub x_offset_um: f64,
    /// The distance between vertical tracks, above 0.
    pub x_pitch_um: f64,
    /// The offset of the first horizontal track from the die's bottom edge, 0 or more (0 is
    /// one pitch).
    pub y_offset_um: f64,
    /// The distance between horizontal tracks, above 0.
    pub y_pitch_um: f64,
    /// The mask of the first vertical track (DEF `MASK`), on a layer with several masks;
    /// `None` leaves the choice to [`masks`].
    pub x_mask: Option<u32>,
    /// Every vertical track has `x_mask` (DEF `SAMEMASK`) instead of cycling through the masks.
    pub x_same_mask: bool,
    /// As `x_mask`, for the horizontal tracks.
    pub y_mask: Option<u32>,
    /// As `x_same_mask`, for the horizontal tracks.
    pub y_same_mask: bool,
}

/// The mask data that a rule gives its vertical and its horizontal tracks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuleMasks {
    /// The vertical (`X`) tracks.
    pub x: Option<TrackMask>,
    /// The horizontal (`Y`) tracks.
    pub y: Option<TrackMask>,
}

/// The rules of a step in DBU, each with the width of its layer, and the note of the default.
#[derive(Clone, Debug)]
pub struct Rules {
    /// The rules in the order given (the default: library order).
    pub rules: Vec<(TrackRule, Dbu, RuleMasks)>,
    /// `FLP0045` when the rules are the default; `FLP0048` for a routing layer the default
    /// leaves out (no LEF pitch).
    pub notes: Vec<Diagnostic>,
}

/// One track pattern of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlannedTracks {
    /// The layer.
    pub layer: LayerId,
    /// `X` for vertical tracks, `Y` for horizontal ones.
    pub dir: TrackDir,
    /// The pattern.
    pub pattern: TrackPattern,
}

/// The routing layer `name` of the library set (`FLP0046`).
fn routing_layer<'a>(
    layers: &'a [Layer],
    name: &str,
    k: usize,
) -> Result<(LayerId, &'a Layer), Diagnostic> {
    layers
        .iter()
        .enumerate()
        .find(|(_, l)| l.kind == LayerKind::Routing && l.name == name)
        .and_then(|(i, l)| Some((LayerId::new(u32::try_from(i).ok()?), l)))
        .ok_or_else(|| {
            let routing: Vec<&str> = layers
                .iter()
                .filter(|l| l.kind == LayerKind::Routing)
                .map(|l| l.name.as_str())
                .collect();
            Diagnostic::new(
                codes::TRACK_LAYER,
                format!(
                    "tracks[{k}] names {name}, which is not a routing layer of the library set; routing layers: {}",
                    routing.join(", ")
                ),
            )
        })
}

/// The value of a rule out of range (`FLP0047`), naming where it comes from.
fn bad(layer: &str, name: &str, value: &str, from: &str, want: &str) -> Diagnostic {
    Diagnostic::new(
        codes::BAD_TRACK_RULE,
        format!("the track rule of {layer} ({from}) has {name} = {value}; it must be {want}"),
    )
}

/// Checks a rule's values once in DBU.
fn check(rule: &TrackRule, layer: &str, from: &str, dbu: u32) -> Result<(), Diagnostic> {
    if let Some(b) = rule.bad_value() {
        let want = if b.name.ends_with("offset") {
            "0 or more"
        } else {
            "above 0"
        };
        #[allow(clippy::cast_precision_loss, reason = "a DBU value shown in microns")]
        let um = f64::from(b.value) / f64::from(dbu.max(1));
        return Err(bad(layer, b.name, &format!("{um} um"), from, want));
    }
    Ok(())
}

/// The mask data of one axis of a rule (`FLP0174`).
fn track_mask(
    l: &Layer,
    from: &str,
    axis: &str,
    mask: Option<u32>,
    same: bool,
) -> Result<Option<TrackMask>, Diagnostic> {
    let bad = |what: String| {
        Diagnostic::new(
            codes::BAD_TRACK_MASK,
            format!("the track rule of {} ({from}) {what}", l.name),
        )
    };
    let Some(mask) = mask else {
        return if same {
            Err(bad(format!("has {axis}_same_mask without {axis}_mask")))
        } else {
            Ok(None)
        };
    };
    let first = u8::try_from(mask)
        .ok()
        .filter(|&m| u32::from(m) <= l.mask_count())
        .and_then(NonZeroU8::new)
        .ok_or_else(|| {
            bad(format!(
                "has {axis}_mask = {mask}; the layer has {} mask(s)",
                l.mask_count()
            ))
        })?;
    Ok(Some(TrackMask { first, same }))
}

/// The default rule of every routing layer, from its LEF pitch and offset, and the layers that
/// have none because a LEF value is out of range, each with the `FLP0047` of that value.
fn defaults(libs: &LibSet) -> (Rules, Vec<(String, Diagnostic)>) {
    let layers = libs.layers();
    let dbu = libs.dbu_per_micron();
    let mut refused = Vec::new();
    let mut rules = Vec::new();
    let mut listed = Vec::new();
    let mut notes = Vec::new();
    for (i, l) in layers.iter().enumerate() {
        if l.kind != LayerKind::Routing {
            continue;
        }
        let Ok(id) = u32::try_from(i).map(LayerId::new) else {
            continue;
        };
        if l.pitch.x == 0 || l.pitch.y == 0 {
            notes.push(Diagnostic::new(
                codes::NO_LAYER_TRACKS,
                format!(
                    "routing layer {} has the LEF pitch {} by {} DBU, so the default rule makes no tracks on it",
                    l.name, l.pitch.x, l.pitch.y
                ),
            ));
            continue;
        }
        let rule = TrackRule::of_layer(id, l);
        if let Err(e) = check(
            &rule,
            &l.name,
            "the LEF pitch and offset; give `tracks`",
            dbu,
        ) {
            refused.push((l.name.clone(), e));
            continue;
        }
        listed.push(format!(
            "{} x {}/{} y {}/{}",
            l.name, rule.x_offset, rule.x_pitch, rule.y_offset, rule.y_pitch
        ));
        rules.push((rule, l.width, RuleMasks::default()));
    }
    notes.insert(
        0,
        Diagnostic::new(
            codes::DEFAULT_TRACKS,
            format!(
                "tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: {}",
                listed.join(", ")
            ),
        ),
    );
    (Rules { rules, notes }, refused)
}

/// The default rules for the file of a trial placement, which takes no rules: a layer whose LEF
/// pitch or offset is out of range is left out with the warning `FLP0173`.
#[must_use]
pub fn trial_rules(libs: &LibSet) -> Rules {
    let (mut out, refused) = defaults(libs);
    out.notes.extend(refused.into_iter().map(|(layer, e)| {
        Diagnostic::new(
            codes::TRIAL_NO_TRACKS,
            format!(
                "the trial placement file has no tracks on {layer}: {}",
                e.message
            ),
        )
    }));
    out
}

/// The rules of a step: `given` checked and in DBU, or the default of every routing layer.
///
/// # Errors
/// `FLP0047` for an empty list, a value that is not finite, not a whole number of DBU, past
/// the coordinate range, a negative offset or a pitch of 0 or less (also of a LEF pitch and
/// offset the default takes); `FLP0046` for a name that is not a routing layer.
pub fn rules(libs: &LibSet, given: Option<&[TrackRuleUm]>) -> Result<Rules, Diagnostic> {
    let layers = libs.layers();
    let dbu = libs.dbu_per_micron();
    let Some(given) = given else {
        let (out, refused) = defaults(libs);
        return match refused.into_iter().next() {
            Some((_, e)) => Err(e),
            None => Ok(out),
        };
    };
    if given.is_empty() {
        return Err(Diagnostic::new(
            codes::BAD_TRACK_RULE,
            "tracks is empty; it must hold at least one rule, or be left out for the LEF pitch and offset of every routing layer",
        ));
    }
    let unit = DbuPerMicron::new(dbu).map_err(|_| {
        Diagnostic::new(
            codes::BAD_TRACK_RULE,
            "the library set has 0 DBU per micron; track rules cannot be converted",
        )
    })?;
    let mut rules = Vec::with_capacity(given.len());
    for (k, r) in given.iter().enumerate() {
        let (id, l) = routing_layer(layers, &r.layer, k)?;
        let from = format!("tracks[{k}]");
        let conv = |name: &str, um: f64| -> Result<Dbu, Diagnostic> {
            if !um.is_finite() {
                return Err(bad(
                    &r.layer,
                    name,
                    &um.to_string(),
                    &from,
                    "a finite number",
                ));
            }
            unit.to_dbu(um).map_err(|_| {
                bad(
                    &r.layer,
                    name,
                    &format!("{um} um"),
                    &from,
                    &format!("a whole number of DBU ({dbu} per micron) in the coordinate range"),
                )
            })
        };
        let rule = TrackRule {
            layer: id,
            x_offset: conv("x_offset_um", r.x_offset_um)?,
            x_pitch: conv("x_pitch_um", r.x_pitch_um)?,
            y_offset: conv("y_offset_um", r.y_offset_um)?,
            y_pitch: conv("y_pitch_um", r.y_pitch_um)?,
        };
        check(&rule, &r.layer, &from, dbu)?;
        let masks = RuleMasks {
            x: track_mask(l, &from, "x", r.x_mask, r.x_same_mask)?,
            y: track_mask(l, &from, "y", r.y_mask, r.y_same_mask)?,
        };
        rules.push((rule, l.width, masks));
    }
    Ok(Rules {
        rules,
        notes: Vec::new(),
    })
}

/// The default rules of the pin layers of `pins` that are routing layers, for a trial plan: no
/// note, and a rule whose LEF values are out of range is left out (its layer then has no tracks,
/// `PIN0007` of `sc_pins`).
#[must_use]
pub fn pin_layer_defaults(libs: &LibSet, pins: &sc_pins::PinRequest) -> Rules {
    let layers = libs.layers();
    let rules = pins
        .vertical
        .iter()
        .chain(&pins.horizontal)
        .filter_map(|name| {
            let (i, l) = layers
                .iter()
                .enumerate()
                .find(|(_, l)| l.kind == LayerKind::Routing && &l.name == name)?;
            let rule = TrackRule::of_layer(LayerId::new(u32::try_from(i).ok()?), l);
            rule.bad_value()
                .is_none()
                .then_some((rule, l.width, RuleMasks::default()))
        })
        .collect();
    Rules {
        rules,
        notes: Vec::new(),
    }
}

/// The track patterns of `rules` over `die`, grouped as the module docs say, and a warning
/// `FLP0048` for each layer or axis a rule leaves without tracks.
#[must_use]
pub fn plan(
    libs: &LibSet,
    die: Rect,
    rules: &[(TrackRule, Dbu, RuleMasks)],
) -> (Vec<PlannedTracks>, Vec<Diagnostic>) {
    let name = |id: LayerId| {
        libs.layers()
            .get(id.index())
            .map_or("", |l| l.name.as_str())
            .to_owned()
    };
    let mut order: Vec<LayerId> = Vec::new();
    let mut x: Vec<(LayerId, TrackPattern)> = Vec::new();
    let mut y: Vec<(LayerId, TrackPattern)> = Vec::new();
    let mut notes = Vec::new();
    for (rule, width, masks) in rules {
        if !order.contains(&rule.layer) {
            order.push(rule.layer);
        }
        match make_tracks(die, rule, *width) {
            Made::Tracks { x: px, y: py } => {
                let axes = [("x", px, masks.x, &mut x), ("y", py, masks.y, &mut y)];
                for (axis, p, mask, list) in axes {
                    match p {
                        Some(p) => {
                            let p = TrackPattern { mask, ..p };
                            if !list.contains(&(rule.layer, p)) {
                                list.push((rule.layer, p));
                            }
                        }
                        None => notes.push(Diagnostic::new(
                            codes::NO_LAYER_TRACKS,
                            format!(
                                "the track rule of {} makes no {axis} tracks: the die leaves no room for a track whose half width stays inside",
                                name(rule.layer)
                            ),
                        )),
                    }
                }
            }
            Made::OffsetPastDie {
                name: n,
                offset,
                side,
            } => {
                notes.push(Diagnostic::new(
                    codes::NO_LAYER_TRACKS,
                    format!(
                        "the track rule of {} makes no tracks: {n} is {offset} DBU, past the die side of {side} DBU",
                        name(rule.layer)
                    ),
                ));
            }
            // `rules` checked every value.
            Made::Bad(_) => {}
        }
    }
    let mut out = Vec::with_capacity(x.len() + y.len());
    for &layer in &order {
        for (dir, list) in [(TrackDir::X, &x), (TrackDir::Y, &y)] {
            out.extend(
                list.iter()
                    .filter(|(l, _)| *l == layer)
                    .map(|&(layer, pattern)| PlannedTracks {
                        layer,
                        dir,
                        pattern,
                    }),
            );
        }
    }
    (out, notes)
}

/// The patterns of `layer` in direction `dir` of a plan, in plan order.
#[must_use]
pub fn of_layer(planned: &[PlannedTracks], layer: LayerId, dir: TrackDir) -> Vec<TrackPattern> {
    planned
        .iter()
        .filter(|t| t.layer == layer && t.dir == dir)
        .map(|t| t.pattern)
        .collect()
}

/// The change of `floorplan.tracks`: the patterns to delete and those to add.
#[derive(Clone, Debug)]
pub struct Replace {
    /// The live patterns of the layers of the rules, in table order.
    pub delete: Vec<TrackId>,
    /// The new patterns.
    pub add: Vec<PlannedTracks>,
    /// The notes and warnings of the rules and the plan.
    pub notes: Vec<Diagnostic>,
}

/// The tracks of `given` (or of the default rule) over the die of `d`, replacing every pattern
/// of the layers the rules name. One pass over the track table, which holds a few patterns
/// per layer.
///
/// # Errors
/// `FLP0009` without a library set, `FLP0049` without a die, the errors of [`rules`] and those
/// of [`masks::assign_all`].
pub fn replace(d: &Design, given: Option<&[TrackRuleUm]>) -> Result<Replace, Diagnostic> {
    let libs = d
        .libs
        .as_deref()
        .ok_or_else(|| Diagnostic::new(codes::NO_LIBRARY, "the design has no library set"))?;
    let die = d
        .die
        .filter(|r| r.hi.x > r.lo.x && r.hi.y > r.lo.y)
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_DIE,
                "the design has no die; tracks run over the die",
            )
        })?;
    let r = rules(libs, given)?;
    let (add, plan_notes) = plan(libs, die, &r.rules);
    let mut add = add;
    let rows = design_rows(d);
    let mask_note = masks::assign_all(libs, &rows, &mut add)?;
    let mut named: Vec<LayerId> = r.rules.iter().map(|(t, ..)| t.layer).collect();
    named.sort_unstable();
    named.dedup();
    let t = &d.tracks;
    let delete = (0..t.len())
        .map(TrackId::new)
        .filter(|&id| t.is_alive(id) && named.binary_search(t.layer.get(id.raw())).is_ok())
        .collect();
    let mut notes = r.notes;
    notes.extend(plan_notes);
    notes.extend(mask_note);
    Ok(Replace { delete, add, notes })
}

/// The live rows of a design, as the masks read them.
fn design_rows(d: &Design) -> Vec<masks::SiteRow<'_>> {
    let t = &d.rows;
    (0..t.len())
        .filter(|&i| *t.alive.get(i))
        .map(|i| masks::SiteRow {
            site: d.names.get(t.site.get(i).raw()),
            origin: *t.origin.get(i),
            orient: *t.orient.get(i),
            count: *t.count.get(i),
            step: *t.step.get(i),
        })
        .collect()
}

#[cfg(test)]
mod tests;

/// Adds the planned patterns to a transaction.
///
/// # Errors
/// The errors of `Txn::add_track`.
pub fn add_tracks(
    t: &mut craft_db::Txn<'_>,
    planned: &[PlannedTracks],
) -> Result<(), craft_db::DbError> {
    for p in planned {
        t.add_track_pattern(p.layer, p.dir, &p.pattern)?;
    }
    Ok(())
}
