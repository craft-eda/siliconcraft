//! The clock tree layer through the real pipeline on a software adapter: the core plans, fetches
//! and caches the layout tile and the clock tree tile, the paint callback uploads them and draws
//! them in the order of the plan into a texture, and the pixels are read back. A machine without
//! an adapter (no Vulkan or Metal) skips the test, so it runs where a software adapter exists
//! (`VK_ICD_FILENAMES` pointing at lavapipe).

use std::sync::Arc;

use egui_wgpu::wgpu;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use sc_tiles::ctree::{CtreeTile, Point, Segment};
use sc_tiles::{Feature, Kind, Layer, Tile, TileId, World};

use super::gpu::{CtreeDraw, DrcDraw, GpuState, HierDraw, LayerStyle, SLOTS, TileCallback};
use super::offscreen::block_on;
use super::source::TileSource;
use super::{CTREE_GROUP, ClientMeta, Core, DRC_GROUP, HIER_GROUP, Visibility};

const SIZE: u32 = 256;
const CID: &str = "cc";

/// The device, or none where there is no adapter: a skip on a developer machine. Where
/// `SC_REQUIRE_ADAPTER` is set (`cargo xtask ci` sets it; its dev shell has a software Vulkan
/// adapter) a missing adapter is a failure, so the test can never pass without checking anything
/// there.
fn device_or_skip() -> Option<(wgpu::Device, wgpu::Queue)> {
    let d = super::offscreen::device();
    assert!(
        d.is_some() || std::env::var_os("SC_REQUIRE_ADAPTER").is_none(),
        "no wgpu adapter but SC_REQUIRE_ADAPTER is set: the render test would check nothing"
    );
    d
}

struct Src {
    layout: Vec<u8>,
    ct: Vec<u8>,
    drc: Vec<u8>,
    hier: Vec<u8>,
    route: Vec<u8>,
}

impl TileSource for Src {
    fn get(&self, _: &str, _: u16, _: TileId) -> Result<Option<Vec<u8>>, String> {
        Ok(Some(self.layout.clone()))
    }
    fn get_named(&self, _: &str, group: &str, _: TileId) -> Result<Option<Vec<u8>>, String> {
        match group {
            "ctree-1" => Ok(Some(self.ct.clone())),
            "drc-all-1" => Ok(Some(self.drc.clone())),
            "hier-1" => Ok(Some(self.hier.clone())),
            "route-groute-1" => Ok(Some(self.route.clone())),
            other => panic!("no group {other}"),
        }
    }
}

fn style(fill: [f32; 4], stroke: [f32; 4]) -> LayerStyle {
    LayerStyle {
        stroke,
        fill,
        pattern_color: stroke,
        pattern: 7,
        cut: false,
        tier: 1,
        boost: 1.0,
        outline: 0.0,
    }
}

fn pixel(px: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * SIZE + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

/// Renders the scene and returns the pixels (row 0 at the top).
fn render(
    with_layer: bool,
    hidden: &[u32],
    selection: Option<(u32, Vec<[u32; 2]>)>,
) -> Option<Vec<u8>> {
    render_with(with_layer, hidden, selection, None, None, None)
}

/// [`render`] with the rule check layer: the bytes of its marker tile and its draw.
/// One step of waiting for the plan of a frame to be drawn from the tiles of its own level: every
/// tile the view needs is known (`Plan::sharp`) and every group in `groups` has a draw from a
/// decoded tile of the level of the plan. A frame taken before that is drawn, wholly or in part,
/// from the stand-ins of the plan (the root or an ancestor, as the first answer is the root's),
/// and its pixels are those of a frame in the middle of a zoom, not of the scene.
fn settled(
    core: &mut Core,
    cam: &super::Camera,
    view: [f64; 2],
    now: f64,
    groups: &[u16],
) -> Option<super::Plan> {
    core.poll(now);
    let plan = core.plan(cam, view, 1.0, now);
    let own = groups.iter().all(|g| {
        plan.draws
            .iter()
            .any(|d| d.group == *g && d.source.z == plan.z && core.loaded(*g, d.source).is_some())
    });
    (plan.sharp && own).then_some(plan)
}

/// The scene of the clock tree tests: the world, the encoded layout tile (one big instance), the
/// encoded clock tree tile (an elbow and a sink of each of two trees) and the metadata of the
/// pyramid.
fn scene() -> (World, Vec<u8>, Vec<u8>, ClientMeta) {
    let world = World {
        origin: [0, 0],
        log2_side: 20,
        zmax: 6,
    };
    // The layout: one big instance across the view. The clock tree: an elbow and a sink.
    let object = (2u64 << 56) | 1;
    let layout = sc_tiles::encode(&Tile {
        id: TileId { z: 0, x: 0, y: 0 },
        vectors: vec![(
            Layer {
                kind: Kind::Instances,
                tech: Layer::NONE,
            },
            vec![Feature {
                layer: Layer {
                    kind: Kind::Instances,
                    tech: Layer::NONE,
                },
                object,
                rect: [100_000, 100_000, 400_000, 400_000],
            }],
        )],
        rasters: vec![],
        labels: vec![],
    });
    let ct = sc_tiles::ctree::encode(&CtreeTile {
        id: None,
        // Two networks with roots 299 and 300: a record numbers its trees bottom-up, so the root
        // of a clock can be far up the numbers, past the 32 of a mask and the 254 of a byte.
        segments: vec![
            Segment {
                tree: 299,
                node: 1,
                at: [200_000, 300_000, 300_000, 200_000],
                arrival: [100.0; 4],
            },
            Segment {
                tree: 300,
                node: 1,
                at: [150_000, 260_000, 200_000, 220_000],
                arrival: [100.0; 4],
            },
        ],
        points: vec![
            Point {
                tree: 299,
                node: 2,
                at: [300_000, 200_000],
                arrival: [100.0; 4],
            },
            Point {
                tree: 300,
                node: 2,
                at: [200_000, 220_000],
                arrival: [100.0; 4],
            },
        ],
    });
    let meta = ClientMeta {
        dbu_per_micron: None,
        cid: CID.into(),
        world,
        die: None,
        groups: vec![sc_tiles::PLACEMENT],
        tech: Vec::new(),
        tech_cut: Vec::new(),
        tech_dir: Vec::new(),
        tech_routing: Vec::new(),
        tech_kinds: Vec::new(),
        sizes: Vec::new(),
        counts: Vec::new(),
        group_bytes: Vec::new(),
        notes: Vec::new(),
    };
    (world, layout, ct, meta)
}

#[allow(clippy::too_many_lines, reason = "one scene, set up in order")]
fn render_with(
    with_layer: bool,
    hidden: &[u32],
    selection: Option<(u32, Vec<[u32; 2]>)>,
    drc: Option<(Vec<u8>, DrcDraw)>,
    hier: Option<(Vec<u8>, HierDraw)>,
    route: Option<(Vec<u8>, DrcDraw, crate::kit::overlay::heat::HeatView)>,
) -> Option<Vec<u8>> {
    let (device, queue) = device_or_skip()?;
    let (world, layout, ct, meta) = scene();
    let (drc_bytes, drc_draw) = drc.unzip();
    let (hier_bytes, hier_draw) = hier.unzip();
    let (route_bytes, route_draw, route_view) = match route {
        Some((b, d, v)) => (Some(b), Some(d), Some(v)),
        None => (None, None, None),
    };
    let mut core = Core::new(
        Arc::new(Src {
            layout,
            ct,
            drc: drc_bytes.unwrap_or_default(),
            hier: hier_bytes.unwrap_or_default(),
            route: route_bytes.unwrap_or_default(),
        }),
        meta,
        2,
        1 << 26,
        crate::testwait::repaint(),
    );
    let mut groups = vec![sc_tiles::PLACEMENT, CTREE_GROUP];
    if drc_draw.is_some() {
        groups.push(DRC_GROUP);
        core.set_lazy(DRC_GROUP, Some("drc-all-1"));
    }
    if hier_draw.is_some() {
        groups.push(HIER_GROUP);
        core.set_lazy(HIER_GROUP, Some("hier-1"));
    }
    if let Some(v) = route_view {
        groups.push(super::ROUTE_GROUP);
        core.set_lazy(super::ROUTE_GROUP, Some("route-groute-1"));
        core.set_heat_view(v);
    }
    core.set_groups(&groups);
    core.set_ctree_build(Some(1));
    // 1 px = 1000 DBU: the view is 256 000 DBU across, centred on the elbow.
    let cam = super::Camera {
        center: [250_000.0, 250_000.0],
        scale: 0.001,
    };
    let view = [f64::from(SIZE); 2];
    let mut wanted = vec![sc_tiles::PLACEMENT, CTREE_GROUP];
    if drc_draw.is_some() {
        wanted.push(DRC_GROUP);
    }
    if hier_draw.is_some() {
        wanted.push(HIER_GROUP);
    }
    if route_draw.is_some() {
        wanted.push(super::ROUTE_GROUP);
    }
    let mut t = 0;
    let plan = crate::testwait::until("the tiles of the groups", || {
        t += 1;
        settled(&mut core, &cam, view, f64::from(t), &wanted)
    });
    assert!(
        plan.draws.iter().any(|d| d.group == CTREE_GROUP),
        "the plan draws the clock tree"
    );
    let work = core.take_gpu_work();
    let dark = [0.0, 0.0, 0.0, 1.0];
    let mut placement = [style(dark, [0.5, 0.0, 0.5, 1.0]); SLOTS];
    for p in &mut placement {
        p.pattern = 0;
    }
    if !with_layer {
        placement = [style([0.0; 4], [0.0; 4]); SLOTS];
    }
    let cb = TileCallback {
        world,
        die: None,
        work,
        draws: plan.draws.clone(),
        scale: 0.001,
        ppp: 1.0,
        hatch: 0.3,
        view: [SIZE as f32; 2],
        vis: Visibility {
            mask: [true; SLOTS],
            tech_on: std::collections::BTreeSet::default(),
            tech_off: std::collections::BTreeSet::default(),
            signal: true,
            power: true,
            obstructions: false,
            pick_mask: [true; SLOTS],
            unpick: std::collections::BTreeSet::default(),
            unpick_kinds: std::collections::BTreeSet::default(),
        },
        placement,
        tech: Vec::new(),
        unknown: sc_render::GeometryStyle::outline(egui::Color32::WHITE),
        routing: Vec::new(),
        sizes: Vec::new(),
        ctree: Some(CtreeDraw {
            stops: [
                [1.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [0.0, 0.0, 1.0, 1.0],
            ],
            max_ps: 100.0,
            kind: 2,
            dim: 0.28,
            selection,
            hidden: hidden.to_vec(),
            sinks: true,
            line_px: 2.0,
            layout_dim: [0.5, 0.5, 0.5, 0.5],
        }),
        drc: drc_draw,
        hier: hier_draw,
        route: route_draw,
        center: cam.center,
        origin_px: [0.0, 0.0],
    };
    Some(paint(&device, &queue, &cb, 1.0))
}

/// Paints the callback `cb` into a texture of [`SIZE`] square at `ppp` physical pixels per point
/// and returns the pixels (row 0 at the top).
fn paint(device: &wgpu::Device, queue: &wgpu::Queue, cb: &TileCallback, ppp: f32) -> Vec<u8> {
    paint_state(device, queue, cb, ppp).0
}

/// [`paint`], with the number of resident tiles and their bytes on the GPU.
fn paint_state(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cb: &TileCallback,
    ppp: f32,
) -> (Vec<u8>, usize, u64) {
    let clear = [0.5, 0.5, 0.5, 1.0];
    let (px, tiles, bytes, _) =
        super::offscreen::paint(device, queue, cb, ppp, [SIZE, SIZE], clear)
            .expect("a painted frame");
    (px, tiles, bytes)
}

/// The sink of tree 299 sits at (300000, 200000): x = 128 + 50, y = 128 + 50 on the screen; the
/// sink of tree 300 at (200000, 220000): x = 78, y = 158.
const SINK_299: (u32, u32) = (178, 178);
const SINK_300: (u32, u32) = (78, 158);

fn lit(p: [u8; 4]) -> bool {
    p[0] > 100 || p[1] > 100 || p[2] > 100
}

fn dimmed_layout(p: [u8; 4]) -> bool {
    p[..3].iter().all(|v| (60..=68).contains(v))
}

#[test]
fn the_clock_tree_is_drawn_over_the_layout() {
    let Some(px) = render(true, &[], None) else {
        eprintln!("no adapter: skipped");
        return;
    };
    // The layout fills the area under the sink black; the sink glyph is on top of it.
    let sink = pixel(&px, SINK_299.0, SINK_299.1);
    assert!(
        lit(sink),
        "sink drawn over the layout: {sink:?} (grey is {:?})",
        pixel(&px, 5, 5)
    );
    assert!(lit(pixel(&px, SINK_300.0, SINK_300.1)));
    // The row of the edge, along y of the parent (300000 -> y = 128 - 50 = 78).
    let edge = pixel(&px, 150, 78);
    assert!(lit(edge), "edge drawn over the layout: {edge:?}");
    // A pixel of the layout without the tree is dimmed: black under half grey.
    let under = pixel(&px, 120, 160);
    assert!(dimmed_layout(under), "{under:?}");
    // The tree is not under the dim: its colour is the full stop, not half of it.
    assert!(sink[2] >= 250, "{sink:?}");
}

/// A hidden tree is a byte of a texture, so there is no limit of trees: tree 300 is off while
/// tree 299 and tree 31 are not, and hiding 31 hides neither of them.
#[test]
fn a_hidden_tree_is_not_drawn_whatever_its_number() {
    let Some(px) = render(true, &[300], None) else {
        return;
    };
    assert!(
        dimmed_layout(pixel(&px, SINK_300.0, SINK_300.1)),
        "tree 300 is off"
    );
    assert!(lit(pixel(&px, SINK_299.0, SINK_299.1)), "tree 299 is on");
    let Some(px) = render(true, &[31], None) else {
        return;
    };
    assert!(
        lit(pixel(&px, SINK_300.0, SINK_300.1)),
        "hiding 31 does not hide 300"
    );
    assert!(lit(pixel(&px, SINK_299.0, SINK_299.1)), "nor 299");
}

/// The selected tree is a whole number: selecting a subtree of network 300 dims the other
/// network, and keeps its own nodes at full colour.
#[test]
fn a_selection_in_tree_300_keeps_its_nodes_and_dims_the_rest() {
    let Some(px) = render(true, &[], Some((300, vec![[1, 3]]))) else {
        return;
    };
    let own = pixel(&px, SINK_300.0, SINK_300.1);
    let other = pixel(&px, SINK_299.0, SINK_299.1);
    assert!(
        own[2] >= 250,
        "the selected network is at full colour: {own:?}"
    );
    assert!(
        other[2] < 200 && lit(other) || dimmed_layout(other),
        "the other is dimmed: {other:?}"
    );
    assert!(other[2] < own[2], "{other:?} {own:?}");
}

/// The rule check layer: a marker of one DBU (a thousandth of a pixel here) is drawn as a box of
/// the least size with its outline and cross in the hue of its rule, over the clock tree; a rule
/// kind that is off draws nothing.
#[test]
fn a_tiny_marker_is_drawn_at_the_least_size_in_the_hue_of_its_rule() {
    use sc_tiles::drc::{DrcTile, Marker};
    let tile = sc_tiles::drc::encode(&DrcTile {
        id: None,
        markers: vec![Marker {
            id: 0,
            rule: 3,
            layer: 2,
            rect: [200_000, 200_000, 200_001, 200_001],
        }],
        bin: 0,
        bins: vec![],
    });
    let draw = |hidden: u32| DrcDraw {
        colors: vec![[1.0, 1.0, 0.0, 1.0]; 19],
        hidden,
        alert: [1.0, 0.0, 0.0, 1.0],
        max_bin: 1.0,
        min_px: 12.0,
        line_px: 2.0,
        layout_dim: [0.0; 4],
        warm: [0.0; 4],
        scale: crate::tiles::gpu::BinScale::Alert,
    };
    let Some(px) = render_with(true, &[], None, Some((tile.clone(), draw(0))), None, None) else {
        return;
    };
    // The view is centred on (250 000, 250 000) at 1 px per 1000 DBU: the marker is 50 px left
    // of and below the centre, at (78, 178) with row 0 at the top.
    let yellow = |p: [u8; 4]| p[0] > 200 && p[1] > 200 && p[2] < 80;
    let (cx, cy) = (78, 178);
    // The outline at the edge of the 12 px box and the cross through its centre.
    assert!(
        yellow(pixel(&px, cx - 5, cy)),
        "{:?}",
        pixel(&px, cx - 5, cy)
    );
    assert!(
        yellow(pixel(&px, cx + 5, cy)),
        "{:?}",
        pixel(&px, cx + 5, cy)
    );
    assert!(
        yellow(pixel(&px, cx, cy)),
        "the cross: {:?}",
        pixel(&px, cx, cy)
    );
    // Nothing beyond the box.
    assert!(
        !yellow(pixel(&px, cx + 9, cy)),
        "{:?}",
        pixel(&px, cx + 9, cy)
    );
    // The rule kind off: nothing.
    let Some(off) = render_with(true, &[], None, Some((tile, draw(1 << 3))), None, None) else {
        return;
    };
    assert!(
        !yellow(pixel(&off, cx - 5, cy)),
        "{:?}",
        pixel(&off, cx - 5, cy)
    );
}

/// The hierarchy layer of a raster level, from the encoded tile through the fetch, the decode and
/// the draw: a bin that holds a selected cell has its hue at full strength with no outline (W1:
/// a cluster of outlined bins reads as a grid of the selection colour), a selected cell 8 pixels
/// across has an outline one pixel wide at half the selection colour, a bin outside the selection keeps its hue at the dim strength, and a bin
/// of a state without a selection is at the raster strength.
#[test]
fn a_selected_bin_of_a_raster_tile_is_drawn_as_selected_and_the_rest_dimmed_in_its_hue() {
    use sc_tiles::hier::{DIMMED, HBin, HCell, HierTile, SELECTED};
    // Bins of 8192 DBU (8 pixels), in the tile of the view's level that holds the centre (its
    // origin is the world origin, so the columns count from 0): bin (30, 30) at the centre, (27,
    // 30) and (25, 30) left of it.
    let bin = |col: i32, class: u8| HBin {
        at: [col, 30],
        class,
        cover: 255,
    };
    let tile = sc_tiles::hier::encode(&HierTile {
        id: Some(TileId { z: 0, x: 0, y: 0 }),
        // A selected cell of the vector path at close zoom, 8 pixels across: pixel 58 to 66.
        cells: vec![HCell {
            class: 1 | SELECTED,
            rect: [180_000, 245_760, 188_192, 253_952],
        }],
        bin: 8192,
        bins: vec![bin(25, 1), bin(27, 1 | DIMMED), bin(30, 1 | SELECTED)],
    })
    .expect("encode");
    let mut colors = vec![[0.0, 1.0, 0.0, 1.0]; 14];
    colors[0] = [0.0; 4];
    colors[13] = [1.0, 1.0, 0.0, 1.0];
    let draw = HierDraw {
        colors,
        dim: 0.6,
        fill_alpha: 0.42,
        raster_alpha: 0.72,
        min_px: 1.5,
        line_px: 1.0,
        layout_dim: [0.0; 4],
    };
    let Some(px) = render_with(false, &[], None, None, Some((tile, draw)), None) else {
        return;
    };
    // Bin (30, 30): x 245 760 to 253 952 is pixel 123.8 to 132, y 124 to 132.2 from the top.
    let inside = pixel(&px, 128, 128);
    assert!(
        inside[1] > 250 && inside[0] < 10 && inside[2] < 10,
        "the selected bin has its hue at full strength: {inside:?}"
    );
    let edge = pixel(&px, 124, 128);
    assert!(
        edge[1] > 250 && edge[0] < 10 && edge[2] < 10,
        "and no outline: {edge:?}"
    );
    // The selected cell keeps its hue at full strength inside the outline (H2: not a cell filled
    // with the selection colour).
    let cell = pixel(&px, 62, 128);
    assert!(
        cell[1] > 250 && cell[0] < 10 && cell[2] < 10,
        "the selected cell keeps its hue: {cell:?}"
    );
    // Its outline is one pixel wide and, at 8 pixels across, half the selection colour (faded in
    // from 4 to 12 pixels).
    let ring = pixel(&px, 58, 128);
    assert!(
        (100..160).contains(&ring[0]) && ring[1] > 250 && ring[2] < 20,
        "inside an outline of half the selection colour: {ring:?}"
    );
    let inner = pixel(&px, 59, 128);
    assert!(
        inner[1] > 250 && inner[0] < 10,
        "the outline is one pixel wide: {inner:?}"
    );
    // Bin (27, 30): pixel 99.2 to 107.4; bin (25, 30): pixel 82.8 to 91.
    let dimmed = pixel(&px, 103, 128);
    let full = pixel(&px, 87, 128);
    assert!(
        dimmed[1] > dimmed[0] + 40,
        "the dimmed bin keeps its hue: {dimmed:?}"
    );
    assert!(
        full[1] > dimmed[1] + 20 && full[0] < dimmed[0],
        "the dimmed bin is weaker than one at full strength: {dimmed:?} {full:?}"
    );
}

/// Pumps the window's model of `c` until `done` holds (the answers of the served view arrive on
/// the session threads).
fn settle(
    c: &mut crate::model::Connected,
    what: &str,
    done: impl Fn(&crate::model::Connected) -> bool,
) {
    crate::testwait::until(what, || {
        let now = c.now();
        c.hier.touch(now);
        c.pump();
        done(c).then_some(())
    });
}

/// Plans the view of `c` at `cam` with the hierarchy group of the state of the server (and the
/// placement when `placement`) and fetches its tiles from the served view; returns the plan once
/// every tile of the hierarchy group in it is loaded.
fn served_hier_plan(
    c: &mut crate::model::Connected,
    cam: &super::Camera,
    ppp: f64,
    placement: bool,
) -> super::Plan {
    let name = crate::hier::tilelayer::group_name(&c.hier).expect("a coloured or selected state");
    c.core.set_lazy(HIER_GROUP, Some(&name));
    if placement {
        c.core.set_groups(&[sc_tiles::PLACEMENT, HIER_GROUP]);
    } else {
        c.core.set_groups(&[HIER_GROUP]);
    }
    let view = [f64::from(SIZE); 2];
    let mut t = 0;
    crate::testwait::until(&format!("the tiles of {name}"), || {
        t += 1;
        let now = f64::from(t) * 0.005;
        c.core.poll(now);
        let plan = c.core.plan(cam, view, ppp, now);
        let hier: Vec<_> = plan
            .draws
            .iter()
            .filter(|d| d.group == HIER_GROUP)
            .collect();
        if !hier.is_empty()
            && hier
                .iter()
                .all(|d| c.core.loaded(HIER_GROUP, d.source).is_some())
        {
            return Some(plan);
        }
        None
    })
}

/// Draws the plan of `c` at `cam` and `ppp` physical pixels a point with the canvas's own paint
/// callback (`canvas::tile_callback`, with the hierarchy layer of `canvas::hier_draw`) in the
/// theme of `ctx`, over the grey of the target.
fn draw_served(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    c: &mut crate::model::Connected,
    ctx: &egui::Context,
    cam: &super::Camera,
    plan: &super::Plan,
    ppp: f32,
) -> Vec<u8> {
    let hier = crate::canvas::hier_draw(c, ctx, f64::from(ppp));
    assert!(hier.is_some(), "the canvas draws the hierarchy layer");
    let cb = crate::canvas::tile_callback(
        c,
        ctx,
        plan,
        (cam, [0.0; 2], [SIZE as f32; 2]),
        f64::from(ppp),
        (None, None, hier, None),
    );
    paint(device, queue, &cb, ppp)
}

/// The pixel at the centre of the cell `r` (DBU) for the camera `cam` at `ppp`.
fn centre_px(r: [i32; 4], cam: &super::Camera, ppp: f64) -> (u32, u32) {
    let k = cam.scale * ppp;
    let half = f64::from(SIZE) / 2.0;
    let x = half + (f64::midpoint(f64::from(r[0]), f64::from(r[2])) - cam.center[0]) * k;
    let y = half - (f64::midpoint(f64::from(r[1]), f64::from(r[3])) - cam.center[1]) * k;
    (x as u32, y as u32)
}

fn near(p: [u8; 4], c: egui::Color32) -> bool {
    [c.r(), c.g(), c.b()]
        .iter()
        .zip(&p[..3])
        .all(|(a, b)| a.abs_diff(*b) <= 3)
}

/// W1 through the real selection path: a hierarchy is coloured by depth and selected through
/// `Hier` (the tree's click: the `view.select` command of a served view, its answer, the group
/// `hier-<digest>` fetched from the server, decoded and drawn with what the canvas draws the layer
/// with). At the size of a cell at 353% on CVA6 at 2 pixels a point (6 by 12 pixels), the cells
/// of the selected hierarchy keep their hue at full strength, not the selection colour (white in
/// the dark theme), and the cells of the other hierarchy keep their hue, dimmed. Without colours a
/// selected cell keeps the cell colour of the placement.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one scene through the served view, in order"
)]
fn a_hierarchy_selected_in_the_tree_keeps_the_hue_of_its_cells_on_the_canvas() {
    use sc_tiles::hier::{DIMMED, SELECTED};
    let Some((device, queue)) = device_or_skip() else {
        return;
    };
    let (mut c, _dir, _running) =
        crate::timing::tests::connected_with(sc_server::testing::write_hier_checkpoint);
    settle(&mut c, "the top", |c| c.hier.top.is_some());
    assert!(c.hier.colour_depth_from("1"));
    settle(&mut c, "the colours of depth 1", |c| {
        c.hier.colours.colours.len() == 2
    });
    let node = |c: &crate::model::Connected, path: &str| {
        c.hier
            .colours
            .colours
            .iter()
            .find(|r| r.path == path)
            .map_or_else(|| panic!("{path} is coloured"), |r| r.node)
    };
    let (blk, rest) = (node(&c, "blk"), node(&c, "rest"));
    c.hier.click(blk, false);
    settle(&mut c, "the selection", |c| {
        c.hier.colours.selection == vec![blk]
    });

    let ctx = egui::Context::default();
    ctx.set_theme(egui::Theme::Dark);
    crate::view_style::install(&ctx, &[]);
    let style = crate::view_style::overlay_style(&ctx);
    let cell_colour = sc_render::style_for(&ctx)
        .object(sc_render::ObjectRole::Cell)
        .stroke
        .color;
    assert_eq!(
        style.selection,
        egui::Color32::WHITE,
        "the dark theme selects in white"
    );
    // 0.03 points a DBU at 2 pixels a point: a cell of 100 by 200 DBU is 6 by 12 pixels.
    let ppp = 2.0;
    let cam = super::Camera {
        center: [1350.0, 1100.0],
        scale: 0.03,
    };
    let plan = served_hier_plan(&mut c, &cam, ppp, true);
    let cells: Vec<sc_tiles::hier::HCell> = plan
        .draws
        .iter()
        .filter(|d| d.group == HIER_GROUP)
        .filter_map(|d| c.core.loaded(HIER_GROUP, d.source))
        .flat_map(|l| l.hier.as_ref().map(|h| h.cells.clone()).unwrap_or_default())
        .collect();
    let selected = cells
        .iter()
        .find(|x| x.class & SELECTED != 0)
        .expect("a cell of the selected hierarchy in the served tile");
    let dimmed = cells
        .iter()
        .find(|x| x.class & DIMMED != 0 && x.class & 15 != 0)
        .expect("a coloured cell outside the selection in the served tile");
    let px = draw_served(&device, &queue, &mut c, &ctx, &cam, &plan, ppp as f32);
    // The hue of a coloured node: the slot of its row in the state of the server.
    let hue = |n: u32| {
        let slot = c
            .hier
            .colours
            .colours
            .iter()
            .find(|r| r.node == n)
            .expect("a coloured row")
            .slot;
        style.series.hier[usize::from(slot)]
    };
    let (x, y) = centre_px(selected.rect, &cam, ppp);
    let at = pixel(&px, x, y);
    assert!(
        near(at, hue(blk)),
        "the selected cell at ({x}, {y}) has its hue {:?} at full strength, not the selection colour: {at:?}",
        hue(blk)
    );
    let (x, y) = centre_px(dimmed.rect, &cam, ppp);
    let at = pixel(&px, x, y);
    let h = hue(rest);
    let bare = pixel(&px, 2, 2);
    assert!(
        !near(at, h) && !near(at, egui::Color32::WHITE) && at != bare,
        "the cell of the other hierarchy keeps its hue, dimmed: {at:?} (hue {h:?}, no cell {bare:?})"
    );

    // No colours: the selected cells keep the cell colour of the placement.
    c.hier.clear_all();
    settle(&mut c, "no colours", |c| c.hier.colours.colours.is_empty());
    assert_eq!(c.hier.colours.selection, vec![blk], "the selection stays");
    let plan = served_hier_plan(&mut c, &cam, ppp, true);
    let px = draw_served(&device, &queue, &mut c, &ctx, &cam, &plan, ppp as f32);
    let (x, y) = centre_px(selected.rect, &cam, ppp);
    let at = pixel(&px, x, y);
    assert!(
        near(at, cell_colour),
        "an uncoloured selected cell keeps the cell colour {cell_colour:?}: {at:?}"
    );
}

/// The end-to-end test of a raster level: a design of 25 201 cells (so level 0 of the hierarchy
/// layer is a raster) is coloured by depth and `blk` selected through `Hier`; the tile of
/// `sc_cmd_view::hier::tile` comes from the served view as bytes, goes through the fetch and the decode
/// of the core and is drawn. The tile holds bins, the bins over `blk` are drawn in its hue at full
/// strength (not the selection colour) and those over `rest` in its hue, dimmed.
#[test]
fn a_served_raster_tile_draws_the_selected_bins_in_their_hue_and_dims_the_rest() {
    let Some((device, queue)) = device_or_skip() else {
        return;
    };
    let (mut c, _dir, _running) = crate::timing::tests::connected_with(|d: &std::path::Path| {
        sc_server::testing::write_hier_checkpoint_with(d, 12_600)
    });
    settle(&mut c, "the top", |c| c.hier.top.is_some());
    assert!(c.hier.colour_depth_from("1"));
    settle(&mut c, "the colours of depth 1", |c| {
        c.hier.colours.colours.len() == 2
    });
    let row = |c: &crate::model::Connected, path: &str| {
        c.hier
            .colours
            .colours
            .iter()
            .find(|r| r.path == path)
            .cloned()
            .unwrap_or_else(|| panic!("{path} is coloured"))
    };
    let (blk, rest) = (row(&c, "blk"), row(&c, "rest"));
    c.hier.click(blk.node, false);
    settle(&mut c, "the selection", |c| {
        c.hier.colours.selection == vec![blk.node]
    });

    let ctx = egui::Context::default();
    ctx.set_theme(egui::Theme::Dark);
    crate::view_style::install(&ctx, &[]);
    let style = crate::view_style::overlay_style(&ctx);
    // The whole design (30 000 by 102 000 DBU) in the view at one pixel a point.
    let ppp = 1.0;
    let cam = super::Camera {
        center: [15_000.0, 51_000.0],
        scale: 0.002,
    };
    let plan = served_hier_plan(&mut c, &cam, ppp, true);
    let bins: usize = plan
        .draws
        .iter()
        .filter(|d| d.group == HIER_GROUP)
        .filter_map(|d| c.core.loaded(HIER_GROUP, d.source))
        .map(|l| l.hier.as_ref().map_or(0, |h| h.bins.len()))
        .sum();
    assert!(bins > 0, "the served tile of this level is a raster");
    let px = draw_served(&device, &queue, &mut c, &ctx, &cam, &plan, ppp as f32);
    // The hue of a coloured node: the slot of its row in the state of the server.
    let hue = |n: u32| {
        let slot = c
            .hier
            .colours
            .colours
            .iter()
            .find(|r| r.node == n)
            .expect("a coloured row")
            .slot;
        style.series.hier[usize::from(slot)]
    };
    let (x, y) = centre_px(blk.bbox.expect("a box"), &cam, ppp);
    let at = pixel(&px, x, y);
    assert!(
        near(at, hue(blk.node)),
        "a selected bin at ({x}, {y}) has the hue {:?} of blk at full strength: {at:?}",
        hue(blk.node)
    );
    let (x, y) = centre_px(rest.bbox.expect("a box"), &cam, ppp);
    let at = pixel(&px, x, y);
    let h = hue(rest.node);
    let bare = pixel(&px, 2, 2);
    assert!(
        !near(at, h) && !near(at, egui::Color32::WHITE) && at != bare,
        "a bin of rest keeps its hue, dimmed: {at:?} (hue {h:?}, no cell {bare:?})"
    );
}

/// The mean colour of the pixels of `px` at least `margin` pixels inside the target.
fn mean_rgb(px: &[u8], margin: u32) -> [f64; 3] {
    let mut sum = [0.0; 3];
    let mut n = 0.0;
    for y in margin..SIZE - margin {
        for x in margin..SIZE - margin {
            let p = pixel(px, x, y);
            for k in 0..3 {
                sum[k] += f64::from(p[k]);
            }
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

fn dist(a: [f64; 3], c: egui::Color32) -> f64 {
    let b = [c.r(), c.g(), c.b()].map(f64::from);
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

/// A served view of 25 201 cells side by side (level 0 of the hierarchy layer is a raster, level
/// 1 a vector level), coloured by depth 1 with `blk` selected in the tree. Returns the view, the
/// rows of `blk` and `rest`, and the context of the dark theme.
fn packed_selected() -> (
    crate::model::Connected,
    tempfile::TempDir,
    sc_server::testing::Running,
    crate::hier::wire::ColourRow,
    crate::hier::wire::ColourRow,
    egui::Context,
) {
    let (mut c, dir, running) = crate::timing::tests::connected_with(|d: &std::path::Path| {
        sc_server::testing::write_hier_checkpoint_packed(d, 12_600)
    });
    settle(&mut c, "the top", |c| c.hier.top.is_some());
    assert!(c.hier.colour_depth_from("1"));
    settle(&mut c, "the colours of depth 1", |c| {
        c.hier.colours.colours.len() == 2
    });
    let row = |c: &crate::model::Connected, path: &str| {
        c.hier
            .colours
            .colours
            .iter()
            .find(|r| r.path == path)
            .cloned()
            .unwrap_or_else(|| panic!("{path} is coloured"))
    };
    let (blk, rest) = (row(&c, "blk"), row(&c, "rest"));
    c.hier.click(blk.node, false);
    settle(&mut c, "the selection", |c| {
        c.hier.colours.selection == vec![blk.node]
    });
    let ctx = egui::Context::default();
    ctx.set_theme(egui::Theme::Dark);
    crate::view_style::install(&ctx, &[]);
    (c, dir, running, blk, rest, ctx)
}

/// The plan at `near` while only the raster tiles of the plan at `far` are loaded: the raster is
/// drawn under the finer level that is still on its way, as on the screen while zooming in or
/// while the plan is cut to a coarser level. Returns the camera at `centre` with bins of `bin_px`
/// pixels, and its plan.
fn raster_under(
    c: &mut crate::model::Connected,
    far: &super::Camera,
    centre: [f64; 2],
    bin_px: f64,
    ppp: f64,
    placement: bool,
) -> (super::Camera, super::Plan) {
    let plan = served_hier_plan(c, far, ppp, placement);
    let bin = plan
        .draws
        .iter()
        .filter(|d| d.group == HIER_GROUP)
        .filter_map(|d| c.core.loaded(HIER_GROUP, d.source))
        .find_map(|l| {
            l.hier
                .as_ref()
                .filter(|h| !h.bins.is_empty())
                .map(|h| h.bin)
        })
        .expect("the far level is a raster");
    let near = super::Camera {
        center: centre,
        scale: bin_px / f64::from(bin) / ppp,
    };
    // One plan, no poll: the finer tiles are asked for and the loaded raster is drawn for them.
    let plan = c.core.plan(&near, [f64::from(SIZE); 2], ppp, 100.0);
    let hier: Vec<_> = plan
        .draws
        .iter()
        .filter(|d| d.group == HIER_GROUP)
        .collect();
    assert!(
        !hier.is_empty(),
        "the raster is drawn under the finer level"
    );
    for d in hier {
        let l = c
            .core
            .loaded(HIER_GROUP, d.source)
            .expect("a loaded raster");
        assert!(
            l.hier.as_ref().is_some_and(|h| !h.bins.is_empty()),
            "the tile drawn is a raster: {:?}",
            d.source
        );
    }
    (near, plan)
}

/// W1 on the screen colour: with `blk` selected in the tree, the mean drawn colour over its cluster
/// is close to its hue at full strength, not the selection colour (white in the dark theme), at a
/// raster level with bins of 12 pixels (CVA6 at 283% on a screen of 2 pixels a point) and at a
/// vector level with cells of 6 by 12 pixels. Drawn with the canvas's own paint callback; the tree
/// selection leaves no cell pick and no net highlight for the canvas to draw over it.
#[test]
fn the_cluster_of_a_selected_hierarchy_reads_in_its_hue_at_a_raster_and_at_a_vector_level() {
    let Some((device, queue)) = device_or_skip() else {
        return;
    };
    let (mut c, _dir, _running, blk, _rest, ctx) = packed_selected();
    assert!(
        c.pick.is_none() && c.highlight.is_none(),
        "a hierarchy selected in the tree leaves no other highlight on the canvas"
    );
    let style = crate::view_style::overlay_style(&ctx);
    let slot = c
        .hier
        .colours
        .colours
        .iter()
        .find(|r| r.node == blk.node)
        .expect("blk is coloured")
        .slot;
    let hue = style.series.hier[usize::from(slot)];
    let white = style.selection;
    let ppp = 2.0;
    // The middle of blk (cells 0 to 12 600: x 0 to 10 000, y 1 000 to 26 200).
    let centre = [5_000.0, 13_600.0];
    let far = super::Camera {
        center: [5_000.0, 26_000.0],
        scale: 0.002,
    };
    let (near, plan) = raster_under(&mut c, &far, centre, 12.0, ppp, true);
    let half = f64::from(SIZE) / 2.0 / (near.scale * ppp);
    assert!(
        half < 4_000.0,
        "the view of the raster ({half} DBU from the centre) is inside blk"
    );
    let px = draw_served(&device, &queue, &mut c, &ctx, &near, &plan, ppp as f32);
    let m = mean_rgb(&px, 8);
    assert!(
        dist(m, hue) <= 0.25 * dist([hue.r(), hue.g(), hue.b()].map(f64::from), white),
        "raster, bins of 12 pixels: the mean {m:?} over blk is its hue {hue:?}, not white"
    );

    // 0.03 points a DBU at 2 pixels a point: a cell of 100 by 200 DBU is 6 by 12 pixels.
    let cam = super::Camera {
        center: centre,
        scale: 0.03,
    };
    let plan = served_hier_plan(&mut c, &cam, ppp, true);
    let vector = plan
        .draws
        .iter()
        .filter(|d| d.group == HIER_GROUP)
        .filter_map(|d| c.core.loaded(HIER_GROUP, d.source))
        .all(|l| {
            l.hier
                .as_ref()
                .is_some_and(|h| h.bins.is_empty() && !h.cells.is_empty())
        });
    assert!(
        vector,
        "the level at 6 by 12 pixels a cell is a vector level"
    );
    let px = draw_served(&device, &queue, &mut c, &ctx, &cam, &plan, ppp as f32);
    let m = mean_rgb(&px, 8);
    assert!(
        dist(m, hue) <= 0.25 * dist([hue.r(), hue.g(), hue.b()].map(f64::from), white),
        "vector, cells of 6 by 12 pixels: the mean {m:?} over blk is its hue {hue:?}, not white"
    );
}

/// W3: under a selection, the cells of another coloured hierarchy are dimmed the same at every
/// level. The mean drawn colour over `rest` (cells side by side, so a bin of it is covered whole)
/// is the same at a raster level and at a vector level, and it is dimmed: neither its hue at full
/// strength nor the bare canvas. Drawn with the canvas's own paint callback, the placement off.
#[test]
fn a_hierarchy_outside_the_selection_is_dimmed_the_same_at_a_raster_and_at_a_vector_level() {
    let Some((device, queue)) = device_or_skip() else {
        return;
    };
    let (mut c, _dir, _running, _blk, rest, ctx) = packed_selected();
    let style = crate::view_style::overlay_style(&ctx);
    let slot = c
        .hier
        .colours
        .colours
        .iter()
        .find(|r| r.node == rest.node)
        .expect("rest is coloured")
        .slot;
    let hue = style.series.hier[usize::from(slot)];
    let ppp = 2.0;
    // The middle of rest (cells 12 601 to 25 200: y 26 200 to 51 400).
    let centre = [5_000.0, 38_800.0];
    let far = super::Camera {
        center: [5_000.0, 26_000.0],
        scale: 0.002,
    };
    let (near, plan) = raster_under(&mut c, &far, centre, 12.0, ppp, false);
    let px = draw_served(&device, &queue, &mut c, &ctx, &near, &plan, ppp as f32);
    let raster = mean_rgb(&px, 8);
    let cam = super::Camera {
        center: centre,
        scale: 0.03,
    };
    let plan = served_hier_plan(&mut c, &cam, ppp, false);
    let px = draw_served(&device, &queue, &mut c, &ctx, &cam, &plan, ppp as f32);
    let vector = mean_rgb(&px, 8);
    let gap = (0..3)
        .map(|k| (raster[k] - vector[k]).abs())
        .fold(0.0, f64::max);
    assert!(
        gap <= 3.0,
        "rest is dimmed the same at both levels: raster {raster:?}, vector {vector:?}"
    );
    assert!(
        dist(vector, hue) > 20.0,
        "rest is dimmed, not its hue {hue:?} at full strength: {vector:?}"
    );
    let grey = egui::Color32::from_gray(128);
    assert!(
        dist(raster, grey) > 10.0,
        "rest is drawn, not the bare canvas: {raster:?}"
    );
}

/// The way to a sharp view (the measurement below).
struct Settle {
    /// Frames and milliseconds until the first sharp frame.
    sharp_frames: usize,
    sharp_ms: f64,
    /// The requests to the source before the first sharp frame (that frame asks for the
    /// ancestors).
    sharp_requests: u64,
    /// Milliseconds until nothing more is asked for (the ancestors are in too).
    idle_ms: f64,
    /// The share of the view drawn from each level in the first frame (the placement group).
    first: std::collections::BTreeMap<u8, f64>,
}

/// The share of the view of `view_px` pixels that the draws of the placement group of `plan`
/// cover, per level of the tile drawn.
fn level_shares(plan: &super::Plan, view_px: [u32; 2]) -> std::collections::BTreeMap<u8, f64> {
    let total = f64::from(view_px[0]) * f64::from(view_px[1]);
    let mut m = std::collections::BTreeMap::new();
    for d in plan.draws.iter().filter(|d| d.group == sc_tiles::PLACEMENT) {
        let a =
            f64::from((d.clip[2] - d.clip[0]).max(0)) * f64::from((d.clip[3] - d.clip[1]).max(0));
        *m.entry(d.source.z).or_insert(0.0) += a / total;
    }
    m
}

/// Frames at `cam` until the view is sharp and nothing is asked for (the measurement below).
#[allow(clippy::disallowed_methods, reason = "its result is wall time")]
fn settle_view(
    frame: &mut impl FnMut(&mut Core, &super::Camera) -> (super::Plan, usize, u64),
    core: &mut Core,
    cam: &super::Camera,
    view_px: [u32; 2],
) -> Settle {
    let t = std::time::Instant::now();
    let mut first = None;
    let mut sharp: Option<(usize, f64, u64)> = None;
    let asked = core.pyramid().requested;
    for n in 1.. {
        let before = core.pyramid().requested - asked;
        let (plan, _, _) = frame(core, cam);
        if first.is_none() {
            first = Some(level_shares(&plan, view_px));
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if plan.sharp && sharp.is_none() {
            sharp = Some((n, ms, before));
        }
        let (queued, flying) = core.pyramid().fetcher.counts();
        // Idle is judged a frame after the sharp one, which may have asked for the ancestors.
        if let Some((sharp_frames, sharp_ms, sharp_requests)) = sharp
            && n > sharp_frames
            && queued == 0
            && flying == 0
        {
            return Settle {
                sharp_frames,
                sharp_ms,
                sharp_requests,
                idle_ms: ms,
                first: first.unwrap_or_default(),
            };
        }
        assert!(t.elapsed().as_secs() < 600, "not sharp after ten minutes");
    }
    unreachable!()
}

/// The whole die of a served design with every group on, through the real core and pipeline on
/// the adapter of the machine: the memory the tiles take once the view is sharp, the time of a
/// cached frame, the time to the first sharp view and to the end of its requests (the ancestors
/// come after), and the frames and time until the view is sharp again after a pan of one view
/// and back and after a zoom in of one level and out, with the share of the view each level
/// draws in the first frame after them. A measurement, not a check: it runs only
/// when asked for by name, against the server named in `SC_TILE_BENCH_URL` (`http://host:port`
/// of `siliconcraft serve`), and prints one JSON line. `SC_TILE_BENCH_FRAMES` frames are timed (60 when
/// not set); `SC_TILE_BENCH_CAP` sets the cap of the cache in bytes (the cap of the machine when
/// not set), so a client can be held at the level of another.
#[test]
#[ignore = "a measurement against a running server"]
#[allow(
    clippy::too_many_lines,
    clippy::disallowed_methods,
    reason = "one measurement, set up in order; its result is the wall time of a frame"
)]
fn measure_the_whole_die_with_every_group() {
    let env_num = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
    };
    let url = std::env::var("SC_TILE_BENCH_URL").expect("SC_TILE_BENCH_URL");
    let frames = env_num("SC_TILE_BENCH_FRAMES").unwrap_or(60);
    let Some((device, queue)) = super::offscreen::device() else {
        panic!("no wgpu adapter");
    };
    // The adapter `device` takes: the default request of the default instance.
    let adapter = block_on(
        wgpu::Instance::default().request_adapter(&wgpu::RequestAdapterOptions::default()),
    )
    .ok()
    .map(|a| a.get_info());
    let target = sc_tiles::http::Target::parse(&url).expect("an http:// or unix: URL");
    let meta = crate::client::Api::new(target.clone())
        .meta()
        .expect("the metadata of the server");
    let source: Arc<dyn TileSource> = Arc::new(super::HttpSource::new(target));
    let cap = env_num("SC_TILE_BENCH_CAP")
        .unwrap_or_else(|| super::cache_budget(super::installed_memory()));
    let mut core = Core::new(
        source,
        meta.clone(),
        sc_tiles::http::CLIENT_CONNECTIONS,
        cap,
        crate::testwait::repaint(),
    );
    let mut groups = vec![sc_tiles::PLACEMENT];
    groups.extend(meta.groups.iter().copied());
    core.set_groups(&groups);
    // A window of 1280 by 800 points at two pixels a point, the die fitted with a margin.
    let (w, h, ppp) = (2560u32, 1600u32, 2.0f64);
    let world = meta.world;
    let side = world.side() as f64;
    let die = meta.die.unwrap_or([
        f64::from(world.origin[0]),
        f64::from(world.origin[1]),
        f64::from(world.origin[0]) + side,
        f64::from(world.origin[1]) + side,
    ]);
    let cam = super::Camera {
        center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
        scale: 0.95 * (f64::from(w) / (die[2] - die[0])).min(f64::from(h) / (die[3] - die[1]))
            / ppp,
    };
    let view = [f64::from(w), f64::from(h)];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut resources = CallbackResources::default();
    resources.insert(GpuState::new(&device, &queue, format));
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view_t = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let screen = ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: ppp as f32,
    };
    let rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(w as f32 / ppp as f32, h as f32 / ppp as f32),
    );
    let start = std::time::Instant::now();
    // One frame as the window draws it: take what arrived, plan, upload and paint.
    let mut frame = |core: &mut Core, cam: &super::Camera| -> (super::Plan, usize, u64) {
        let now = start.elapsed().as_secs_f64();
        core.poll(now);
        let plan = core.plan(cam, view, ppp, now);
        let cb = TileCallback {
            world,
            die: meta.die.map(|d| d.map(|v| v as i64)),
            work: core.take_gpu_work(),
            draws: plan.draws.clone(),
            scale: (cam.scale * ppp) as f32,
            ppp: ppp as f32,
            hatch: 0.3,
            view: [w as f32, h as f32],
            vis: Visibility {
                mask: [true; SLOTS],
                tech_on: meta.groups.iter().copied().collect(),
                tech_off: std::collections::BTreeSet::default(),
                signal: true,
                power: true,
                obstructions: true,
                pick_mask: [true; SLOTS],
                unpick: std::collections::BTreeSet::default(),
                unpick_kinds: std::collections::BTreeSet::default(),
            },
            placement: [style([0.2, 0.3, 0.4, 0.3], [0.9, 0.6, 0.1, 1.0]); SLOTS],
            tech: Vec::new(),
            unknown: sc_render::GeometryStyle::outline(egui::Color32::WHITE),
            routing: meta.tech_routing.clone(),
            sizes: meta.sizes.clone(),
            ctree: None,
            drc: None,
            hier: None,
            route: None,
            center: cam.center,
            origin_px: [0.0, 0.0],
        };
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let _ = cb.prepare(&device, &queue, &screen, &mut enc, &mut resources);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("frame"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view_t,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                })
                .forget_lifetime();
            let info = egui::PaintCallbackInfo {
                viewport: rect,
                clip_rect: rect,
                pixels_per_point: ppp as f32,
                screen_size_px: [w, h],
            };
            cb.paint(info, &mut pass, &resources);
        }
        queue.submit([enc.finish()]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let gpu = resources.get::<GpuState>().expect("the state");
        (plan, gpu.resident, gpu.gpu_bytes)
    };
    let settle = settle_view(&mut frame, &mut core, &cam, [w, h]);
    let mut times = Vec::with_capacity(frames);
    let (mut plan, mut resident, mut gpu_bytes) = frame(&mut core, &cam);
    for _ in 0..frames {
        let t = std::time::Instant::now();
        (plan, resident, gpu_bytes) = frame(&mut core, &cam);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let q = |p: f64| times[((times.len() - 1) as f64 * p).round() as usize];
    let mem = core.memory();
    let (wire, requests) = (
        core.pyramid().fetcher.wire_bytes(),
        core.pyramid().requested,
    );
    // A pan of one view to the right and back, then a zoom in of one level and out.
    let mut right = cam;
    right.center[0] += f64::from(w) / (cam.scale * ppp);
    let _ = settle_view(&mut frame, &mut core, &right, [w, h]);
    let pan_back = settle_view(&mut frame, &mut core, &cam, [w, h]);
    let mut closer = cam;
    closer.scale *= 2.0;
    let _ = settle_view(&mut frame, &mut core, &closer, [w, h]);
    let zoom = settle_view(&mut frame, &mut core, &cam, [w, h]);
    println!(
        "{}",
        serde_json::json!({
            "cid": meta.cid,
            "groups": groups.len(),
            "view_px": [w, h],
            "level": plan.z,
            "reduced": plan.reduced,
            "reduced_note": super::reduced_note(&plan),
            "draws": plan.draws.len(),
            "installed_memory": super::installed_memory(),
            "cache_cap": mem.cap,
            "cache_bytes": mem.cache_bytes,
            "cache_entries": mem.entries,
            "decoded_cpu_bytes": mem.decoded_cpu_bytes,
            "compressed_bytes": mem.compressed_bytes,
            "wire_bytes": wire,
            "requests": requests,
            "gpu_resident": resident,
            "gpu_bytes": gpu_bytes,
            "settle_ms": settle.sharp_ms,
            "idle_ms": settle.idle_ms,
            "sharp_requests": settle.sharp_requests,
            "frame_ms_median": q(0.5),
            "frame_ms_p95": q(0.95),
            "frames": times.len(),
            "pan_back_frames": pan_back.sharp_frames,
            "pan_back_ms": pan_back.sharp_ms,
            "pan_back_first_frame_share_by_level": pan_back.first,
            "zoom_out_frames": zoom.sharp_frames,
            "zoom_out_ms": zoom.sharp_ms,
            "zoom_out_first_frame_share_by_level": zoom.first,
            "adapter": adapter.as_ref().map(|a| a.name.clone()),
            "backend": adapter.as_ref().map(|a| format!("{:?}", a.backend)),
        })
    );
}

/// A raster of every level: stripes and diagonals, a hole and a full block, so a frame has
/// gradients, flat runs and the edges of a cluster.
fn raster_levels() -> sc_tiles::Raster {
    let n = sc_tiles::RASTER;
    let mut c = vec![0u8; sc_tiles::RASTER_LEN];
    for y in 0..n {
        for x in 0..n {
            let q = if (200..260).contains(&x) && (180..300).contains(&y) {
                0
            } else if (300..340).contains(&x) && (40..120).contains(&y) {
                15
            } else {
                (x / 5 + y / 7 + (x ^ y) % 3) % 16
            };
            c[y * n + x] = (q * 17) as u8;
        }
    }
    let c: Box<[u8; sc_tiles::RASTER_LEN]> = c.into_boxed_slice().try_into().expect("the length");
    sc_tiles::Raster::from_coverage(&c)
}

/// Draws [`raster_levels`] as the instance raster of every tile at `cam`; the pixels, the
/// resident tiles and their bytes on the GPU.
fn render_raster(cam: &super::Camera) -> Option<(Vec<u8>, usize, u64)> {
    let (device, queue) = device_or_skip()?;
    let world = World {
        origin: [0, 0],
        log2_side: 20,
        zmax: 6,
    };
    let layout = sc_tiles::encode(&Tile {
        id: TileId { z: 0, x: 0, y: 0 },
        vectors: vec![],
        rasters: vec![(Layer::placement(Kind::Instances), raster_levels())],
        labels: vec![],
    });
    // Cells of 3000 DBU: their outline shows from two pixels, so the edges of the clusters are
    // drawn at the scales of the test.
    let sizes = vec![(Layer::NONE, Kind::Instances, [3000, 3000])];
    let meta = ClientMeta {
        dbu_per_micron: None,
        cid: CID.into(),
        world,
        die: None,
        groups: vec![sc_tiles::PLACEMENT],
        tech: Vec::new(),
        tech_cut: Vec::new(),
        tech_dir: Vec::new(),
        tech_routing: Vec::new(),
        tech_kinds: Vec::new(),
        sizes: sizes.clone(),
        counts: Vec::new(),
        group_bytes: Vec::new(),
        notes: Vec::new(),
    };
    let src = Src {
        layout,
        ct: Vec::new(),
        drc: Vec::new(),
        hier: Vec::new(),
        route: Vec::new(),
    };
    let mut core = Core::new(Arc::new(src), meta, 2, 1 << 26, crate::testwait::repaint());
    let view = [f64::from(SIZE); 2];
    let mut plan = core.plan(cam, view, 1.0, 0.0);
    let mut t = 0;
    crate::testwait::until("the sharp raster tiles", || {
        t += 1;
        core.poll(f64::from(t));
        plan = core.plan(cam, view, 1.0, f64::from(t));
        plan.sharp.then_some(())
    });
    assert!(
        plan.sharp && !plan.draws.is_empty(),
        "the raster tiles are loaded"
    );
    let mut st = style([0.2, 0.3, 0.4, 0.3], [0.9, 0.6, 0.1, 1.0]);
    st.boost = 1.5;
    let cb = TileCallback {
        world,
        die: None,
        work: core.take_gpu_work(),
        draws: plan.draws.clone(),
        scale: cam.scale as f32,
        ppp: 1.0,
        hatch: 0.3,
        view: [SIZE as f32; 2],
        vis: Visibility {
            mask: [true; SLOTS],
            tech_on: std::collections::BTreeSet::default(),
            tech_off: std::collections::BTreeSet::default(),
            signal: true,
            power: true,
            obstructions: false,
            pick_mask: [true; SLOTS],
            unpick: std::collections::BTreeSet::default(),
            unpick_kinds: std::collections::BTreeSet::default(),
        },
        placement: [st; SLOTS],
        tech: Vec::new(),
        unknown: sc_render::GeometryStyle::outline(egui::Color32::WHITE),
        routing: Vec::new(),
        sizes,
        ctree: None,
        drc: None,
        hier: None,
        route: None,
        center: cam.center,
        origin_px: [0.0, 0.0],
    };
    Some(paint_state(&device, &queue, &cb, 1.0))
}

/// The cameras of the raster test: samples larger than a pixel at the finest level (also across
/// the corner of four tiles, where each clamps to its edge), about a pixel each, and smaller than
/// a pixel at the root, each off the sample grid.
const RASTER_CAMERAS: [(&str, [f64; 2], f64); 4] = [
    ("zoomed", [5_000.5, 7_000.25], 0.1),
    ("edge", [16_383.7, 32_770.2], 0.1),
    ("level", [300_001.3, 410_007.7], 0.001_31),
    ("root", [512_003.0, 498_017.0], 0.000_3),
];

/// The stored image of a raster camera (the folder of the crate is read at run time: a cloned
/// test binary keeps the folder it was compiled in).
fn raster_image_path(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("src/tiles/testdata")
        .join(format!("raster-{name}.png"))
}

/// The RGBA pixels of a PNG of [`SIZE`] square.
fn read_png(path: &std::path::Path) -> Vec<u8> {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .expect("a PNG");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut buf).expect("a frame");
    assert_eq!((info.width, info.height), (SIZE, SIZE));
    assert_eq!(info.color_type, png::ColorType::Rgba);
    buf.truncate(info.buffer_size());
    buf
}

/// Writes RGBA pixels of [`SIZE`] square as a PNG.
fn write_png(path: &std::path::Path, px: &[u8]) {
    let file = std::fs::File::create(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), SIZE, SIZE);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().expect("a header");
    w.write_image_data(px).expect("the pixels");
}

/// A raster drawn from its 4-bit texture gives the pixels of the stored images, which were drawn
/// from the one-byte texture and the linear sampler on lavapipe. `SC_UI_BLESS_RENDER=1` writes
/// them instead.
#[test]
fn a_raster_tile_draws_the_pixels_of_its_stored_images() {
    let mut bad = Vec::new();
    for (name, center, scale) in RASTER_CAMERAS {
        let cam = super::Camera { center, scale };
        let Some((px, _, _)) = render_raster(&cam) else {
            eprintln!("no adapter: skipped");
            return;
        };
        let path = raster_image_path(name);
        if std::env::var_os("SC_UI_BLESS_RENDER").is_some() {
            write_png(&path, &px);
            continue;
        }
        let want = read_png(&path);
        let diff: Vec<(usize, u8)> = px
            .iter()
            .zip(&want)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, (a, b))| (i, a.abs_diff(*b)))
            .collect();
        if let Some(first) = diff.first() {
            let (x, y) = ((first.0 / 4) as u32 % SIZE, (first.0 / 4) as u32 / SIZE);
            bad.push(format!(
                "{name}: {} channels differ, at most by {}, first at ({x}, {y}): {:?} for {:?}",
                diff.len(),
                diff.iter().map(|d| d.1).max().unwrap_or(0),
                pixel(&px, x, y),
                pixel(&want, x, y),
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("; "));
}

/// A raster tile takes half a byte a sample on the GPU: a texel of `R8Uint` holds two levels.
#[test]
fn a_raster_texture_holds_half_a_byte_a_sample() {
    let cam = super::Camera {
        center: [300_001.3, 410_007.7],
        scale: 0.001_31,
    };
    let Some((_, resident, bytes)) = render_raster(&cam) else {
        eprintln!("no adapter: skipped");
        return;
    };
    assert!(resident > 0);
    // One raster and no vectors in every tile.
    assert_eq!(bytes, (resident * sc_tiles::RASTER_LEN / 2) as u64);
}

/// The tiles of a placement scene of vectors: every tile has the features that meet it.
struct SceneSrc {
    world: World,
    features: Vec<(Layer, u64, [i32; 4])>,
}

impl TileSource for SceneSrc {
    fn get(&self, _: &str, _: u16, id: TileId) -> Result<Option<Vec<u8>>, String> {
        let b = id.bounds(&self.world);
        let mut vectors: Vec<(Layer, Vec<Feature>)> = Vec::new();
        for (layer, object, rect) in &self.features {
            let meets = i64::from(rect[0]) < b[2]
                && i64::from(rect[2]) > b[0]
                && i64::from(rect[1]) < b[3]
                && i64::from(rect[3]) > b[1];
            if !meets {
                continue;
            }
            let f = Feature {
                layer: *layer,
                object: *object,
                rect: *rect,
            };
            match vectors.iter_mut().find(|v| v.0 == *layer) {
                Some(v) => v.1.push(f),
                None => vectors.push((*layer, vec![f])),
            }
        }
        vectors.sort_by_key(|v| v.0);
        Ok((!vectors.is_empty()).then(|| {
            sc_tiles::encode(&Tile {
                id,
                vectors,
                rasters: vec![],
                labels: vec![],
            })
        }))
    }
}

/// The scene of the I/O cells test: a macro, a row of three pads and a cell, one pixel for 1000
/// DBU. The rectangles, by layer.
const IO_SCENE: [(Kind, [i32; 4]); 5] = [
    (Kind::Macros, [400_000, 420_000, 470_000, 520_000]),
    (Kind::IoCells, [500_000, 420_000, 530_000, 520_000]),
    (Kind::IoCells, [540_000, 420_000, 570_000, 520_000]),
    (Kind::IoCells, [580_000, 420_000, 610_000, 520_000]),
    (Kind::Instances, [400_000, 560_000, 440_000, 580_000]),
];

/// Draws [`IO_SCENE`] with the styles of the scheme (`dark` theme) through the real pipeline.
fn render_io_cells(dark: bool) -> Option<(Vec<u8>, sc_render::RenderStyle)> {
    let (device, queue) = device_or_skip()?;
    let world = World {
        origin: [0, 0],
        log2_side: 20,
        zmax: 6,
    };
    let features = IO_SCENE
        .iter()
        .enumerate()
        .map(|(i, (kind, rect))| {
            (
                Layer::placement(*kind),
                (2u64 << 56) | (i as u64 + 1),
                *rect,
            )
        })
        .collect();
    let meta = ClientMeta {
        dbu_per_micron: None,
        cid: CID.into(),
        world,
        die: None,
        groups: vec![sc_tiles::PLACEMENT],
        tech: Vec::new(),
        tech_cut: Vec::new(),
        tech_dir: Vec::new(),
        tech_routing: Vec::new(),
        tech_kinds: Vec::new(),
        sizes: Vec::new(),
        counts: Vec::new(),
        group_bytes: Vec::new(),
        notes: Vec::new(),
    };
    let mut core = Core::new(
        Arc::new(SceneSrc { world, features }),
        meta,
        2,
        1 << 26,
        crate::testwait::repaint(),
    );
    let cam = super::Camera {
        center: [512_000.0, 512_000.0],
        scale: 0.001,
    };
    let view = [f64::from(SIZE); 2];
    let mut plan = core.plan(&cam, view, 1.0, 0.0);
    let mut t = 0;
    crate::testwait::until("the sharp tiles", || {
        t += 1;
        core.poll(f64::from(t));
        plan = core.plan(&cam, view, 1.0, f64::from(t));
        (plan.sharp && !plan.draws.is_empty()).then_some(())
    });
    assert!(plan.sharp && !plan.draws.is_empty(), "the tiles are loaded");
    let style = crate::view_style::resolve(&[], dark, crate::view_style::LayerScheme::Generated);
    let cb = TileCallback {
        world,
        die: None,
        work: core.take_gpu_work(),
        draws: plan.draws.clone(),
        scale: cam.scale as f32,
        ppp: 1.0,
        hatch: 0.3,
        view: [SIZE as f32; 2],
        vis: Visibility {
            mask: [true; SLOTS],
            tech_on: std::collections::BTreeSet::default(),
            tech_off: std::collections::BTreeSet::default(),
            signal: true,
            power: true,
            obstructions: false,
            pick_mask: [true; SLOTS],
            unpick: std::collections::BTreeSet::default(),
            unpick_kinds: std::collections::BTreeSet::default(),
        },
        placement: super::gpu::placement_styles(&style),
        tech: Vec::new(),
        unknown: sc_render::GeometryStyle::outline(egui::Color32::WHITE),
        routing: Vec::new(),
        sizes: Vec::new(),
        ctree: None,
        drc: None,
        hier: None,
        route: None,
        center: cam.center,
        origin_px: [0.0, 0.0],
    };
    Some((paint(&device, &queue, &cb, 1.0), style))
}

/// The stored image of the I/O cells picture.
fn io_cells_image_path(dark: bool) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("src/tiles/testdata")
        .join(if dark {
            "io-cells-dark.png"
        } else {
            "io-cells-light.png"
        })
}

/// The I/O cells layer through the real pipeline on the software adapter: a pad is drawn as a
/// macro is (an outline of its own, the canvas colour inside, dots in the outline colour) in the
/// colour of the I/O cell role, not in the colour of a macro, and not as an instance. The pixels
/// are those of the stored image of the theme (`SC_UI_BLESS_RENDER=1` writes them).
#[test]
fn io_cells_are_drawn_as_dotted_cells_in_a_colour_of_their_own() {
    use sc_render::ObjectRole;
    for dark in [true, false] {
        let Some((px, style)) = render_io_cells(dark) else {
            eprintln!("no adapter: skipped");
            return;
        };
        // The screen position of the left edge of a rectangle: x = 128 + (X - 512000) / 1000, the
        // middle row of its height.
        let cam = super::Camera {
            center: [512_000.0, 512_000.0],
            scale: 0.001,
        };
        let edge = |r: [i32; 4]| {
            let (x, _) = centre_px([r[0], r[1], r[0], r[1]], &cam, 1.0);
            let (_, y) = centre_px(r, &cam, 1.0);
            (x, y)
        };
        let outline = |kind: usize| {
            let (x, y) = edge(IO_SCENE[kind].1);
            // The outline is 1.5 pixels: the pixel on the border and the next one.
            [pixel(&px, x, y), pixel(&px, x + 1, y)]
        };
        let block = style.object(ObjectRole::Block).stroke.color;
        let io = style.object(ObjectRole::Io).stroke.color;
        assert_ne!(block, io);
        for pad in 1..=3 {
            assert!(
                outline(pad).iter().any(|p| near(*p, io)),
                "dark {dark}: pad {pad} has the outline of the I/O cell colour: {:?} for {io:?}",
                outline(pad)
            );
            assert!(
                !outline(pad).iter().any(|p| near(*p, block)),
                "dark {dark}: pad {pad} is not drawn in the macro colour"
            );
        }
        assert!(
            outline(0).iter().any(|p| near(*p, block)),
            "dark {dark}: the macro keeps its colour: {:?} for {block:?}",
            outline(0)
        );
        // Inside a pad is the canvas colour with the dots of the pattern; the canvas colour shows
        // between the dots, so the rows and cells below do not.
        let (cx, cy) = centre_px(IO_SCENE[1].1, &cam, 1.0);
        let inside: Vec<[u8; 4]> = (0..40)
            .flat_map(|dy| (0..20).map(move |dx| (dx, dy)))
            .map(|(dx, dy)| pixel(&px, cx - 10 + dx, cy - 20 + dy))
            .collect();
        assert!(
            inside.iter().any(|p| near(*p, style.background)),
            "dark {dark}: the fill of a pad is the canvas colour"
        );
        // A dot is a pixel that is not the canvas colour and lies nearer to the colour of the
        // cell than to the canvas.
        let nearer = |p: &[u8; 4]| {
            let d = |c: egui::Color32| {
                (0..3)
                    .map(|i| (f64::from(p[i]) - f64::from([c.r(), c.g(), c.b()][i])).powi(2))
                    .sum::<f64>()
            };
            d(io) < d(style.background)
        };
        assert!(
            inside.iter().any(nearer),
            "dark {dark}: the dots of a pad are in its colour"
        );
        let path = io_cells_image_path(dark);
        if std::env::var_os("SC_UI_BLESS_RENDER").is_some() {
            write_png(&path, &px);
            continue;
        }
        let want = read_png(&path);
        let differ = px.iter().zip(&want).filter(|(a, b)| a != b).count();
        assert_eq!(
            differ, 0,
            "dark {dark}: {differ} channels differ from the stored image"
        );
    }
}

/// The route map: cells of the encoded tile go through the fetch, the decode, the mode and the
/// bins of the rule check, and are drawn in the heat hue, as strong as their value over the
/// largest one. The picture of each theme is compared with the stored one
/// (`SC_UI_BLESS_RENDER=1` writes them); the rest of the checks do not need it.
#[test]
fn the_route_map_draws_its_cells_as_strong_as_their_use_and_the_images_do_not_change() {
    use crate::kit::overlay::heat::HeatView;
    use sc_tiles::heat::{ALL_LAYERS, HeatMode, HeatTile};
    for dark in [true, false] {
        // Four cells of 30 000 DBU (30 px) in a row: use 0, 50, 100 and 200 percent
        // on one layer (capacity 40 000 DBU of track in each).
        let cap = 40_000u64 << 8;
        let tile = HeatTile {
            id: None,
            layers: 1,
            factor: 1,
            has_cap: true,
            first: [0, 0],
            xs: vec![130_000, 160_000, 190_000, 220_000, 250_000],
            ys: vec![230_000, 270_000],
            cells: vec![[0, 0], [1, 0], [2, 0], [3, 0]],
            demand: vec![0, 20_000, 40_000, 80_000],
            cap: vec![cap; 4],
            over: vec![0, 0, 0, 40_000 << 8],
        };
        let bytes = sc_tiles::heat::encode(&tile);
        let style = crate::view_style::overlay_tokens(dark);
        let rgb = |c: egui::Color32| c.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0);
        let draw = DrcDraw {
            colors: Vec::new(),
            hidden: 0,
            alert: rgb(style.heat[0]),
            max_bin: 2000.0,
            min_px: 0.0,
            line_px: 0.0,
            layout_dim: [0.0; 4],
            warm: rgb(style.heat[1]),
            scale: crate::kit::overlay::heat::scale_of(HeatMode::Use),
        };
        let view = HeatView {
            mode: HeatMode::Use,
            mask: ALL_LAYERS,
        };
        let Some(px) = render_with(false, &[], None, None, None, Some((bytes, draw, view))) else {
            eprintln!("no adapter: skipped");
            return;
        };
        // 1 px = 1000 DBU, the view is centred on (250 000, 250 000): x 145 000, the middle of the
        // first cell, is at 23 px, and y 265 000 at row 113, clear of the clock tree.
        let at = |i: u32| pixel(&px, 23 + 30 * i, 113);
        let away = |p: [u8; 4], q: [u8; 4]| {
            (0..3)
                .map(|k| i32::from(p[k]).abs_diff(i32::from(q[k])))
                .sum::<u32>()
        };
        let empty = pixel(&px, 10, 10);
        // Use 0 is not drawn (no cell with no value); the others get stronger with their use.
        assert!(
            away(at(0), empty) < 6,
            "a cell with no use is not drawn: {:?} {empty:?}",
            at(0)
        );
        let (a1, a2, a3) = (away(at(1), empty), away(at(2), empty), away(at(3), empty));
        assert!(a1 > 10 && a2 > a1 && a3 > a2, "dark {dark}: {a1} {a2} {a3}");
        // The scale turns at full use: 50 % is nearer the cool hue than the warm one, 100 % and
        // 200 % are nearer the warm one.
        let [c, w] = [style.heat[0], style.heat[1]].map(|h| {
            let [r, g, b, _] = h.to_srgba_unmultiplied();
            [r, g, b]
        });
        let dist = |p: [u8; 4], h: [u8; 3]| {
            (0..3)
                .map(|k| i32::from(p[k]).abs_diff(i32::from(h[k])))
                .sum::<u32>()
        };
        assert!(dist(at(1), c) < dist(at(1), w), "dark {dark}: 50 % is cool");
        assert!(
            dist(at(2), w) < dist(at(2), c),
            "dark {dark}: 100 % is warm"
        );
        assert!(
            dist(at(3), w) < dist(at(2), w),
            "dark {dark}: 200 % is warmer"
        );
        // The cells abut: no gap between the second and third cell (the edge between the second and
        // the third cell is at x 190 000, pixel 68).
        for x in [67, 68] {
            let edge = pixel(&px, x, 113);
            assert!(
                away(edge, empty) > 10,
                "a gap between cells at {x}: {edge:?}"
            );
        }
        let path = route_image_path(dark);
        if std::env::var_os("SC_UI_BLESS_RENDER").is_some() {
            write_png(&path, &px);
            continue;
        }
        let want = read_png(&path);
        let differ = px.iter().zip(&want).filter(|(a, b)| a != b).count();
        assert_eq!(
            differ, 0,
            "dark {dark}: {differ} channels differ from the stored image"
        );
    }
}

fn route_image_path(dark: bool) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("src/tiles/testdata")
        .join(format!(
            "route-map-{}.png",
            if dark { "dark" } else { "light" }
        ))
}

/// A served design with a stored route of two nets on a grid of 4 by 4 cells over its die, and no
/// recorded capacity (a route read from guides has none): the route map draws its demand.
fn write_routed(dir: &std::path::Path) -> std::path::PathBuf {
    use sc_route::groute::{Groute, GrouteGrid, GrouteLayer};
    let mut db = sc_server::testing::layered_fixture_db(dir);
    let edges: Vec<i64> = (0..=4).map(|i| i * 2500).collect();
    let mut g = Groute::new(GrouteGrid {
        xs: edges.clone(),
        ys: edges,
        layers: vec![
            GrouteLayer {
                name: "met1".into(),
                horizontal: true,
            },
            GrouteLayer {
                name: "met2".into(),
                horizontal: false,
            },
        ],
        pin_layer: -1,
        capacity: None,
    });
    g.push(
        0,
        &[(0, 1, 0, 3), (1, 2, 0, 3)],
        &[(0, 2, 1)],
        &[(0, 1), (3, 1)],
    );
    g.push(1, &[(0, 2, 0, 2), (1, 1, 1, 3)], &[], &[(0, 2), (2, 2)]);
    let mut t = db.begin();
    t.set_extension(Arc::new(g)).unwrap();
    let _ = t.commit("route");
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&db, facts).unwrap();
    let path = dir.join("routed.sckpt");
    craft_db::checkpoint::write(&db, hash, "test", facts, &path).unwrap();
    path
}

/// The headless snapshot connects to a served design the way the window does, switches an overlay
/// on through the Layers tab and draws the planned tiles with the paint callback of the canvas: the
/// route map changes the picture of the placement, each layer and mode is its own picture, a layer
/// the route lacks and a mode it cannot show are refused with what is wrong, and the picture of
/// each theme is the stored one (`SC_UI_BLESS_RENDER=1` writes them).
#[test]
fn a_served_design_is_drawn_headless_with_an_overlay_over_its_placement() {
    use crate::snapshot::{Look, Options, Overlay, render as snap};
    use craft_ui_adapter::theme::Brightness;
    if device_or_skip().is_none() {
        eprintln!("no adapter: skipped");
        return;
    }
    for brightness in [Brightness::MediumDark, Brightness::Light] {
        let dark = brightness.label();
        let (mut c, _dir, _running) = crate::timing::tests::connected_with(write_routed);
        let o = |overlay| Options {
            size: [SIZE, SIZE],
            look: Look {
                brightness,
                ..Look::default()
            },
            overlay,
        };
        let route = |layers: &[&str]| Overlay::Route {
            mode: sc_tiles::heat::HeatMode::Demand,
            layers: layers.iter().map(|l| (*l).to_owned()).collect(),
        };
        let plain = snap(&mut c, &o(Overlay::None)).unwrap();
        let both = snap(&mut c, &o(route(&[]))).unwrap();
        let met1 = snap(&mut c, &o(route(&["met1"]))).unwrap();
        let met2 = snap(&mut c, &o(route(&["met2"]))).unwrap();
        let differ = |a: &crate::snapshot::Image, b: &crate::snapshot::Image| {
            a.rgba.iter().zip(&b.rgba).filter(|(x, y)| x != y).count()
        };
        assert!(
            differ(&plain, &both) > 1000,
            "the route map is drawn: dark {dark}"
        );
        assert!(
            differ(&both, &met1) > 100,
            "met2 is missing from met1 alone"
        );
        assert!(
            differ(&both, &met2) > 100,
            "met1 is missing from met2 alone"
        );
        assert!(differ(&met1, &met2) > 100, "each layer is its own picture");
        // The picture is the die fitted to the picture: the corner outside it is the canvas.
        assert_eq!(&plain.rgba[..4], &both.rgba[..4]);
        let e = snap(&mut c, &o(route(&["met9"]))).unwrap_err();
        assert_eq!(
            e, "the route has no layer met9; it has met1, met2",
            "dark {dark}"
        );
        let e = snap(
            &mut c,
            &o(Overlay::Route {
                mode: sc_tiles::heat::HeatMode::Use,
                layers: Vec::new(),
            }),
        )
        .unwrap_err();
        assert!(e.contains("no capacity recorded"), "{e}");
        let path = snapshot_image_path(brightness);
        if std::env::var_os("SC_UI_BLESS_RENDER").is_some() {
            write_png(&path, &both.rgba);
            continue;
        }
        let want = read_png(&path);
        let diff = both.rgba.iter().zip(&want).filter(|(a, b)| a != b).count();
        assert_eq!(
            diff, 0,
            "dark {dark}: {diff} channels differ from the stored image"
        );
    }
}

/// A picture is one frame, so it has every tile of a view with more of them than may wait for an
/// answer of the GPU, also right after another picture.
#[test]
fn a_picture_with_more_tiles_than_the_outbox_holds_is_whole() {
    use crate::snapshot::{Look, Options, Overlay, render as snap};
    if device_or_skip().is_none() {
        eprintln!("no adapter: skipped");
        return;
    }
    let o = Options {
        size: [SIZE, SIZE],
        look: Look {
            preset: Some("All".to_owned()),
            ..Look::default()
        },
        overlay: Overlay::None,
    };
    let (mut c, _dir, _running) = crate::timing::tests::connected_with(write_routed);
    let whole = snap(&mut c, &o).unwrap();
    let (mut c, _dir, _running) = crate::timing::tests::connected_with(write_routed);
    c.core.set_outbox_max(0);
    for turn in ["first", "second"] {
        assert_eq!(snap(&mut c, &o).unwrap(), whole, "{turn}");
    }
}

/// The views of one design are drawn in one session, each as the picture of its preset, and the
/// facts say what a page needs: the die in microns and in the pixels where the outline is, the
/// colours of the layers a view shows, and what the build left out.
#[test]
fn the_views_of_a_served_design_are_written_with_their_facts() {
    use crate::snapshot::{FACTS, Look, Options, Overlay, VIEWS, render as snap, write_views};
    if device_or_skip().is_none() {
        eprintln!("no adapter: skipped");
        return;
    }
    let (mut c, _dir, _running) = crate::timing::tests::connected_with(write_routed);
    let out = tempfile::tempdir().unwrap();
    let dir = out.path().join("made/on/demand");
    let o = Options {
        size: [SIZE, SIZE],
        look: Look::default(),
        overlay: Overlay::None,
    };
    write_views(&mut c, &o, &VIEWS, &dir).unwrap();
    let facts: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(FACTS)).unwrap()).unwrap();
    let mut pictures = Vec::new();
    for (view, said) in VIEWS.iter().zip(facts["views"].as_array().unwrap()) {
        assert_eq!(said["name"], view.name);
        let picture = read_png(&dir.join(said["file"].as_str().unwrap()));
        let mut one = o.clone();
        one.look.preset = Some(view.preset.to_owned());
        assert_eq!(
            picture,
            snap(&mut c, &one).unwrap().rgba,
            "{} is the picture of its preset",
            view.name
        );
        pictures.push(picture);
    }
    assert_ne!(pictures[0], pictures[1]);
    assert_ne!(pictures[1], pictures[2]);
    // The die is fitted with the margin of the picture.
    let die = c.core.meta().die.unwrap();
    let dbu = f64::from(c.core.meta().dbu_per_micron.unwrap());
    for i in 0..4 {
        assert_eq!(facts["die"]["dbu"][i].as_f64().unwrap(), die[i]);
        assert_eq!(facts["die"]["um"][i].as_f64().unwrap(), die[i] / dbu);
    }
    let px: Vec<f64> = (0..4)
        .map(|i| facts["die"]["px"][i].as_f64().unwrap())
        .collect();
    let wide = (px[2] - px[0]).max(px[3] - px[1]);
    assert!((wide - f64::from(SIZE) * 0.96).abs() < 1e-6, "{px:?}");
    // The outline is where the facts say: the pixel at the middle of the left side is not the
    // background, which the corner of the picture is.
    let row = f64::midpoint(px[1], px[3]) as usize;
    let at = (row * SIZE as usize + px[0] as usize) * 4;
    assert_ne!(pictures[2][at..at + 4], pictures[2][..4]);
    // The placement view shows no technology layer; the routing view names its metals.
    let layers = |v: usize, group: &str| -> Vec<String> {
        facts["views"][v]["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["group"] == group)
            .map(|l| {
                let color = l["color"].as_str().unwrap();
                assert!(color.len() == 7 && color.starts_with('#'), "{color}");
                l["name"].as_str().unwrap().to_owned()
            })
            .collect()
    };
    assert_eq!(layers(0, "technology"), Vec::<String>::new());
    assert!(layers(0, "placement").contains(&"Instances".to_owned()));
    assert_eq!(layers(1, "technology"), ["M1", "M2"]);
    // The design has signal wires only, so the power view has nothing to name.
    assert_eq!(layers(2, "technology"), Vec::<String>::new());
    // The notes are the ones of the archive.
    let notes = &c.core.meta().notes;
    assert!(
        !notes.is_empty(),
        "the fixture has something without geometry"
    );
    assert_eq!(facts["notes"].as_array().unwrap().len(), notes.len());
    assert_eq!(facts["notes"][0]["code"], notes[0].code);
    assert_eq!(facts["notes"][0]["text"], notes[0].text);
}

fn snapshot_image_path(brightness: craft_ui_adapter::theme::Brightness) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("src/tiles/testdata")
        .join(format!(
            "snapshot-route-{}.png",
            brightness.label().to_lowercase().replace(' ', "-")
        ))
}

/// A picture is the frame of the window in its theme and scheme: `snapshot::render` in a theme
/// gives the pixels of `snapshot::frame` in a context made as the window makes it
/// (`theme::apply`), so the one function draws both; each of the four themes is its own picture,
/// and so is each colour scheme of the layers.
#[test]
fn a_snapshot_is_the_frame_of_the_window_in_its_theme_and_each_theme_and_scheme_differs() {
    use crate::snapshot::{Look, Options, Overlay, frame, render as snap};
    use crate::view_style::LayerScheme;
    use craft_ui_adapter::theme::{self, Brightness};
    if device_or_skip().is_none() {
        eprintln!("no adapter: skipped");
        return;
    }
    let (mut c, _dir, _running) = crate::timing::tests::connected_with(write_routed);
    let size = [SIZE, SIZE];
    let overlay = Overlay::Route {
        mode: sc_tiles::heat::HeatMode::Demand,
        layers: Vec::new(),
    };
    let mut seen: Vec<(Brightness, Vec<u8>)> = Vec::new();
    for brightness in Brightness::ALL {
        let look = Look {
            brightness,
            ..Look::default()
        };
        let o = Options {
            size,
            look,
            overlay: overlay.clone(),
        };
        let picture = snap(&mut c, &o).unwrap();
        // The window's context: the theme through the adapter, the scheme of the Layers panel.
        let ctx = egui::Context::default();
        theme::apply(&ctx, brightness);
        crate::kit::install(&ctx, theme::tokens(brightness));
        crate::view_style::set_scheme(&ctx, LayerScheme::Generated);
        let window = frame(&mut c, &ctx, size).unwrap();
        assert_eq!(picture, window, "{}", brightness.label());
        // The canvas has a dark and a light look (`view_style` resolves its tokens by the
        // darkness of the theme), so the pictures of two themes of one darkness are the same.
        let dark = |b: Brightness| matches!(b, Brightness::Dark | Brightness::MediumDark);
        for (other, px) in seen.iter().filter(|(o, _)| dark(*o) != dark(brightness)) {
            assert_ne!(
                &picture.rgba,
                px,
                "{} and {} are one picture",
                brightness.label(),
                other.label()
            );
        }
        seen.push((brightness, picture.rgba));
    }
    // A scheme changes the colours of the layers: the picture of the placement and the tiles.
    let with = |scheme| Options {
        size,
        look: Look {
            scheme,
            preset: Some("All".to_owned()),
            ..Look::default()
        },
        overlay: Overlay::None,
    };
    let generated = snap(&mut c, &with(LayerScheme::Generated)).unwrap();
    let classic = snap(&mut c, &with(LayerScheme::Classic)).unwrap();
    assert_ne!(generated.rgba, classic.rgba, "a scheme is its own picture");
    // The preset is the Layers tab: None shows no layer, All shows the wires.
    let mut none = with(LayerScheme::Generated);
    none.look.preset = Some("None".to_owned());
    let none = snap(&mut c, &none).unwrap();
    assert_ne!(none.rgba, generated.rgba, "a preset is its own picture");
    // A preset the Layers tab does not have is refused with the names there are.
    let mut bad = with(LayerScheme::Generated);
    bad.look.preset = Some("Nonesuch".to_owned());
    let e = snap(&mut c, &bad).unwrap_err();
    assert!(
        e.starts_with("no preset Nonesuch; there are All, None"),
        "{e}"
    );
}
