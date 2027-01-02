//! Unique instances: instances with the same cell, orientation, offsets to the tracks that the
//! analysis reads and fixed shapes that span their window share one analysis `[@pao20, p. 1]`.
//!
//! The spanning shapes are our addition to the signature of the paper: a rail or a stripe that
//! crosses the whole window of an instance is part of what a via must clear, and most instances
//! of a row see the same one, so the sharing stays. A fixed shape that ends inside the window
//! (a via of a power stack) is checked per instance later, in the cluster step, and does not
//! split unique instances. A block takes all the shapes of its window as spanning.
//!
//! Work: one key per instance in parallel in fixed chunks, each chunk keeping its distinct keys;
//! a serial merge of the distinct keys of the chunks; the group of each instance written in
//! parallel. Memory: the distinct keys per chunk and one word per instance while grouping.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, Rect, place_rect, sideways};
use craft_db::tracks::TrackPattern;
use craft_kernel::{for_chunks_mut, try_map};
use rstar::{AABB, RTree, RTreeObject};

use super::geom::{grow, maximal_rects, meets};
use super::model::{AccessInput, AccessInst, AccessLayer, LayerClass, Piece};
use super::rules::{AccessRules, Item, OWNER_CONTEXT, OWNER_OBS, layers_near};

/// The most vias tried per layer pair: the bits of [`super::data::AccessPoint::vias`].
pub(crate) const MAX_VIAS: usize = 32;

/// The instances per task of the key pass.
const KEY_GRAIN: usize = 1024;

/// The tracks a pin layer reads: the axis of the first coordinate type and the layer whose
/// tracks give the x and the y positions `[@pao20, p. 2]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Axes {
    /// True when the preferred-direction coordinate of the paper is y (a horizontal layer).
    pub t0_is_y: bool,
    /// The layer whose vertical tracks give x.
    pub x_src: u16,
    /// The layer whose horizontal tracks give y.
    pub y_src: u16,
}

/// What every step reads, computed once.
pub(crate) struct Prep<'a> {
    pub input: &'a super::model::AccessInput,
    pub rules: &'a dyn AccessRules,
    /// Per layer the vias with that bottom layer, in the order they are tried.
    pub via_lists: Vec<Vec<u32>>,
    /// Per layer the tracks it reads.
    pub axes: Vec<Axes>,
    /// Per cell the (layer, x) track sources of its signal pins.
    pub track_use: Vec<Vec<(u16, bool)>>,
    /// Per cell the layers a check may touch, ascending.
    pub cell_layers: Vec<Vec<u16>>,
    /// Per cell how far past its box a check reads.
    pub cell_margin: Vec<Dbu>,
    /// Per layer the index of the fixed shapes.
    pub index: Vec<RTree<Fixed>>,
}

/// A fixed shape of the design in the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fixed(pub Rect);

impl RTreeObject for Fixed {
    type Envelope = AABB<[i32; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners([self.0.lo.x, self.0.lo.y], [self.0.hi.x, self.0.hi.y])
    }
}

fn next_metal(layers: &[AccessLayer], l: usize) -> Option<usize> {
    (l + 1..layers.len()).find(|&k| layers[k].class == LayerClass::Routing)
}

fn axes_of(layers: &[AccessLayer], l: usize) -> Axes {
    let at = |k: usize| u16::try_from(k).unwrap_or(u16::MAX);
    let upper = next_metal(layers, l);
    let up_dir = upper.and_then(|u| layers[u].horizontal);
    // A layer without a direction runs across the layer above it.
    let horizontal = layers[l].horizontal.or(up_dir.map(|h| !h)).unwrap_or(true);
    let cross = match (upper, up_dir) {
        (Some(u), Some(h)) if h != horizontal => u,
        _ => l,
    };
    if horizontal {
        Axes {
            t0_is_y: true,
            x_src: at(cross),
            y_src: at(l),
        }
    } else {
        Axes {
            t0_is_y: false,
            x_src: at(l),
            y_src: at(cross),
        }
    }
}

/// The vias per bottom layer that keep their top layer in the routing range, in the order they
/// are tried: default vias first, then those whose top metal runs along the preferred direction
/// of its layer `[@fastpass24, p. 1569]`, then those whose bottom metal does too, then the order
/// of the input. At most [`MAX_VIAS`]; a via of a generate rule goes before a via the library
/// lists does.
fn via_lists(input: &AccessInput) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); input.layers.len()];
    for (i, v) in input.vias.iter().enumerate() {
        let Ok(i) = u32::try_from(i) else { continue };
        if v.top >= input.min_layer
            && v.top <= input.max_layer
            && let Some(list) = out.get_mut(usize::from(v.bottom))
        {
            list.push(i);
        }
    }
    for list in &mut out {
        list.sort_by_key(|&i| {
            let v = &input.vias[i as usize];
            let along = |layer: u16| {
                v.box_on(layer)
                    .is_some_and(|b| match input.layers[usize::from(layer)].horizontal {
                        Some(true) => b.width() >= b.height(),
                        Some(false) => b.height() >= b.width(),
                        None => true,
                    })
            };
            (!v.default, !along(v.top), !along(v.bottom), i)
        });
        let listed = list
            .iter()
            .filter(|&&i| !input.vias[i as usize].generated)
            .count();
        let (mut own, mut rules) = (MAX_VIAS, MAX_VIAS.saturating_sub(listed));
        list.retain(|&i| {
            let room = if input.vias[i as usize].generated {
                &mut rules
            } else {
                &mut own
            };
            let keep = *room > 0;
            *room = room.saturating_sub(1);
            keep
        });
    }
    out
}

impl<'a> Prep<'a> {
    /// Computes the tables of `input`.
    ///
    /// # Errors
    /// The first error of a parallel pass (none today).
    pub(crate) fn new(
        input: &'a AccessInput,
        rules: &'a dyn AccessRules,
    ) -> Result<Prep<'a>, Diagnostic> {
        let via_lists = via_lists(input);
        let axes: Vec<Axes> = (0..input.layers.len())
            .map(|l| axes_of(&input.layers, l))
            .collect();
        let mut track_use = Vec::with_capacity(input.cells.len());
        let mut cell_layers = Vec::with_capacity(input.cells.len());
        let mut cell_margin = Vec::with_capacity(input.cells.len());
        for c in &input.cells {
            let mut uses: Vec<(u16, bool)> = Vec::new();
            let mut layers: Vec<u16> = Vec::new();
            let mut extent: Dbu = 0;
            for p in c.pins.iter().filter(|p| p.signal) {
                for s in &p.pieces {
                    let Some(a) = axes.get(usize::from(s.layer)) else {
                        continue;
                    };
                    uses.push((a.x_src, true));
                    uses.push((a.y_src, false));
                    layers.push(s.layer);
                    for &v in &via_lists[usize::from(s.layer)] {
                        let v = &input.vias[v as usize];
                        for q in &v.pieces {
                            layers.push(q.layer);
                            extent = extent
                                .max(q.rect.hi.x.abs())
                                .max(q.rect.hi.y.abs())
                                .max(q.rect.lo.x.abs())
                                .max(q.rect.lo.y.abs());
                        }
                        // The exit stub of the via: three widths of its top layer from the
                        // origin (`points::Checker::check_exit`).
                        if let Some(l) = input.layers.get(usize::from(v.top)) {
                            extent = extent.max(l.width.saturating_mul(3));
                        }
                    }
                    // A planar stub reaches one pitch from a point on the pin.
                    if s.layer >= input.min_layer && s.layer <= input.max_layer {
                        let l = &input.layers[usize::from(s.layer)];
                        extent = extent.max(longest_step(l).min(Dbu::MAX / 4));
                    }
                }
            }
            uses.sort_unstable();
            uses.dedup();
            let partners: Vec<u16> = layers
                .iter()
                .flat_map(|&l| rules.partners(l).into_iter().flatten())
                .collect();
            layers.extend(partners);
            layers.sort_unstable();
            layers.dedup();
            let reach = layers.iter().map(|&l| rules.reach(l)).max().unwrap_or(0);
            track_use.push(uses);
            cell_layers.push(layers);
            cell_margin.push(extent.saturating_add(reach));
        }
        let lists: Vec<&Vec<Rect>> = input.fixed.iter().collect();
        let index = try_map(&lists, |_, rects| {
            let v: Vec<Fixed> = rects.iter().copied().map(Fixed).collect();
            Ok(RTree::bulk_load(v))
        })?;
        Ok(Prep {
            input,
            rules,
            via_lists,
            axes,
            track_use,
            cell_layers,
            cell_margin,
            index,
        })
    }

    /// The box of a placed cell.
    pub(crate) fn box_of(&self, inst: &AccessInst) -> Rect {
        let size = self.input.cells[inst.cell as usize].size;
        let (w, h) = if sideways(inst.orient) {
            (size.y, size.x)
        } else {
            (size.x, size.y)
        };
        Rect {
            lo: inst.at,
            hi: Point {
                x: inst.at.x.saturating_add(w),
                y: inst.at.y.saturating_add(h),
            },
        }
    }

    /// The fixed shapes near `inst`, in the frame of the instance, sorted: the ones that span
    /// its window (clipped to it) and the others. A block takes every shape of its window as
    /// spanning: it is one instance of its own, and a stripe that ends beside its pins must be
    /// seen when the points of those pins are made.
    pub(crate) fn context_of(&self, inst: &AccessInst) -> (Vec<Piece>, Vec<Piece>) {
        let cell = inst.cell as usize;
        let win = grow(self.box_of(inst), self.cell_margin[cell]);
        let env = AABB::from_corners([win.lo.x, win.lo.y], [win.hi.x, win.hi.y]);
        let block = self.input.cells[cell].block;
        let (mut spanning, mut rest) = (Vec::new(), Vec::new());
        for &l in &self.cell_layers[cell] {
            let Some(tree) = self.index.get(usize::from(l)) else {
                continue;
            };
            for f in tree.locate_in_envelope_intersecting(env) {
                let r = f.0;
                let across_x = r.lo.x <= win.lo.x && win.hi.x <= r.hi.x;
                let across_y = r.lo.y <= win.lo.y && win.hi.y <= r.hi.y;
                if block || across_x || across_y {
                    let clipped = Rect {
                        lo: Point {
                            x: r.lo.x.max(win.lo.x) - inst.at.x,
                            y: r.lo.y.max(win.lo.y) - inst.at.y,
                        },
                        hi: Point {
                            x: r.hi.x.min(win.hi.x) - inst.at.x,
                            y: r.hi.y.min(win.hi.y) - inst.at.y,
                        },
                    };
                    spanning.push(Piece {
                        layer: l,
                        rect: clipped,
                    });
                } else {
                    rest.push(Piece {
                        layer: l,
                        rect: super::geom::shift(r, -inst.at.x, -inst.at.y),
                    });
                }
            }
        }
        spanning.sort_unstable();
        spanning.dedup();
        rest.sort_unstable();
        rest.dedup();
        (spanning, rest)
    }

    /// The offsets of `inst` to the tracks its cell reads.
    fn offsets_of(&self, inst: &AccessInst) -> Vec<i32> {
        // The corner against the manufacturing grid: where points snap to depends on it.
        let g = self.input.grid.max(1);
        let mut out = vec![inst.at.x.rem_euclid(g), inst.at.y.rem_euclid(g)];
        let b = self.box_of(inst);
        for &(l, is_x) in &self.track_use[inst.cell as usize] {
            let layer = &self.input.layers[usize::from(l)];
            let (patterns, at, lo, hi) = if is_x {
                (&layer.x_tracks, inst.at.x, b.lo.x, b.hi.x)
            } else {
                (&layer.y_tracks, inst.at.y, b.lo.y, b.hi.y)
            };
            for p in patterns {
                // A pattern that ends over the box gives other tracks: the exact distance keeps
                // such an instance apart.
                let inside = i64::from(p.start) <= i64::from(lo) && i64::from(hi) <= p.last();
                out.push(i32::from(inside));
                out.push(if inside {
                    offset(p, at)
                } else {
                    at.saturating_sub(p.start)
                });
            }
        }
        out
    }
}

/// The largest step of the patterns of a layer, 0 without patterns.
fn longest_step(l: &AccessLayer) -> Dbu {
    l.x_tracks
        .iter()
        .chain(&l.y_tracks)
        .map(|p| p.step)
        .max()
        .unwrap_or(0)
}

/// The offset of a coordinate to a track pattern. A pattern with one track has no period.
fn offset(p: &TrackPattern, at: Dbu) -> i32 {
    let d = i64::from(at) - i64::from(p.start);
    let v = if p.count > 1 && p.step > 0 {
        d.rem_euclid(i64::from(p.step))
    } else {
        d
    };
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// The signature of an instance. Two instances with one signature have one analysis.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    cell: u32,
    orient: Orient,
    offsets: Vec<i32>,
    context: Vec<Piece>,
}

/// The unique instances: per instance its group, and per group its first instance.
pub(crate) struct Groups {
    /// Per instance the group.
    pub of_inst: Vec<u32>,
    /// Per group the instance with the lowest index.
    pub rep: Vec<u32>,
    /// Per group the number of instances.
    pub size: Vec<u32>,
}

/// The signatures of one chunk of instances.
pub(crate) struct ChunkKeys {
    /// The distinct signatures: the signature, its first instance, its count.
    keys: Vec<(Key, u32, u32)>,
    /// Per instance of the chunk the index into `keys`.
    of: Vec<u32>,
}

/// The signatures of the instances `s..e`.
pub(crate) fn keys(prep: &Prep<'_>, s: usize, e: usize) -> ChunkKeys {
    let insts = &prep.input.insts;
    let mut seen: BTreeMap<Key, u32> = BTreeMap::new();
    let mut out = ChunkKeys {
        keys: Vec::new(),
        of: Vec::with_capacity(e - s),
    };
    for (i, inst) in insts.iter().enumerate().take(e).skip(s) {
        let (context, _) = prep.context_of(inst);
        let key = Key {
            cell: inst.cell,
            orient: inst.orient,
            offsets: prep.offsets_of(inst),
            context,
        };
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        let k = if let Some(&k) = seen.get(&key) {
            k
        } else {
            let k = u32::try_from(out.keys.len()).unwrap_or(u32::MAX);
            seen.insert(key.clone(), k);
            out.keys.push((key, i, 0));
            k
        };
        out.keys[k as usize].2 += 1;
        out.of.push(k);
    }
    out
}

/// The chunks of the signature pass.
pub(crate) fn key_chunks(n: usize) -> Vec<(usize, usize)> {
    (0..n)
        .step_by(KEY_GRAIN)
        .map(|s| (s, (s + KEY_GRAIN).min(n)))
        .collect()
}

/// Groups instances by the signatures of the chunks. Groups are numbered in key order. The serial
/// part merges the distinct signatures of the chunks, unique instances times chunks at most; the
/// group of each instance is written in parallel, chunk by chunk.
pub(crate) fn group(parts: &[ChunkKeys], n: usize) -> Groups {
    let mut all: BTreeMap<&Key, (u32, u32)> = BTreeMap::new();
    for p in parts {
        for (k, first, count) in &p.keys {
            let e = all.entry(k).or_insert((*first, 0));
            e.0 = e.0.min(*first);
            e.1 += *count;
        }
    }
    let rep: Vec<u32> = all.values().map(|v| v.0).collect();
    let size: Vec<u32> = all.values().map(|v| v.1).collect();
    let number: BTreeMap<&Key, u32> = all
        .keys()
        .enumerate()
        .map(|(g, k)| (*k, u32::try_from(g).unwrap_or(u32::MAX)))
        .collect();
    let maps: Vec<Vec<u32>> = parts
        .iter()
        .map(|p| p.keys.iter().map(|(k, _, _)| number[k]).collect())
        .collect();
    let mut of_inst = vec![0u32; n];
    for_chunks_mut(&mut of_inst, KEY_GRAIN, |start, chunk| {
        let c = start / KEY_GRAIN;
        for (v, &k) in chunk.iter_mut().zip(&parts[c].of) {
            *v = maps[c][k as usize];
        }
    });
    Groups { of_inst, rep, size }
}

/// A pin in the frame of a unique instance.
pub(crate) struct FramePin {
    /// True for a pin that gets access points.
    pub signal: bool,
    /// [`super::model::AccessPin::via_only`].
    pub via_only: bool,
    /// Per layer, ascending, the maximal rectangles of the pin.
    pub layers: Vec<(u16, Vec<Rect>)>,
}

/// The shapes of a unique instance, relative to the lower-left corner of its box.
pub(crate) struct Frame {
    /// The box size after orientation.
    pub size: Point,
    /// The pins, in master order.
    pub pins: Vec<FramePin>,
    /// Per layer the fixed shapes, sorted by their left side: pins (owner: pin index),
    /// obstructions and spanning fixed shapes.
    fixed: Vec<Vec<Item>>,
    /// Per layer the widest fixed shape.
    widest: Vec<Dbu>,
    /// The offset of the origin of tracks: the placed corner of the first instance.
    pub at: Point,
    /// True for a macro block or an I/O pad: the cell of the instance is `block`.
    pub block: bool,
}

impl Frame {
    /// The frame of instance `inst`.
    pub(crate) fn new(prep: &Prep<'_>, inst: &AccessInst) -> Frame {
        let cell = &prep.input.cells[inst.cell as usize];
        let nl = prep.input.layers.len();
        let place =
            |r: Rect| place_rect(r, cell.size, inst.orient, Point { x: 0, y: 0 }).unwrap_or(r);
        let mut fixed: Vec<Vec<Item>> = vec![Vec::new(); nl];
        let mut pins = Vec::with_capacity(cell.pins.len());
        for (k, p) in cell.pins.iter().enumerate() {
            let owner = u32::try_from(k).unwrap_or(u32::MAX);
            let mut by: Vec<(u16, Vec<Rect>)> = Vec::new();
            let mut ps: Vec<Piece> = p
                .pieces
                .iter()
                .map(|s| Piece {
                    layer: s.layer,
                    rect: place(s.rect),
                })
                .collect();
            ps.sort_unstable();
            let mut i = 0;
            while i < ps.len() {
                let l = ps[i].layer;
                let mut j = i;
                while j < ps.len() && ps[j].layer == l {
                    j += 1;
                }
                let rects: Vec<Rect> = ps[i..j].iter().map(|s| s.rect).collect();
                let cut = prep
                    .input
                    .layers
                    .get(usize::from(l))
                    .is_some_and(|x| x.class == LayerClass::Cut);
                // Cuts stay as drawn; metal becomes maximal rectangles.
                let merged = if cut { rects } else { maximal_rects(&rects) };
                if let Some(on) = fixed.get_mut(usize::from(l)) {
                    on.extend(merged.iter().map(|&rect| Item {
                        layer: l,
                        owner,
                        rect,
                        routed: false,
                    }));
                }
                by.push((l, merged));
                i = j;
            }
            pins.push(FramePin {
                signal: p.signal,
                via_only: p.via_only,
                layers: by,
            });
        }
        for o in &cell.obstructions {
            if let Some(on) = fixed.get_mut(usize::from(o.layer)) {
                on.push(Item {
                    layer: o.layer,
                    owner: OWNER_OBS,
                    rect: place(o.rect),
                    routed: false,
                });
            }
        }
        let (spanning, _) = prep.context_of(inst);
        for s in spanning {
            if let Some(on) = fixed.get_mut(usize::from(s.layer)) {
                on.push(Item {
                    layer: s.layer,
                    owner: OWNER_CONTEXT,
                    rect: s.rect,
                    routed: false,
                });
            }
        }
        let mut widest = vec![0; nl];
        for (w, on) in widest.iter_mut().zip(&mut fixed) {
            on.sort_unstable_by_key(|i| (i.rect.lo.x, i.rect.lo.y, i.owner, i.rect.hi));
            *w = on
                .iter()
                .map(|i| Dbu::try_from(i.rect.width()).unwrap_or(Dbu::MAX))
                .max()
                .unwrap_or(0);
        }
        let b = prep.box_of(inst);
        Frame {
            size: Point {
                x: b.hi.x - b.lo.x,
                y: b.hi.y - b.lo.y,
            },
            pins,
            fixed,
            widest,
            at: inst.at,
            block: cell.block,
        }
    }

    /// The fixed shapes that a rule can relate to the shape `rect` on `layer` and that `keep`
    /// accepts, added to `out`: those within the reach of the layer, on the layer and on its
    /// partners ([`layers_near`]).
    pub(crate) fn near(
        &self,
        rules: &dyn AccessRules,
        layer: u16,
        rect: Rect,
        mut keep: impl FnMut(&Item) -> bool,
        out: &mut Vec<Item>,
    ) {
        let w = grow(rect, rules.reach(layer));
        for l in layers_near(rules, layer) {
            let Some(on) = self.fixed.get(usize::from(l)) else {
                continue;
            };
            let left = w.lo.x.saturating_sub(self.widest[usize::from(l)]);
            let start = on.partition_point(|i| i.rect.lo.x < left);
            for i in &on[start..] {
                if i.rect.lo.x > w.hi.x {
                    break;
                }
                if meets(i.rect, w) && keep(i) {
                    out.push(*i);
                }
            }
        }
    }

    /// The local positions of the vertical (`is_x`) or horizontal tracks of `layer` over the
    /// range `lo..=hi`, sorted, without repeats.
    pub(crate) fn tracks(&self, l: &AccessLayer, is_x: bool, lo: Dbu, hi: Dbu) -> Vec<Dbu> {
        let (patterns, at) = if is_x {
            (&l.x_tracks, self.at.x)
        } else {
            (&l.y_tracks, self.at.y)
        };
        let mut out = Vec::new();
        for p in patterns {
            let (start, step) = (i64::from(p.start) - i64::from(at), i64::from(p.step));
            if p.count <= 1 || step <= 0 {
                if let Ok(v) = Dbu::try_from(start)
                    && lo <= v
                    && v <= hi
                {
                    out.push(v);
                }
                continue;
            }
            let k = (i64::from(lo) - start).div_euclid(step).max(0);
            let last = start + i64::from(p.count - 1) * step;
            let mut v = start + k * step;
            while v <= i64::from(hi).min(last) {
                if v >= i64::from(lo)
                    && let Ok(x) = Dbu::try_from(v)
                {
                    out.push(x);
                }
                v += step;
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}
