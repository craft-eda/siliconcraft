//! The mask data of the LEF files: the mask numbers of shapes against the mask count of their
//! layers, `FIXEDMASK` and the layer mask shift statements (LEF/DEF 6.0 p14, p23, p49, p108;
//! LEF/DEF 5.8 of November 2024, Layer Mask Shift Rule). A shape without `MASK` stays without
//! a mask: it is never taken as mask 1.

use craft_api::diag::Location;
use craft_core::id::LayerId;
use craft_db::library::{
    KeepOutMask, Layer, LayerMaskShift, Library, RoutingTableKind, ShiftClass, ViaDef,
};
use craft_format::Span;
use craft_lef::{Lef, Macro};

use crate::codes::{LB0013, LB0170, LB0171, LB0172};
use crate::ctx::Ctx;

/// Gives `LB0170` when `mask` is above the mask count of `layer`.
pub(crate) fn check(mask: Option<u32>, layer: &Layer, owner: &str, at: Location, ctx: &mut Ctx) {
    let count = layer.mask_count();
    if let Some(m) = mask.filter(|&m| m > count) {
        ctx.emit(
            LB0170,
            format!(
                "{owner}: mask {m} on layer {}, which has {count} mask(s)",
                layer.name
            ),
            Some(at),
        );
    }
}

/// Gives `LB0172` for a fixed via with masks on some of its cuts only (LEF/DEF 6.0 p88).
pub(crate) fn via_cuts(via: &ViaDef, at: Location, ctx: &mut Ctx) {
    let cuts = || via.shapes.iter().filter(|s| s.layer == via.cut);
    if cuts().any(|s| s.mask.is_some()) && cuts().any(|s| s.mask.is_none()) {
        ctx.emit(
            LB0172,
            format!(
                "via {}: some cuts have a `MASK` and some have none",
                via.name
            ),
            Some(at),
        );
    }
}

/// Checks the mask numbers that the rules of the technology LEF name. `tech` and the rules of
/// `library` list the layers in the same order.
pub(crate) fn rules(library: &Library, tech: &Lef, file: &str, ctx: &mut Ctx) {
    for ((layer, rules), src) in library
        .layers
        .iter()
        .zip(&library.route.layers)
        .zip(&tech.layers)
    {
        let owner = |rule: &str| format!("layer {} {rule}", layer.name);
        for k in &rules.eol_keepout {
            if let Some(KeepOutMask::Number { mask, .. }) = k.mask {
                let owner = owner("LEF58_EOLKEEPOUT");
                check(Some(mask), layer, &owner, src.span.loc(file), ctx);
            }
        }
        for t in &rules.routing_spacing_tables {
            if let RoutingTableKind::TwoWidths { mask, .. } = t.kind {
                let owner = owner("LEF58_SPACINGTABLE");
                check(mask, layer, &owner, src.span.loc(file), ctx);
            }
        }
    }
}

/// `FIXEDMASK` of any of the files.
pub(crate) fn fixed_mask(tech: &Lef, lefs: &[(&str, &Lef)]) -> bool {
    tech.fixed_mask || lefs.iter().any(|(_, l)| l.fixed_mask)
}

/// The layer named `name`, or `LB0013`.
pub(crate) fn layer_id(
    name: &str,
    layers: &[Layer],
    owner: &str,
    at: Location,
    ctx: &mut Ctx,
) -> Option<LayerId> {
    let found = layers.iter().position(|l| l.name == name);
    if found.is_none() {
        ctx.emit(LB0013, format!("{owner}: unknown layer `{name}`"), Some(at));
    }
    found.and_then(|i| u32::try_from(i).ok()).map(LayerId::new)
}

/// The library layer mask shift statements of the technology LEF and the cell LEF files, each
/// once.
pub(crate) fn library_shifts(
    tech: (&str, &Lef),
    lefs: &[(&str, &Lef)],
    layers: &[Layer],
    ctx: &mut Ctx,
) -> Vec<LayerMaskShift> {
    let mut out: Vec<LayerMaskShift> = Vec::new();
    for &(file, lef) in std::iter::once(&tech).chain(lefs) {
        for s in &lef.mask_shift {
            let at = s.span.loc(file);
            let shift = LayerMaskShift {
                layers: s
                    .layers
                    .iter()
                    .filter_map(|n| layer_id(n, layers, "LAYERMASKSHIFT", at.clone(), ctx))
                    .collect(),
                macro_classes: s
                    .macro_classes
                    .iter()
                    .filter_map(|c| shift_class(c))
                    .collect(),
            };
            if !out.contains(&shift) {
                out.push(shift);
            }
        }
    }
    out
}

/// A `MACROCLASS` word; the reader takes no other one.
fn shift_class(word: &str) -> Option<ShiftClass> {
    match word {
        "RING" => Some(ShiftClass::Ring),
        "BLOCK" => Some(ShiftClass::Block),
        "PAD" => Some(ShiftClass::Pad),
        "CORE" => Some(ShiftClass::Core),
        "ENDCAP" => Some(ShiftClass::EndCap),
        _ => None,
    }
}

/// The class of a macro as `MACROCLASS` names it; a macro without `CLASS` is a core cell.
fn class_of(m: &Macro) -> Option<ShiftClass> {
    let word = m
        .class
        .as_deref()
        .and_then(|c| c.split_whitespace().next())
        .unwrap_or("CORE");
    shift_class(&word.to_ascii_uppercase())
}

/// Gives `LB0171` for each pin or obstruction shape without a mask, on a layer with several
/// masks, of a macro with `FIXEDMASK` (its own or that of the library). A shape on a layer
/// where the macro may shift masks is exempt, and so is an obstruction with its own
/// `SPACING` (LEF/DEF 6.0 p14).
pub(crate) fn unmasked(
    lefs: &[(&str, &Lef)],
    fixed: bool,
    shifts: &[LayerMaskShift],
    layers: &[Layer],
    ctx: &mut Ctx,
) {
    for &(file, lef) in lefs {
        for m in lef.macros.iter().filter(|m| fixed || m.fixed_mask) {
            let class = class_of(m);
            // True when a shape without a mask on `name` breaks the rule.
            let needs_mask = |name: &str| {
                let Some(i) = layers.iter().position(|l| l.name == name) else {
                    return false;
                };
                if layers[i].mask_count() < 2 || m.mask_shift.iter().any(|s| s.value == name) {
                    return false;
                }
                !shifts.iter().any(|s| {
                    (s.macro_classes.is_empty()
                        || class.is_some_and(|c| s.macro_classes.contains(&c)))
                        && s.layers.iter().any(|l| l.index() == i)
                })
            };
            let pins = m.pins.iter().flat_map(|p| {
                let rects = p.shapes.iter().map(|s| (&s.layer, s.mask, s.span));
                rects.chain(p.polygons.iter().map(|s| (&s.layer, s.mask, s.span)))
            });
            let obs = m.obs.iter().filter(|s| s.spacing.is_none());
            let obs_polygons = m.obs_polygons.iter().filter(|s| s.spacing.is_none());
            let shapes = pins
                .chain(obs.map(|s| (&s.layer, s.mask, s.span)))
                .chain(obs_polygons.map(|s| (&s.layer, s.mask, s.span)));
            let bare: Vec<(&String, Span)> = shapes
                .filter(|(layer, mask, _)| mask.is_none() && needs_mask(layer))
                .map(|(layer, _, span)| (layer, span))
                .collect();
            for (layer, span) in bare {
                ctx.fold(
                    LB0171,
                    "unmasked",
                    &format!(
                        "macro {} has FIXEDMASK and a shape without `MASK` on layer {layer}, \
                         which has several masks",
                        m.name
                    ),
                    Some(span.loc(file)),
                );
            }
        }
    }
}
