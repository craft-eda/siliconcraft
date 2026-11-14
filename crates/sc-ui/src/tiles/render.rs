//! The clock tree layer through the real pipeline on a software adapter: the core plans, fetches
//! and caches the layout tile and the clock tree tile, the paint callback uploads them and draws
//! them in the order of the plan into a texture, and the pixels are read back. A machine without
//! an adapter (no Vulkan or Metal) skips the test, so it runs where a software adapter exists
//! (`VK_ICD_FILENAMES` pointing at lavapipe).

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use egui_wgpu::wgpu;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use sc_tiles::ctree::{CtreeTile, Point, Segment};
use sc_tiles::{Feature, Kind, Layer, Tile, TileId, World};

use super::gpu::{CtreeDraw, DrcDraw, GpuState, HierDraw, LayerStyle, SLOTS, TileCallback};
use super::source::TileSource;
use super::{CTREE_GROUP, ClientMeta, Core, DRC_GROUP, HIER_GROUP, Visibility};

const SIZE: u32 = 256;
const CID: &str = "cc";

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter =
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    // The strict default limits, as the window asks for them: a uniform offset must be a multiple
    // of 256, so a stride that is not (the panic of a real device) fails here too.
    block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default(),
        ..wgpu::DeviceDescriptor::default()
    }))
    .ok()
}

/// The device, or none where there is no adapter: a skip on a developer machine. Where `CI` is
/// set (the dev shell of `cargo xtask ci` has a software Vulkan adapter) a missing adapter is a
/// failure, so the test can never pass without checking anything there.
fn device_or_skip() -> Option<(wgpu::Device, wgpu::Queue)> {
    let d = device();
    assert!(
        d.is_some() || std::env::var_os("CI").is_none(),
        "no wgpu adapter in CI: the render test would check nothing"
    );
    d
}

struct Src {
    layout: Vec<u8>,
    ct: Vec<u8>,
    drc: Vec<u8>,
    hier: Vec<u8>,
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
    render_with(with_layer, hidden, selection, None, None)
}

/// [`render`] with the rule check layer: the bytes of its marker tile and its draw.
#[allow(clippy::too_many_lines, reason = "one scene, set up in order")]
fn render_with(
    with_layer: bool,
    hidden: &[u32],
    selection: Option<(u32, Vec<[u32; 2]>)>,
    drc: Option<(Vec<u8>, DrcDraw)>,
    hier: Option<(Vec<u8>, HierDraw)>,
) -> Option<Vec<u8>> {
    let (device, queue) = device_or_skip()?;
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
    };
    let (drc_bytes, drc_draw) = drc.unzip();
    let (hier_bytes, hier_draw) = hier.unzip();
    let mut core = Core::new(
        Arc::new(Src {
            layout,
            ct,
            drc: drc_bytes.unwrap_or_default(),
            hier: hier_bytes.unwrap_or_default(),
        }),
        meta,
        2,
        1 << 26,
        Arc::new(|| {}),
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
    core.set_groups(&groups);
    core.set_ctree_build(Some(1));
    // 1 px = 1000 DBU: the view is 256 000 DBU across, centred on the elbow.
    let cam = super::Camera {
        center: [250_000.0, 250_000.0],
        scale: 0.001,
    };
    let view = [f64::from(SIZE); 2];
    let mut plan = core.plan(&cam, view, 1.0, 0.0);
    for t in 1..2000 {
        core.poll(f64::from(t));
        plan = core.plan(&cam, view, 1.0, f64::from(t));
        let mut has = |g: u16| {
            plan.draws
                .iter()
                .any(|d| d.group == g && core.loaded(g, d.source).is_some())
        };
        if has(sc_tiles::PLACEMENT)
            && has(CTREE_GROUP)
            && (drc_draw.is_none() || has(DRC_GROUP))
            && (hier_draw.is_none() || has(HIER_GROUP))
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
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
        center: cam.center,
        origin_px: [0.0, 0.0],
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut resources = CallbackResources::default();
    resources.insert(GpuState::new(&device, &queue, format));
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view_t = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let screen = ScreenDescriptor {
        size_in_pixels: [SIZE, SIZE],
        pixels_per_point: 1.0,
    };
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
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.5,
                            g: 0.5,
                            b: 0.5,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        let rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SIZE as f32, SIZE as f32));
        let info = egui::PaintCallbackInfo {
            viewport: rect,
            clip_rect: rect,
            pixels_per_point: 1.0,
            screen_size_px: [SIZE, SIZE],
        };
        cb.paint(info, &mut pass, &resources);
    }
    let bytes_per_row = SIZE * 4;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(bytes_per_row * SIZE),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(SIZE),
            },
        },
        wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let data = slice.get_mapped_range().expect("mapped").to_vec();
    Some(data)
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
    };
    let Some(px) = render_with(true, &[], None, Some((tile.clone(), draw(0))), None) else {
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
    let Some(off) = render_with(true, &[], None, Some((tile, draw(1 << 3))), None) else {
        return;
    };
    assert!(
        !yellow(pixel(&off, cx - 5, cy)),
        "{:?}",
        pixel(&off, cx - 5, cy)
    );
}

/// The hierarchy layer of a raster level, from the encoded tile through the fetch, the decode and
/// the draw: a bin that holds a selected cell has its hue at full strength inside an outline of
/// the selection colour, a bin outside the selection keeps its hue at the dim strength, and a bin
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
    let Some(px) = render_with(false, &[], None, None, Some((tile, draw))) else {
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
        edge[0] > 240 && edge[1] > 240 && edge[2] < 20,
        "and the outline of the selection colour: {edge:?}"
    );
    // The selected cell keeps its hue at full strength inside the outline (H2: not a cell filled
    // with the selection colour).
    let cell = pixel(&px, 62, 128);
    assert!(
        cell[1] > 250 && cell[0] < 10 && cell[2] < 10,
        "the selected cell keeps its hue: {cell:?}"
    );
    let ring = pixel(&px, 58, 128);
    assert!(
        ring[0] > 240 && ring[1] > 240 && ring[2] < 20,
        "inside the outline of the selection colour: {ring:?}"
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
