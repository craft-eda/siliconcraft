//! The checkpoint sections of the route tables: the new segment columns, the vias, the design
//! via definitions with their rectangle pool, and the gcell grid.

use std::collections::HashSet;
use std::num::NonZeroU8;
use std::sync::Arc;

use sc_core::geom::{Point, Rect};
use sc_core::id::{LayerId, NameId, NetId, ViaDefId};
use sc_core::mask::ViaMask;
use sc_core::names::NameLookup;

use super::{
    RawSection, bad, col, flag, le, load, mapped, orient_code, orient_from_code, owned, point,
    table_len, track_dir_code, track_dir_from_code,
};
use crate::checkpoint::error::CheckpointError;
use crate::checkpoint::format::ElemKind;
use crate::checkpoint::reader::Reader;
use crate::column::Column;
use crate::design::Design;
use crate::library::Shape;
use crate::route_tables::{
    GcellGridTable, ViaDef, ViaDefParams, ViaDefTable, ViaRef, ViaTable, check_gcell, check_seg,
    check_via_def, codes,
};
use crate::tables::{NO_LAYER, SegTable};

/// The value of `segs.ext_a` and `segs.ext_b` for no extension (the DEF default).
pub(crate) const NO_EXT: i32 = i32::MIN;

/// The value of `via_defs.pattern` for no pattern.
const NO_PATTERN: u32 = u32::MAX;

/// The route sections of a design.
#[allow(clippy::too_many_lines, reason = "one line per section")]
pub(super) fn route_sections(d: &Design) -> Vec<RawSection<'_>> {
    use ElemKind::{I32, I32x2, U8, U32, U32x2};
    let (segs, vias, defs, grid) = (&d.segs, &d.vias, &d.via_defs, &d.gcell_grid);
    let alive = |c: &[bool]| mapped(c, |b| u8::from(*b));
    let ext = |c: &[Option<i32>]| mapped(c, |e| e.unwrap_or(NO_EXT));
    let pt = |p: Point| [p.x, p.y];
    let param = |name, f: fn(&ViaDefParams) -> [i32; 2]| {
        col(name, I32x2, &defs.params, move |c| mapped(c, f))
    };
    // The rectangles of all definitions, in definition order.
    let pool = |f: fn(&Shape) -> Vec<u8>| -> Vec<u8> {
        (0..defs.len())
            .flat_map(|i| defs.rects.get(i).iter().flat_map(f).collect::<Vec<u8>>())
            .collect()
    };
    vec![
        col("segs.ext_a", I32, &segs.ext_a, ext),
        col("segs.ext_b", I32, &segs.ext_b, ext),
        col("segs.form", U8, &segs.form, |c| {
            mapped(c, |f| codes::form(*f))
        }),
        col("segs.kind", U8, &segs.kind, |c| {
            mapped(c, |k| codes::kind(*k))
        }),
        col("segs.mask", U8, &segs.mask, |c| {
            mapped(c, |m| m.map_or(0, NonZeroU8::get))
        }),
        col("segs.shape", U8, &segs.shape, |c| {
            mapped(c, |s| codes::shape(*s))
        }),
        col("segs.status", U8, &segs.status, |c| {
            mapped(c, |s| codes::status(*s))
        }),
        col("vias.alive", U8, &vias.alive, alive),
        col("vias.at", I32x2, &vias.at, move |c| mapped(c, |p| pt(*p))),
        col("vias.def", U32, &vias.via, |c| {
            mapped(c, |v| match v {
                ViaRef::Lib(i) => *i,
                ViaRef::Design(d) => d.raw(),
            })
        }),
        col("vias.def_kind", U8, &vias.via, |c| {
            mapped(c, |v| u8::from(matches!(v, ViaRef::Design(_))))
        }),
        col("vias.kind", U8, &vias.kind, |c| {
            mapped(c, |k| codes::kind(*k))
        }),
        col("vias.mask", U32, &vias.mask, |c| mapped(c, |m| m.bits())),
        col("vias.net", U32, &vias.net, |c| mapped(c, |n| n.raw())),
        col("vias.orient", U8, &vias.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("vias.shape", U8, &vias.shape, |c| {
            mapped(c, |s| codes::shape(*s))
        }),
        col("vias.status", U8, &vias.status, |c| {
            mapped(c, |s| codes::status(*s))
        }),
        col("via_defs.alive", U8, &defs.alive, alive),
        col("via_defs.bottom", U32, &defs.bottom, |c| {
            mapped(c, |l| l.raw())
        }),
        col("via_defs.cut", U32, &defs.cut, |c| mapped(c, |l| l.raw())),
        param("via_defs.cut_size", |p| [p.cut_size.x, p.cut_size.y]),
        param("via_defs.cut_spacing", |p| {
            [p.cut_spacing.x, p.cut_spacing.y]
        }),
        param("via_defs.enc_bottom", |p| [p.enc_bottom.x, p.enc_bottom.y]),
        param("via_defs.enc_top", |p| [p.enc_top.x, p.enc_top.y]),
        col("via_defs.generated", U8, &defs.generated, alive),
        col("via_defs.name", U32, &defs.name, |c| mapped(c, |n| n.raw())),
        param("via_defs.offset_bottom", |p| {
            [p.offset_bottom.x, p.offset_bottom.y]
        }),
        param("via_defs.offset_top", |p| [p.offset_top.x, p.offset_top.y]),
        param("via_defs.origin", |p| [p.origin.x, p.origin.y]),
        col("via_defs.pattern", U32, &defs.params, |c| {
            mapped(c, |p| p.pattern.map_or(NO_PATTERN, NameId::raw))
        }),
        col("via_defs.rect_count", U32, &defs.rects, |c| {
            mapped(c, |r| u32::try_from(r.len()).unwrap_or(u32::MAX))
        }),
        col("via_defs.rowcol", U32x2, &defs.params, |c| {
            mapped(c, |p| [p.rows, p.cols])
        }),
        col("via_defs.rule", U32, &defs.params, |c| {
            mapped(c, |p| p.rule.raw())
        }),
        col("via_defs.top", U32, &defs.top, |c| mapped(c, |l| l.raw())),
        owned(
            "via_def_rects.hi",
            I32x2,
            pool(|s| le(&[[s.rect.hi.x, s.rect.hi.y]])),
        ),
        owned("via_def_rects.layer", U32, pool(|s| le(&[s.layer.raw()]))),
        owned(
            "via_def_rects.lo",
            I32x2,
            pool(|s| le(&[[s.rect.lo.x, s.rect.lo.y]])),
        ),
        owned(
            "via_def_rects.mask",
            U32,
            pool(|s| le(&[s.mask.unwrap_or(0)])),
        ),
        col("gcell_grid.alive", U8, &grid.alive, alive),
        col("gcell_grid.axis", U8, &grid.axis, |c| {
            mapped(c, |a| track_dir_code(*a))
        }),
        col("gcell_grid.count", U32, &grid.count, le),
        col("gcell_grid.start", I32, &grid.start, le),
        col("gcell_grid.step", I32, &grid.step, le),
    ]
}

/// The route tables of a checkpoint.
pub(super) struct Route {
    pub(super) vias: ViaTable,
    pub(super) via_defs: ViaDefTable,
    pub(super) gcell_grid: GcellGridTable,
}

/// Reads the new segment columns into `segs`, which holds the older ones.
pub(super) fn load_seg_columns(r: &Reader, segs: &mut SegTable) -> Result<(), CheckpointError> {
    let ext = |v: i32| Some((v != NO_EXT).then_some(v));
    segs.ext_a = load(r, "segs.ext_a", ext)?;
    segs.ext_b = load(r, "segs.ext_b", ext)?;
    segs.kind = load(r, "segs.kind", codes::kind_from)?;
    segs.status = load(r, "segs.status", codes::status_from)?;
    segs.shape = load(r, "segs.shape", codes::shape_from)?;
    segs.form = load(r, "segs.form", codes::form_from)?;
    segs.mask = load(r, "segs.mask", move |v: u8| Some(NonZeroU8::new(v)))?;
    table_len(&[
        ("segs.net", segs.net.len()),
        ("segs.ext_a", segs.ext_a.len()),
        ("segs.ext_b", segs.ext_b.len()),
        ("segs.kind", segs.kind.len()),
        ("segs.status", segs.status.len()),
        ("segs.shape", segs.shape.len()),
        ("segs.form", segs.form.len()),
        ("segs.mask", segs.mask.len()),
    ])?;
    Ok(())
}

/// Reads the vias, the via definitions and the gcell grid. References are checked later, by
/// [`check_route_refs`], because dead rows may hold any reference.
#[allow(clippy::too_many_lines, reason = "one line per section")]
pub(super) fn load_route(r: &Reader, names: u32) -> Result<Route, CheckpointError> {
    let alive = |section: &str| load(r, section, flag);
    let kinds = load(r, "vias.def_kind", flag)?;
    let defs = load(r, "vias.def", Some::<u32>)?;
    if kinds.len() != defs.len() {
        return Err(bad("vias.def", "has a different row count"));
    }
    let mut via = Column::new();
    for i in 0..defs.len() {
        let d = *defs.get(i);
        via.push(if *kinds.get(i) {
            ViaRef::Design(ViaDefId::new(d))
        } else {
            ViaRef::Lib(d)
        });
    }
    let vias = ViaTable {
        net: load(r, "vias.net", move |v: u32| Some(NetId::new(v)))?,
        via,
        at: load(r, "vias.at", point)?,
        orient: load(r, "vias.orient", orient_from_code)?,
        kind: load(r, "vias.kind", codes::kind_from)?,
        status: load(r, "vias.status", codes::status_from)?,
        shape: load(r, "vias.shape", codes::shape_from)?,
        mask: load(r, "vias.mask", ViaMask::from_bits)?,
        alive: alive("vias.alive")?,
    };
    table_len(&[
        ("vias.net", vias.net.len()),
        ("vias.def", vias.via.len()),
        ("vias.at", vias.at.len()),
        ("vias.orient", vias.orient.len()),
        ("vias.kind", vias.kind.len()),
        ("vias.status", vias.status.len()),
        ("vias.shape", vias.shape.len()),
        ("vias.mask", vias.mask.len()),
        ("vias.alive", vias.alive.len()),
    ])?;
    let name = |section: &str| {
        load(r, section, move |v: u32| {
            (v < names).then_some(NameId::new(v))
        })
    };
    let layer = |section: &str| load(r, section, move |v: u32| Some(LayerId::new(v)));
    let pts = |section: &str| load(r, section, point);
    let def_names = name("via_defs.name")?;
    let rule = name("via_defs.rule")?;
    let pattern = load(r, "via_defs.pattern", move |v: u32| {
        if v == NO_PATTERN {
            Some(None)
        } else {
            (v < names).then_some(Some(NameId::new(v)))
        }
    })?;
    let rowcol = load(r, "via_defs.rowcol", move |v: [u32; 2]| Some(v))?;
    let cols = [
        pts("via_defs.cut_size")?,
        pts("via_defs.cut_spacing")?,
        pts("via_defs.enc_bottom")?,
        pts("via_defs.enc_top")?,
        pts("via_defs.origin")?,
        pts("via_defs.offset_bottom")?,
        pts("via_defs.offset_top")?,
    ];
    let counts = load(r, "via_defs.rect_count", Some::<u32>)?;
    let n = table_len(&[
        ("via_defs.name", def_names.len()),
        ("via_defs.rule", rule.len()),
        ("via_defs.pattern", pattern.len()),
        ("via_defs.rowcol", rowcol.len()),
        ("via_defs.cut_size", cols[0].len()),
        ("via_defs.cut_spacing", cols[1].len()),
        ("via_defs.enc_bottom", cols[2].len()),
        ("via_defs.enc_top", cols[3].len()),
        ("via_defs.origin", cols[4].len()),
        ("via_defs.offset_bottom", cols[5].len()),
        ("via_defs.offset_top", cols[6].len()),
        ("via_defs.rect_count", counts.len()),
    ])?;
    let mut params = Column::new();
    for i in 0..n {
        let rc = *rowcol.get(i);
        params.push(ViaDefParams {
            rule: *rule.get(i),
            cut_size: *cols[0].get(i),
            cut_spacing: *cols[1].get(i),
            enc_bottom: *cols[2].get(i),
            enc_top: *cols[3].get(i),
            rows: rc[0],
            cols: rc[1],
            origin: *cols[4].get(i),
            offset_bottom: *cols[5].get(i),
            offset_top: *cols[6].get(i),
            pattern: *pattern.get(i),
        });
    }
    // The pool: the sum of the counts must be its length. Nothing is allocated by a count.
    let pool_layer = layer("via_def_rects.layer")?;
    let pool_lo = pts("via_def_rects.lo")?;
    let pool_hi = pts("via_def_rects.hi")?;
    let pool_mask = load(r, "via_def_rects.mask", move |v: u32| {
        Some((v != 0).then_some(v))
    })?;
    let pool_len = table_len(&[
        ("via_def_rects.layer", pool_layer.len()),
        ("via_def_rects.lo", pool_lo.len()),
        ("via_def_rects.hi", pool_hi.len()),
        ("via_def_rects.mask", pool_mask.len()),
    ])?;
    let mut rects = Column::new();
    let mut at: u32 = 0;
    for i in 0..n {
        let end = at
            .checked_add(*counts.get(i))
            .filter(|&e| e <= pool_len)
            .ok_or_else(|| bad("via_defs.rect_count", "runs past the rectangle pool"))?;
        let list: Vec<Shape> = (at..end)
            .map(|k| Shape {
                layer: *pool_layer.get(k),
                rect: Rect {
                    lo: *pool_lo.get(k),
                    hi: *pool_hi.get(k),
                },
                mask: *pool_mask.get(k),
            })
            .collect();
        rects.push(Arc::from(list));
        at = end;
    }
    if at != pool_len {
        return Err(bad("via_def_rects.layer", "has rows no definition counts"));
    }
    let via_defs = ViaDefTable {
        name: def_names,
        bottom: layer("via_defs.bottom")?,
        cut: layer("via_defs.cut")?,
        top: layer("via_defs.top")?,
        rects,
        generated: load(r, "via_defs.generated", flag)?,
        params,
        alive: alive("via_defs.alive")?,
    };
    table_len(&[
        ("via_defs.name", via_defs.name.len()),
        ("via_defs.bottom", via_defs.bottom.len()),
        ("via_defs.cut", via_defs.cut.len()),
        ("via_defs.top", via_defs.top.len()),
        ("via_defs.generated", via_defs.generated.len()),
        ("via_defs.alive", via_defs.alive.len()),
    ])?;
    check_fixed_params(&via_defs)?;
    let gcell_grid = GcellGridTable {
        axis: load(r, "gcell_grid.axis", track_dir_from_code)?,
        start: load(r, "gcell_grid.start", Some::<i32>)?,
        count: load(r, "gcell_grid.count", Some::<u32>)?,
        step: load(r, "gcell_grid.step", Some::<i32>)?,
        alive: alive("gcell_grid.alive")?,
    };
    table_len(&[
        ("gcell_grid.axis", gcell_grid.axis.len()),
        ("gcell_grid.start", gcell_grid.start.len()),
        ("gcell_grid.count", gcell_grid.count.len()),
        ("gcell_grid.step", gcell_grid.step.len()),
        ("gcell_grid.alive", gcell_grid.alive.len()),
    ])?;
    Ok(Route {
        vias,
        via_defs,
        gcell_grid,
    })
}

/// A fixed via, live or dead, stores the canonical parameters, so the bytes and `content_eq`
/// do not depend on them.
fn check_fixed_params(t: &ViaDefTable) -> Result<(), CheckpointError> {
    for i in 0..t.len() {
        if !*t.generated.get(i) && *t.params.get(i) != crate::route_tables::NO_PARAMS {
            return Err(bad(
                "via_defs.rowcol",
                "has parameters for a via that is not generated",
            ));
        }
    }
    Ok(())
}

/// Live route rows must follow the rules the `Txn` calls enforce and refer to live rows.
/// Dead rows are not checked.
pub(super) fn check_route_refs(d: &Design) -> Result<(), CheckpointError> {
    let t = &d.segs;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let net = *t.net.get(i);
        if net.raw() >= d.nets.len() {
            return Err(bad("segs.net", "is out of range"));
        }
        if !d.nets.is_alive(net) {
            return Err(bad("segs.net", "names a deleted net"));
        }
        if let Err(e) = check_seg(&t.row(sc_core::id::SegId::new(i))) {
            return Err(bad("segs", &format!("has a row that breaks a rule: {e}")));
        }
    }
    let t = &d.via_defs;
    let mut seen = HashSet::new();
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let def: ViaDef = t.row(ViaDefId::new(i));
        if let Err(e) = check_via_def(&def) {
            return Err(bad(
                "via_defs",
                &format!("has a row that breaks a rule: {e}"),
            ));
        }
        if !seen.insert(d.name(def.name)) {
            return Err(bad(
                "via_defs.name",
                "repeats the name of a live definition",
            ));
        }
    }
    let lib_vias = d.libs.as_ref().map(|l| l.vias().len());
    let t = &d.vias;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let net = *t.net.get(i);
        if net.raw() >= d.nets.len() {
            return Err(bad("vias.net", "is out of range"));
        }
        if !d.nets.is_alive(net) {
            return Err(bad("vias.net", "names a deleted net"));
        }
        if let Err(e) = crate::route_tables::check_via(&t.row(sc_core::id::ViaId::new(i))) {
            return Err(bad("vias", &format!("has a row that breaks a rule: {e}")));
        }
        match *t.via.get(i) {
            ViaRef::Design(def) => {
                if def.raw() >= d.via_defs.len() {
                    return Err(bad("vias.def", "is out of range"));
                }
                if !d.via_defs.is_alive(def) {
                    return Err(bad("vias.def", "names a deleted via definition"));
                }
            }
            ViaRef::Lib(v) => {
                if !lib_vias.is_some_and(|n| usize::try_from(v).is_ok_and(|v| v < n)) {
                    return Err(bad("vias.def", "names a via outside the library set"));
                }
            }
        }
    }
    let t = &d.gcell_grid;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        if check_gcell(*t.count.get(i), *t.step.get(i)).is_err() {
            return Err(bad("gcell_grid.count", "or step is below 1"));
        }
    }
    Ok(())
}

/// With a library set, live via definitions use its layers.
pub(super) fn check_route_lib_refs(
    d: &Design,
    outside: impl Fn(u32) -> bool,
) -> Result<(), CheckpointError> {
    let t = &d.via_defs;
    for i in (0..t.len()).filter(|&i| *t.alive.get(i)) {
        let rects = t.rects.get(i).iter().map(|s| s.layer);
        for l in [*t.bottom.get(i), *t.cut.get(i), *t.top.get(i)]
            .into_iter()
            .chain(rects)
        {
            if l.raw() != NO_LAYER && outside(l.raw()) {
                return Err(bad(
                    "via_defs.bottom",
                    "or another layer names a layer outside the library set",
                ));
            }
        }
    }
    Ok(())
}
