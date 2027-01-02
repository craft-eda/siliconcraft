//! The interface of the macro placers: what a placer gets ([`Problem`]), what it returns
//! ([`Placement`] per macro) and the trait it implements ([`Placer`]).
//!
//! A placer reads the problem and never the database: [`Problem::build`] reads the snapshot
//! once and gives every placer the same view (the macros with their masters and pin sides, the
//! fixed obstacles, the outline, the halo and channel keep-outs, the logical hierarchy and the
//! placement model of the netlist). A placer returns one corner and one orientation per
//! macro, in the order of [`Problem::macros`]; [`verify`] checks them before the command
//! commits them, and the command runs the checks of the manual placement on top.

use std::collections::HashMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point, Rect, place_rect, sideways};
use craft_core::id::InstId;
use craft_core::units::DbuPerMicron;
use craft_db::library::{MasterClass, PinUse};
use craft_db::{MasterRef, PlaceStatus, Snapshot};
use craft_kernel::{Env, Job};
use sc_place::{ObjSrc, PlaceModel};

use crate::codes;

/// Marks "none" in the index columns of the problem.
pub const NONE: u32 = u32::MAX;

/// The sides of a rectangle, in the order of the index of [`Sides`]: left, bottom, right, top.
pub const LEFT: usize = 0;
/// The bottom side.
pub const BOTTOM: usize = 1;
/// The right side.
pub const RIGHT: usize = 2;
/// The top side.
pub const TOP: usize = 3;

/// One value per side: left, bottom, right, top.
pub type Sides<T> = [T; 4];

/// What the caller asks for, in microns: the levers of the problem, none with a default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// The keep-out on a side of a macro without signal pins, in microns: the halo of the kit.
    pub halo_um: f64,
    /// The channel between two macros whose pin sides face each other, in microns, along x
    /// (between columns) and along y (between rows). A pin side keeps half of it free.
    pub channel_um: [f64; 2],
}

/// A master of the macros to place.
#[derive(Clone, Debug, PartialEq)]
pub struct MacroMaster {
    /// The name of the master.
    pub name: String,
    /// The size in the north orientation, in DBU.
    pub size: Point,
    /// The orientations its `SYMMETRY` allows that keep it upright (`N`, `FN`, `FS`, `S`):
    /// the placers do not turn a macro by 90 degrees.
    pub orients: Vec<Orient>,
    /// The signal and clock pin shapes nearest to each side in the north orientation, counted.
    /// A shape at the same distance from two sides counts for the first in side order.
    pub pins: Sides<u32>,
}

impl MacroMaster {
    /// True when the side `s` holds a signal pin in orientation `o`.
    #[must_use]
    pub fn has_pins(&self, o: Orient, s: usize) -> bool {
        self.pins[side_in_north(o, s)] > 0
    }
}

/// The side of the north orientation that is side `s` in orientation `o` (upright
/// orientations only; a turned one is taken as `N`).
#[must_use]
pub fn side_in_north(o: Orient, s: usize) -> usize {
    let flip_x = matches!(o, Orient::FN | Orient::S);
    let flip_y = matches!(o, Orient::FS | Orient::S);
    match s {
        LEFT | RIGHT if flip_x => LEFT + RIGHT - s,
        BOTTOM | TOP if flip_y => BOTTOM + TOP - s,
        _ => s,
    }
}

/// A macro to place.
#[derive(Clone, Debug, PartialEq)]
pub struct Macro {
    /// The instance.
    pub inst: InstId,
    /// The instance name.
    pub name: Arc<str>,
    /// The index of its master in [`Problem::masters`].
    pub master: u32,
    /// Its object in [`Problem::model`].
    pub obj: u32,
    /// Its scope in [`Problem::scopes`].
    pub scope: u32,
}

/// A scope of the logical hierarchy: the top, or one instance of a module before flatten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The path of instance names joined with `/`, empty for the top.
    pub path: String,
    /// The parent scope, [`NONE`] for the top.
    pub parent: u32,
    /// The movable standard cells directly in this scope.
    pub cells: u32,
    /// Their area in square DBU.
    pub area: u64,
}

/// One macro placed: the lower-left corner of its placed outline (the DEF component
/// location) and its orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The lower-left corner of the placed outline, in DBU.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// What a placer is given. See the module documentation.
#[derive(Debug)]
pub struct Problem {
    /// The region the macros must sit in: the box of the rows, in DBU.
    pub outline: Rect,
    /// The manufacturing grid in DBU; corners are multiples of it. 1 when the library set has
    /// none.
    pub grid: i32,
    /// Database units per micron.
    pub dbu_per_um: u32,
    /// The keep-out of a macro side without pins, in DBU.
    pub halo: i32,
    /// The channel along x and y, in DBU.
    pub channel: [i32; 2],
    /// The masters of the macros, in order of first use.
    pub masters: Vec<MacroMaster>,
    /// The macros to place (block instances that are not fixed), in instance order.
    pub macros: Vec<Macro>,
    /// What no macro may overlap: the fixed macros (outline grown by their keep-outs) and the
    /// hard placement blockages of the design, in DBU.
    pub obstacles: Vec<Rect>,
    /// The logical hierarchy; row 0 is the top. A design without a recorded hierarchy has the
    /// top only.
    pub scopes: Vec<Scope>,
    /// The scope of each object of [`Problem::model`] that is an instance, [`NONE`] for a
    /// port.
    pub obj_scope: Vec<u32>,
    /// The placement model of the design: objects, nets and pins.
    pub model: PlaceModel,
}

/// A macro placer. Each implementation places every macro of a [`Problem`] and returns the
/// same result at any thread count.
pub trait Placer: Sync {
    /// The name the selection knob uses.
    fn name(&self) -> &'static str;

    /// One placement per macro, in the order of [`Problem::macros`], and the notes of the run.
    ///
    /// # Errors
    /// A named error when no legal result exists, or the job is cancelled or out of budget.
    fn place(&self, p: &Problem, env: &Env) -> Result<Outcome, Diagnostic>;
}

/// What a placer returns.
#[derive(Debug, Default)]
pub struct Outcome {
    /// One placement per macro.
    pub placements: Vec<Placement>,
    /// Notes of the run.
    pub notes: Vec<Diagnostic>,
    /// Named numbers of the run (metrics), in a fixed order.
    pub stats: Vec<(&'static str, f64)>,
}

/// The pin side counts of master `m`: each signal or clock pin shape counts for the side it is
/// nearest to.
fn pin_sides(m: &craft_db::library::Master) -> Sides<u32> {
    let mut n = [0_u32; 4];
    for p in &m.pins {
        if !matches!(p.use_, PinUse::Signal | PinUse::Clock | PinUse::Analog) {
            continue;
        }
        for s in &p.shapes {
            let r = s.rect;
            let d = [
                i64::from(r.lo.x),
                i64::from(r.lo.y),
                i64::from(m.size.x) - i64::from(r.hi.x),
                i64::from(m.size.y) - i64::from(r.hi.y),
            ];
            let mut best = 0;
            for k in 1..4 {
                if d[k] < d[best] {
                    best = k;
                }
            }
            n[best] += 1;
        }
    }
    n
}

impl Problem {
    /// The keep-out of master `m` in orientation `o` on each side, in DBU: half the channel
    /// of the side's direction on a side with pins (at least the halo), the halo elsewhere.
    #[must_use]
    pub fn keepout(&self, m: u32, o: Orient) -> Sides<i32> {
        let ms = &self.masters[m as usize];
        let mut k = [self.halo; 4];
        for (s, v) in k.iter_mut().enumerate() {
            if ms.has_pins(o, s) {
                let half = self.channel[s % 2] / 2;
                *v = half.max(self.halo);
            }
        }
        k
    }

    /// The size of master `m` in orientation `o`.
    #[must_use]
    pub fn size(&self, m: u32, o: Orient) -> Point {
        let s = self.masters[m as usize].size;
        if sideways(o) {
            Point { x: s.y, y: s.x }
        } else {
            s
        }
    }

    /// Reads the problem from the snapshot.
    ///
    /// # Errors
    /// `MAC0001` for a lever out of range, `MAC0002` without a library set, and the errors of
    /// [`PlaceModel::build`] (a design without rows is `PLC0001`).
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the objects, then the masters, scopes and obstacles"
    )]
    pub fn build(
        snap: &Snapshot,
        req: &Request,
        job: &Job,
    ) -> Result<(Problem, Vec<Diagnostic>), Diagnostic> {
        let d = &snap.design;
        let libs = d
            .libs
            .as_deref()
            .ok_or_else(|| Diagnostic::new(codes::NO_LIBRARY, "the design has no library set"))?;
        let bad = |m: String| Diagnostic::new(codes::BAD_LEVER, m);
        let units = DbuPerMicron::new(libs.dbu_per_micron())
            .map_err(|e| bad(format!("the library set: {e}")))?;
        let len = |name: &str, v: f64| -> Result<i32, Diagnostic> {
            if !v.is_finite() || v < 0.0 {
                return Err(bad(format!(
                    "`{name}` is {v}; it is a finite length of 0 or more in microns"
                )));
            }
            units
                .to_dbu(v)
                .map_err(|e| bad(format!("`{name}` = {v} um: {e}")))
        };
        let halo = len("halo_um", req.halo_um)?;
        let channel = [
            len("channel_um[0]", req.channel_um[0])?,
            len("channel_um[1]", req.channel_um[1])?,
        ];
        let (model, notes) = PlaceModel::build(snap, job)?;
        let grid = libs.manufacturing_grid().max(1);

        // Scopes from the recorded hierarchy, or the top alone.
        let tops = craft_db::hierarchy::scoped(d).map(|_| craft_db::TopScopes::of(d));
        let mut scopes: Vec<Scope> = match &tops {
            Some(t) => t
                .iter()
                .map(|v| Scope {
                    path: v.path.to_owned(),
                    parent: if v.id.is_root() {
                        NONE
                    } else {
                        t.position(v.parent)
                            .map_or(NONE, |p| u32::try_from(p).unwrap_or(NONE))
                    },
                    cells: 0,
                    area: 0,
                })
                .collect(),
            None => vec![Scope {
                path: String::new(),
                parent: NONE,
                cells: 0,
                area: 0,
            }],
        };
        // The position of the scope an instance lies in, from the column of the instance.
        let scope_of = |inst: craft_core::id::InstId| -> u32 {
            tops.as_ref().map_or(0, |t| {
                t.position(*d.insts.scope.get(inst.raw()))
                    .map_or(0, |p| u32::try_from(p).unwrap_or(0))
            })
        };

        let objs = &model.objs;
        let mut obj_scope = vec![NONE; objs.len()];
        let mut masters: Vec<MacroMaster> = Vec::new();
        let mut master_of: HashMap<u32, u32> = HashMap::new();
        let mut macros = Vec::new();
        let mut obstacles: Vec<Rect> = model.blockages.clone();
        let mut fixed: Vec<(u32, Point, Orient)> = Vec::new();
        for (o, slot) in obj_scope.iter_mut().enumerate() {
            let ObjSrc::Inst(inst) = objs.src[o] else {
                continue;
            };
            let s = scope_of(inst);
            *slot = s;
            let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
                continue;
            };
            let lm = libs.master(c);
            if lm.class != MasterClass::Block {
                if objs.movable[o] {
                    let sc = &mut scopes[s as usize];
                    sc.cells += 1;
                    sc.area +=
                        u64::try_from(i64::from(objs.w[o]) * i64::from(objs.h[o])).unwrap_or(0);
                }
                continue;
            }
            let key = c.raw();
            let mi = if let Some(&m) = master_of.get(&key) {
                m
            } else {
                {
                    let m = u32::try_from(masters.len()).unwrap_or(NONE);
                    master_of.insert(key, m);
                    let orients = sc_floorplan::macro_place::allowed_orients(lm.symmetry)
                        .into_iter()
                        .filter(|o| !sideways(*o))
                        .collect();
                    masters.push(MacroMaster {
                        name: lm.name.clone(),
                        size: lm.size,
                        orients,
                        pins: pin_sides(lm),
                    });
                    m
                }
            };
            if *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed {
                fixed.push((mi, objs.at[o], objs.orient[o]));
                continue;
            }
            macros.push(Macro {
                inst,
                name: objs.name[o].clone(),
                master: mi,
                obj: u32::try_from(o).unwrap_or(NONE),
                scope: s,
            });
        }
        let mut p = Problem {
            outline: model.region,
            grid,
            dbu_per_um: libs.dbu_per_micron(),
            halo,
            channel,
            masters,
            macros,
            obstacles: Vec::new(),
            scopes,
            obj_scope,
            model,
        };
        for (m, at, o) in fixed {
            let s = p.size(m, o);
            let k = p.keepout(m, o);
            let r = Rect {
                lo: Point {
                    x: at.x.saturating_sub(k[LEFT]),
                    y: at.y.saturating_sub(k[BOTTOM]),
                },
                hi: Point {
                    x: at.x.saturating_add(s.x).saturating_add(k[RIGHT]),
                    y: at.y.saturating_add(s.y).saturating_add(k[TOP]),
                },
            };
            obstacles.push(r);
        }
        p.obstacles = obstacles;
        Ok((p, notes))
    }
}

/// Checks a result against the problem: one placement per macro, every corner on the grid,
/// every orientation allowed and upright, every outline inside [`Problem::outline`], no two
/// macros overlapping and no macro on an obstacle.
///
/// # Errors
/// `MAC0005` naming the first macro (in problem order) that breaks a rule.
pub fn verify(p: &Problem, out: &[Placement]) -> Result<(), Diagnostic> {
    let fail = |m: String| Diagnostic::new(codes::BAD_RESULT, m);
    if out.len() != p.macros.len() {
        return Err(fail(format!(
            "the placer returned {} placements for {} macros",
            out.len(),
            p.macros.len()
        )));
    }
    let mut rects = Vec::with_capacity(out.len());
    for (mac, pl) in p.macros.iter().zip(out) {
        let ms = &p.masters[mac.master as usize];
        if !ms.orients.contains(&pl.orient) {
            return Err(fail(format!(
                "macro `{}` got orientation {:?}, which its master `{}` does not allow upright",
                mac.name, pl.orient, ms.name
            )));
        }
        if pl.at.x % p.grid != 0 || pl.at.y % p.grid != 0 {
            return Err(fail(format!(
                "macro `{}` got the corner ({}, {}), off the grid of {} DBU",
                mac.name, pl.at.x, pl.at.y, p.grid
            )));
        }
        let body = Rect {
            lo: Point { x: 0, y: 0 },
            hi: ms.size,
        };
        let r = place_rect(body, ms.size, pl.orient, pl.at)
            .ok_or_else(|| fail(format!("macro `{}` leaves the coordinate range", mac.name)))?;
        let o = p.outline;
        if r.lo.x < o.lo.x || r.lo.y < o.lo.y || r.hi.x > o.hi.x || r.hi.y > o.hi.y {
            return Err(fail(format!(
                "macro `{}` at ({}, {}) to ({}, {}) is not inside the core ({}, {}) to ({}, {})",
                mac.name, r.lo.x, r.lo.y, r.hi.x, r.hi.y, o.lo.x, o.lo.y, o.hi.x, o.hi.y
            )));
        }
        for b in &p.obstacles {
            if overlaps(&r, b) {
                return Err(fail(format!(
                    "macro `{}` at ({}, {}) to ({}, {}) overlaps the obstacle ({}, {}) to ({}, {})",
                    mac.name, r.lo.x, r.lo.y, r.hi.x, r.hi.y, b.lo.x, b.lo.y, b.hi.x, b.hi.y
                )));
            }
        }
        rects.push(r);
    }
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by_key(|&k| (rects[k].lo.x, k));
    for (n, &a) in order.iter().enumerate() {
        for &b in &order[n + 1..] {
            if rects[b].lo.x >= rects[a].hi.x {
                break;
            }
            if overlaps(&rects[a], &rects[b]) {
                let (a, b) = (a.min(b), a.max(b));
                return Err(fail(format!(
                    "macros `{}` and `{}` overlap",
                    p.macros[a].name, p.macros[b].name
                )));
            }
        }
    }
    Ok(())
}

/// True when the interiors of `a` and `b` meet.
#[must_use]
pub fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y < b.hi.y && b.lo.y < a.hi.y
}
