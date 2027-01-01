//! Where the detailed router, the ECO and the antenna repair give masks: the routing layers
//! with several masks whose tracks all have one, and the masks of the lines there
//! ([`sc_route::masks`]).

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_core::id::LayerId;
use sc_core::mask::Mask;
use sc_db::library::{Direction, LayerKind};
use sc_db::tracks::{Tracks, tracks_of};
use sc_db::{Design, LibSet, TrackDir};
use sc_drc::{Class, Owner, Shape};
use sc_route::detailed::DetailedInput;
use sc_route::masks::{LayerMasks, WireMasks};

/// One layer with masks: its direction and its tracks across the wires, each with its mask.
pub(super) struct MaskedTracks {
    pub horizontal: bool,
    pub tracks: Vec<(i32, Mask)>,
}

/// The layers of the design whose wires get masks, by library index: the routing layers with
/// several masks whose tracks in the preferred direction all have one.
pub(super) fn masked_tracks(
    d: &Design,
    libs: &LibSet,
) -> Result<BTreeMap<u16, MaskedTracks>, Diagnostic> {
    let mut out = BTreeMap::new();
    let mut area = None;
    for (i, l) in libs.layers().iter().enumerate() {
        let n = l.mask_count();
        let (Ok(lib), Some(dir)) = (u16::try_from(i), l.direction) else {
            continue;
        };
        if l.kind != LayerKind::Routing || n <= 1 {
            continue;
        }
        let horizontal = matches!(dir, Direction::Horizontal);
        let across = if horizontal { TrackDir::Y } else { TrackDir::X };
        // A design without masked layers needs no die here.
        let die = match area {
            Some(a) => a,
            None => *area.insert(crate::place::maps::die(d)?),
        };
        let id = LayerId::new(u32::from(lib));
        let Tracks::Design(patterns) = tracks_of(d, id, l, across, die) else {
            // The default rule gives no mask.
            continue;
        };
        let mut tracks = Vec::new();
        for p in &patterns {
            for k in 0..p.count {
                let at = i64::from(p.start) + i64::from(k) * i64::from(p.step);
                tracks.push((i32::try_from(at).unwrap_or(i32::MAX), p.mask_of(k, n)));
            }
        }
        if !tracks.is_empty() && tracks.iter().all(|t| t.1.is_some()) {
            out.insert(lib, MaskedTracks { horizontal, tracks });
        }
    }
    Ok(out)
}

/// A warning per layer of the router that has several masks and gets none.
pub(super) fn unmasked_layers(
    libs: &LibSet,
    input: &DetailedInput,
    masked: &BTreeMap<u16, MaskedTracks>,
) -> Vec<Diagnostic> {
    let mut libs_of: Vec<u16> = input
        .layers
        .iter()
        .chain(&input.pin_layers)
        .map(|l| l.lib)
        .collect();
    libs_of.sort_unstable();
    libs_of.dedup();
    libs_of
        .into_iter()
        .filter(|l| !masked.contains_key(l))
        .filter_map(|l| libs.layers().get(usize::from(l)))
        .filter(|l| l.mask_count() > 1)
        .map(|l| {
            Diagnostic::new(
                sc_route::codes::LAYER_NOT_MASKED,
                format!(
                    "the routing layer `{}` has {} masks, but not all its tracks have one: the router gives its wires no mask there and reads its mask rules for every mask; give the tracks masks with `floorplan.tracks` or with `MASK` of `TRACKS` in the DEF",
                    l.name,
                    l.mask_count()
                ),
            )
        })
        .collect()
}

fn holds(r: Rect, p: Point) -> bool {
    r.lo.x <= p.x && p.x <= r.hi.x && r.lo.y <= p.y && p.y <= r.hi.y
}

/// The masks of the wires of `input`: the tracks of `masked` and the pin metal with a mask that
/// the access points of its nets lie on. `shapes` are the shapes of the design with their
/// masks. One serial pass over the shapes and one over the access points.
pub(super) fn wire_masks(
    input: &DetailedInput,
    shapes: &[Shape],
    masked: &BTreeMap<u16, MaskedTracks>,
) -> WireMasks {
    if masked.is_empty() {
        return WireMasks::default();
    }
    let mut pins: BTreeMap<(u32, u16), Vec<(Rect, Mask)>> = BTreeMap::new();
    for s in shapes {
        if let Owner::Net(n) = s.owner
            && s.class == Class::Fixed
            && s.mask.is_some()
            && masked.contains_key(&s.layer)
        {
            pins.entry((n, s.layer)).or_default().push((s.rect, s.mask));
        }
    }
    let mut landing: BTreeMap<u16, Vec<(i32, Mask)>> = BTreeMap::new();
    let mut under: BTreeMap<u16, Vec<PointMask>> = BTreeMap::new();
    for n in &input.nets {
        for (k, first) in n.terminals.iter().enumerate() {
            let alts = n.alts.get(k).into_iter().flatten();
            for t in std::iter::once(first).chain(alts) {
                // The layer of the pin metal the point is on.
                let (lib, below) = match t.via {
                    None => (input.layers[usize::from(t.layer)].lib, false),
                    Some(v) => {
                        let lib = input.vias[v as usize].bottom;
                        (lib, input.layers.iter().all(|l| l.lib != lib))
                    }
                };
                let (Some(m), Some(shapes)) = (masked.get(&lib), pins.get(&(n.id, lib))) else {
                    continue;
                };
                for &(r, mask) in shapes {
                    if !holds(r, t.at) {
                        continue;
                    }
                    if below {
                        under.entry(lib).or_default().push(((t.at.x, t.at.y), mask));
                    } else {
                        let across = if m.horizontal { t.at.y } else { t.at.x };
                        landing.entry(lib).or_default().push((across, mask));
                    }
                }
            }
        }
    }
    of_tracks(masked, |lib| {
        (
            landing.remove(&lib).unwrap_or_default(),
            under.remove(&lib).unwrap_or_default(),
        )
    })
}

/// The mask of the pin metal at a point.
type PointMask = ((i32, i32), Mask);

/// The pin metal of one layer: by position across the wires, and by point below the range.
type PinMasks = (Vec<(i32, Mask)>, Vec<PointMask>);

/// The masks of the tracks of `masked` with the pin metal that `pins` gives for each layer.
pub(super) fn of_tracks(
    masked: &BTreeMap<u16, MaskedTracks>,
    mut pins: impl FnMut(u16) -> PinMasks,
) -> WireMasks {
    WireMasks::new(
        masked
            .iter()
            .map(|(&lib, m)| {
                let (landing, under) = pins(lib);
                LayerMasks::new(lib, m.horizontal, m.tracks.clone(), landing, under)
            })
            .collect(),
    )
}

/// Takes the masks off the shapes of the layers that get none.
pub(super) fn clear_unread(shapes: &mut [Shape], masked: &BTreeMap<u16, MaskedTracks>) {
    sc_kernel::for_chunks_mut(shapes, 1 << 16, |_, chunk| {
        for s in chunk {
            if !masked.contains_key(&s.layer) {
                s.mask = None;
            }
        }
    });
}

/// The technology the router judges by: it reads masks on the layers of `masked`.
pub(super) fn router_tech(
    libs: &LibSet,
    masked: &BTreeMap<u16, MaskedTracks>,
) -> (sc_drc::Tech, Vec<Diagnostic>) {
    sc_drc::Tech::reading_masks(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
        &|i| u16::try_from(i).is_ok_and(|i| masked.contains_key(&i)),
    )
}
