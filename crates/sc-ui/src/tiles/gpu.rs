//! wgpu drawing through egui-wgpu paint callbacks.
//!
//! One instance buffer per vector tile layer and one R8 texture per raster tile layer, uploaded
//! once. The camera is a uniform per draw: the tile origin minus the camera centre is computed
//! in f64 on the CPU, the rectangles are f32 relative to their tile origin.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    reason = "buffer sizes, tile counts and pixel rectangles between bounded integers and f32"
)]

use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use egui_wgpu::wgpu::util::DeviceExt;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use sc_tiles::{Feature, Kind, RASTER, RASTER_LEN, Tile, TileId, World};

use super::{Draw, GpuWork, Loaded, Residency, instance_rect};

/// The drawable kinds in paint order. Every technology layer of a kind is drawn as one.
pub const ORDER: [Kind; SLOTS] = [
    Kind::Rows,
    Kind::Blockages,
    Kind::Instances,
    Kind::Pins,
    Kind::IoPins,
    Kind::Obstructions,
    Kind::Wires,
    Kind::Vias,
];

/// The number of drawn kinds.
pub const SLOTS: usize = 8;

/// The vectors and the raster of one kind in a tile, the technology layers of the kind merged.
fn of_kind(tile: &Tile, kind: Kind) -> (Vec<Feature>, Option<Box<[u8; RASTER_LEN]>>) {
    let mut feats = Vec::new();
    for (l, f) in &tile.vectors {
        if l.kind == kind {
            feats.extend_from_slice(f);
        }
    }
    let mut raster: Option<Box<[u8; RASTER_LEN]>> = None;
    for (l, r) in &tile.rasters {
        if l.kind != kind {
            continue;
        }
        match &mut raster {
            None => raster = Some(r.clone()),
            Some(m) => m
                .iter_mut()
                .zip(r.iter())
                .for_each(|(a, b)| *a = (*a).max(*b)),
        }
    }
    (feats, raster)
}

/// How one layer is drawn, all colours straight RGBA from the tokens of the active scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerStyle {
    /// The outline (and the cross of a cut, and the colour of a raster).
    pub stroke: [f32; 4],
    /// The fill of a rectangle.
    pub fill: [f32; 4],
    /// The colour of the pattern.
    pub pattern_color: [f32; 4],
    /// The pattern, as [`sc_render::FillPattern::ALL`] numbers it.
    pub pattern: u32,
    /// A cut: outline and cross, no fill and no pattern.
    pub cut: bool,
    /// The weight of the pattern lines: 0 fine, 1 normal, 2 heavy.
    pub tier: u32,
    /// Gain of the coverage of a raster.
    pub boost: f32,
}

/// The pattern number the shader uses.
#[must_use]
pub fn pattern_number(p: sc_render::FillPattern) -> u32 {
    sc_render::FillPattern::ALL
        .iter()
        .position(|x| *x == p)
        .map_or(0, |i| i as u32)
}

/// The colour of an egui colour as straight RGBA floats.
#[must_use]
pub fn rgba(c: egui::Color32) -> [f32; 4] {
    c.to_srgba_unmultiplied().map(|v| f32::from(v) / 255.0)
}

fn layer(g: &sc_render::GeometryStyle, boost: f32) -> LayerStyle {
    LayerStyle {
        stroke: rgba(g.stroke.color),
        fill: rgba(g.fill),
        pattern_color: rgba(g.pattern_color),
        pattern: pattern_number(g.pattern),
        cut: g.cut,
        tier: u32::from(g.tier),
        boost,
    }
}

/// A rectangle filled with the colour of its outline.
fn solid(g: &sc_render::GeometryStyle, boost: f32) -> LayerStyle {
    LayerStyle {
        fill: rgba(g.stroke.color),
        pattern: 0,
        cut: false,
        ..layer(g, boost)
    }
}

/// The look of `kind` on a technology layer whose style in the scheme is `g`: wires take the
/// whole style (translucent fill, the pattern of the routing direction, crisp outline), vias a
/// cut layer's outline and cross or a metal's outline and fill, obstructions the cross pattern,
/// pins a solid fill.
#[must_use]
pub fn tech_style(kind: Kind, g: &sc_render::GeometryStyle) -> LayerStyle {
    match kind {
        Kind::Pins => solid(g, 4.0),
        Kind::Obstructions => LayerStyle {
            pattern: pattern_number(sc_render::FillPattern::Cross),
            cut: false,
            ..layer(g, 1.5)
        },
        Kind::Vias if g.cut => layer(g, 4.0),
        Kind::Vias => LayerStyle {
            pattern: 0,
            ..layer(g, 4.0)
        },
        _ => layer(g, 2.0),
    }
}

/// The styles of the placement layers in [`ORDER`] from the object roles of the scheme: rows,
/// blockages (a backward diagonal pattern), instances, and the solid pins and I/O pins. The
/// slots of the technology kinds are not used for the placement group.
#[must_use]
pub fn placement_styles(style: &sc_render::RenderStyle) -> [LayerStyle; SLOTS] {
    use sc_render::{FillPattern, ObjectRole};
    let tint = |g: sc_render::GeometryStyle, alpha: f32| sc_render::GeometryStyle {
        fill: g.stroke.color.gamma_multiply(alpha),
        ..g
    };
    let rows = layer(&style.object(ObjectRole::Row), 3.0);
    let blockage = {
        let g = style.object(ObjectRole::Bound);
        sc_render::GeometryStyle {
            pattern: FillPattern::ReverseDiagonal,
            pattern_color: g.stroke.color,
            ..tint(g, 0.2)
        }
    };
    let instances = layer(&tint(style.object(ObjectRole::Cell), 0.18), 1.0);
    let pins = solid(&style.object(ObjectRole::Macro), 4.0);
    let io = solid(&style.object(ObjectRole::Timing), 4.0);
    let unused = layer(&style.unknown, 1.0);
    [
        rows,
        layer(&blockage, 1.5),
        instances,
        pins,
        io,
        unused,
        unused,
        unused,
    ]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    offset: [f32; 2],
    view: [f32; 2],
    scale: f32,
    tile_size: f32,
    phase: [f32; 2],
    stroke: [f32; 4],
    fill: [f32; 4],
    pcolor: [f32; 4],
    boost: f32,
    pattern: u32,
    flags: u32,
    tier: u32,
}

struct GpuLayer {
    slot: usize,
    instances: Option<(wgpu::Buffer, u32)>,
    raster: Option<wgpu::BindGroup>,
}

struct GpuTile {
    layers: Vec<GpuLayer>,
}

#[derive(Clone, Copy)]
struct Prepared {
    group: u16,
    source: TileId,
    layer: usize,
    raster: bool,
    uoffset: u32,
    clip: [i32; 4],
}

/// Everything the callbacks share, stored in the egui-wgpu callback resources.
pub struct GpuState {
    vector: wgpu::RenderPipeline,
    raster: wgpu::RenderPipeline,
    ubuf: wgpu::Buffer,
    ubuf_size: u64,
    ubind: wgpu::BindGroup,
    ulayout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    align: u64,
    res: Residency<GpuTile>,
    frame: Vec<Prepared>,
    /// Tiles resident on the GPU.
    pub resident: usize,
}

const UNIFORM: u64 = std::mem::size_of::<Uniform>() as u64;

fn make_ubuf(
    device: &wgpu::Device,
    ulayout: &wgpu::BindGroupLayout,
    size: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("tile uniforms"),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tile uniform bind"),
        layout: ulayout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buf,
                offset: 0,
                size: wgpu::BufferSize::new(UNIFORM),
            }),
        }],
    });
    (buf, bind)
}

impl GpuState {
    /// Creates the pipelines for a target format.
    #[must_use]
    pub fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> GpuState {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tiles"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let ulayout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tile uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(UNIFORM),
                },
                count: None,
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tile raster layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let vector_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tile vector layout"),
            bind_group_layouts: &[Some(&ulayout)],
            immediate_size: 0,
        });
        let raster_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tile raster layout"),
            bind_group_layouts: &[Some(&ulayout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let pipeline = |label,
                        layout: &wgpu::PipelineLayout,
                        vs: &str,
                        fs: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>]| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(vs),
                    buffers,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let vector = pipeline(
            "tile rects",
            &vector_layout,
            "vs_rect",
            "fs_rect",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4],
            })],
        );
        let raster = pipeline("tile rasters", &raster_layout, "vs_tile", "fs_raster", &[]);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tile sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(UNIFORM);
        let ubuf_size = align * 256;
        let (ubuf, ubind) = make_ubuf(device, &ulayout, ubuf_size);
        GpuState {
            vector,
            raster,
            ubuf,
            ubuf_size,
            ubind,
            ulayout,
            tex_layout,
            sampler,
            align,
            res: Residency::default(),
            frame: Vec::new(),
            resident: 0,
        }
    }

    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        world: &World,
        l: &Loaded,
    ) -> GpuTile {
        let b = l.id.bounds(world);
        let origin = [b[0], b[1]];
        let mut layers = Vec::new();
        for (slot, kind) in ORDER.iter().enumerate() {
            let (feats, raster) = of_kind(&l.tile, *kind);
            let feats = Some(&feats);
            let raster = raster.as_ref();
            if feats.is_none_or(Vec::is_empty) && raster.is_none() {
                continue;
            }
            let instances = feats.filter(|f| !f.is_empty()).map(|f| {
                let data: Vec<[f32; 4]> = f.iter().map(|x| instance_rect(x.rect, origin)).collect();
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tile instances"),
                    contents: bytemuck::cast_slice(&data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buf, data.len() as u32)
            });
            let raster = raster.map(|r| {
                let size = wgpu::Extent3d {
                    width: RASTER as u32,
                    height: RASTER as u32,
                    depth_or_array_layers: 1,
                };
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("tile raster"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &r[..],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(RASTER as u32),
                        rows_per_image: Some(RASTER as u32),
                    },
                    size,
                );
                let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tile raster bind"),
                    layout: tex_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(sampler),
                        },
                    ],
                })
            });
            layers.push(GpuLayer {
                slot,
                instances,
                raster,
            });
        }
        GpuTile { layers }
    }
}

/// One frame of drawing for one canvas.
pub struct TileCallback {
    /// The world (for tile origins).
    pub world: World,
    /// What the GPU does first, and the content id the draws belong to.
    pub work: GpuWork,
    /// What to draw.
    pub draws: Vec<Draw>,
    /// Physical pixels per DBU.
    pub scale: f32,
    /// Canvas size in physical pixels.
    pub view: [f32; 2],
    /// What is switched on.
    pub vis: super::Visibility,
    /// The styles of the placement layers, by `ORDER` slot.
    pub placement: [LayerStyle; SLOTS],
    /// The style of each technology layer in the active scheme, ascending by layer index; a layer
    /// that is not listed takes `unknown`.
    pub tech: Vec<(u32, sc_render::GeometryStyle)>,
    /// The style of a layer the scheme does not know.
    pub unknown: sc_render::GeometryStyle,
    /// The camera centre in DBU (f64, for the pattern phase).
    pub center: [f64; 2],
    /// The top left of the canvas in physical pixels of the window, as the viewport has it.
    pub origin_px: [f32; 2],
}

/// The phase of the pattern for a camera: the fragment at window pixel `f` is at the world pixel
/// `(f.x + phase.x, f.y + phase.y)` modulo [`sc_render::PHASE_PERIOD`] (x right, y down, with
/// the world y flipped), so a pattern is fixed to the layout under pan and zoom and the same for
/// every rectangle and tile. The product of the centre and the scale is formed in f64 and
/// reduced before it becomes an f32.
#[must_use]
pub fn pattern_phase(
    center: [f64; 2],
    scale: f32,
    view: [f32; 2],
    origin_px: [f32; 2],
) -> [f32; 2] {
    let period = sc_render::PHASE_PERIOD;
    let s = f64::from(scale);
    [
        (center[0] * s - f64::from(origin_px[0]) - f64::from(view[0]) / 2.0).rem_euclid(period)
            as f32,
        (-center[1] * s - f64::from(origin_px[1]) - f64::from(view[1]) / 2.0).rem_euclid(period)
            as f32,
    ]
}

impl TileCallback {
    fn phase(&self) -> [f32; 2] {
        pattern_phase(self.center, self.scale, self.view, self.origin_px)
    }

    /// The style of the layer in `slot` of the blob `group`.
    fn style_of(&self, group: u16, slot: usize) -> LayerStyle {
        if group == sc_tiles::PLACEMENT {
            return self.placement[slot];
        }
        let g = self
            .tech
            .binary_search_by_key(&u32::from(group), |(id, _)| *id)
            .map_or(&self.unknown, |i| &self.tech[i].1);
        tech_style(ORDER[slot], g)
    }
}

impl CallbackTrait for TileCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(state) = resources.get_mut::<GpuState>() else {
            return Vec::new();
        };
        let (tex_layout, sampler) = (&state.tex_layout, &state.sampler);
        state.res.apply(&self.work, |l| {
            GpuState::build(device, queue, tex_layout, sampler, &self.world, l)
        });
        state.resident = state.res.tiles.len();
        state.frame.clear();
        let mut bytes: Vec<u8> = Vec::new();
        let align = state.align as usize;
        let mut count = 0u32;
        for d in &self.draws {
            let Some(tile) = state.res.tiles.get(&(d.group, d.source)) else {
                continue;
            };
            for (li, gl) in tile.layers.iter().enumerate() {
                if !self.vis.shows(d.group, ORDER[gl.slot]) {
                    continue;
                }
                let st = self.style_of(d.group, gl.slot);
                for raster in [true, false] {
                    if (raster && gl.raster.is_none()) || (!raster && gl.instances.is_none()) {
                        continue;
                    }
                    let u = Uniform {
                        offset: d.offset,
                        view: self.view,
                        scale: self.scale,
                        tile_size: d.tile_size,
                        phase: self.phase(),
                        stroke: st.stroke,
                        fill: st.fill,
                        pcolor: st.pattern_color,
                        boost: st.boost,
                        pattern: st.pattern,
                        flags: u32::from(st.cut),
                        tier: st.tier,
                    };
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&u));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
                        group: d.group,
                        source: d.source,
                        layer: li,
                        raster,
                        uoffset: at as u32,
                        clip: d.clip,
                    });
                    count += 1;
                }
            }
        }
        if count > 0 {
            let need = bytes.len() as u64;
            if need > state.ubuf_size {
                let size = need.next_power_of_two();
                let (buf, bind) = make_ubuf(device, &state.ulayout, size);
                state.ubuf = buf;
                state.ubind = bind;
                state.ubuf_size = size;
            }
            queue.write_buffer(&state.ubuf, 0, &bytes);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(state) = resources.get::<GpuState>() else {
            return;
        };
        let vp = info.viewport_in_pixels();
        let clip = info.clip_rect_in_pixels();
        for p in &state.frame {
            let Some(tile) = state.res.tiles.get(&(p.group, p.source)) else {
                continue;
            };
            let Some(gl) = tile.layers.get(p.layer) else {
                continue;
            };
            let x0 = (vp.left_px + p.clip[0]).max(clip.left_px);
            let y0 = (vp.top_px + p.clip[1]).max(clip.top_px);
            let x1 = (vp.left_px + p.clip[2]).min(clip.left_px + clip.width_px);
            let y1 = (vp.top_px + p.clip[3]).min(clip.top_px + clip.height_px);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            pass.set_scissor_rect(x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
            pass.set_bind_group(0, &state.ubind, &[p.uoffset]);
            if p.raster {
                if let Some(bg) = &gl.raster {
                    pass.set_pipeline(&state.raster);
                    pass.set_bind_group(1, bg, &[]);
                    pass.draw(0..6, 0..1);
                }
            } else if let Some((buf, n)) = &gl.instances {
                pass.set_pipeline(&state.vector);
                pass.set_vertex_buffer(0, buf.slice(..));
                pass.draw(0..6, 0..*n);
            }
        }
        // Give the scissor back to egui's full clip.
        pass.set_scissor_rect(
            clip.left_px as u32,
            clip.top_px as u32,
            clip.width_px as u32,
            clip.height_px as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_render::{FillPattern, GeometryStyle};

    fn metal() -> GeometryStyle {
        GeometryStyle {
            fill: egui::Color32::from_rgba_unmultiplied(40, 120, 200, 30),
            pattern: FillPattern::Diagonal,
            pattern_color: egui::Color32::from_rgb(40, 120, 200),
            ..GeometryStyle::outline(egui::Color32::from_rgb(80, 160, 255))
        }
    }

    #[test]
    fn the_look_follows_the_kind_on_a_layer() {
        let g = metal();
        let diagonal = pattern_number(FillPattern::Diagonal);
        // A wire keeps the translucent fill and the pattern of the routing direction.
        let wire = tech_style(Kind::Wires, &g);
        assert_eq!(wire.pattern, diagonal);
        assert!(wire.fill[3] > 0.0 && wire.fill[3] < 0.3, "{:?}", wire.fill);
        assert_eq!(wire.stroke, rgba(g.stroke.color));
        assert!(!wire.cut);
        // A pin is filled with the outline colour and has no pattern.
        let pin = tech_style(Kind::Pins, &g);
        assert_eq!((pin.pattern, pin.fill), (0, pin.stroke));
        // An obstruction is crossed.
        assert_eq!(
            tech_style(Kind::Obstructions, &g).pattern,
            pattern_number(FillPattern::Cross)
        );
        // The enclosure of a via on a metal has no pattern; the cut layer is an outline and a
        // cross with no fill.
        assert_eq!(tech_style(Kind::Vias, &g).pattern, 0);
        let cut = tech_style(
            Kind::Vias,
            &GeometryStyle {
                cut: true,
                fill: egui::Color32::TRANSPARENT,
                pattern: FillPattern::None,
                ..g
            },
        );
        assert!(cut.cut && cut.pattern == 0 && cut.fill[3] == 0.0);
    }

    #[test]
    fn pattern_numbers_are_the_order_of_all_and_the_shader_has_a_case_for_each() {
        let src = include_str!("shader.wgsl");
        for (i, p) in FillPattern::ALL.iter().enumerate() {
            assert_eq!(pattern_number(*p) as usize, i);
            if i > 0 {
                assert!(src.contains(&format!("case {i}u:")), "no case for {p:?}");
            }
        }
        assert_eq!(FillPattern::ALL.len(), 11);
    }

    /// The shader parses and validates (no GPU needed), so a typo fails here and not at start.
    #[test]
    fn the_shader_is_valid_wgsl() {
        use egui_wgpu::wgpu::naga;
        let module = naga::front::wgsl::parse_str(include_str!("shader.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        // The uniform is 96 bytes: the struct of the shader and the one of the CPU agree.
        assert_eq!(std::mem::size_of::<Uniform>(), 96);
        // The offsets of the vectors and of the trailing scalars are those of the shader struct.
        assert_eq!(std::mem::offset_of!(Uniform, phase), 24);
        assert_eq!(std::mem::offset_of!(Uniform, stroke), 32);
        assert_eq!(std::mem::offset_of!(Uniform, fill), 48);
        assert_eq!(std::mem::offset_of!(Uniform, pcolor), 64);
        assert_eq!(std::mem::offset_of!(Uniform, boost), 80);
        assert_eq!(std::mem::offset_of!(Uniform, tier), 92);
    }

    /// The world pixel of the fragment at window pixel `f`, reduced by the common period.
    fn world_px(phase: [f32; 2], f: [f32; 2]) -> [f64; 2] {
        let p = sc_render::PHASE_PERIOD;
        [
            (f64::from(f[0]) + f64::from(phase[0])).rem_euclid(p),
            (f64::from(f[1]) + f64::from(phase[1])).rem_euclid(p),
        ]
    }

    /// Distance on the circle of the period.
    fn wrap_distance(a: f64, b: f64) -> f64 {
        let p = sc_render::PHASE_PERIOD;
        let d = (a - b).rem_euclid(p);
        d.min(p - d)
    }

    #[test]
    fn the_pattern_phase_is_stable_to_a_fraction_of_a_pixel_at_far_coordinates() {
        // A die of 2^30 DBU shown at the finest level (zmax 16: a tile is 2^14 DBU and 512
        // pixels) and magnified; the camera sits far from the origin.
        let view = [1500.0, 900.0];
        let origin = [320.0, 64.0];
        for scale in [512.0 / 16384.0, 4.0 * 512.0 / 16384.0, 1.0] {
            let centre = [1_073_000_000.123_f64, 1_072_900_000.456_f64];
            let a = pattern_phase(centre, scale, view, origin);
            // Panning the camera by `d` pixels moves the world under a fixed window pixel by
            // `d`: the phase follows to better than a hundredth of a pixel.
            for d in [1.0_f64, 7.25, 119.5, 1000.75] {
                let moved = [centre[0] + d / f64::from(scale), centre[1]];
                let b = pattern_phase(moved, scale, view, origin);
                let want = world_px(a, [100.0, 50.0])[0] + d;
                let got = world_px(b, [100.0, 50.0])[0];
                assert!(
                    wrap_distance(got, want) < 0.01,
                    "scale {scale} pan {d}: {got} {want}"
                );
                // The vertical coordinate does not move.
                assert!(
                    wrap_distance(world_px(b, [100.0, 50.0])[1], world_px(a, [100.0, 50.0])[1])
                        < 0.01
                );
            }
            // Two fragments one tile apart (512 px) agree on the world pixel difference, so a
            // pattern is seamless across tiles.
            let (p0, p1) = (world_px(a, [10.0, 5.0]), world_px(a, [10.0 + 512.0, 5.0]));
            assert!(wrap_distance(p1[0] - p0[0], 512.0) < 1e-3);
        }
        // The check can fail: a phase that ignored the centre would not follow the pan.
        let fixed = pattern_phase([0.0, 0.0], 1.0, view, origin);
        let a = world_px(fixed, [100.0, 50.0])[0] + 7.0;
        let b = world_px(pattern_phase([7.0, 0.0], 1.0, view, origin), [100.0, 50.0])[0];
        assert!(wrap_distance(a, b) < 0.01);
        assert!(wrap_distance(world_px(fixed, [100.0, 50.0])[0], a) > 1.0);
    }

    #[test]
    fn placement_styles_come_from_the_roles() {
        let style = crate::view_style::resolve(&[], true, crate::view_style::LayerScheme::Classic);
        let s = placement_styles(&style);
        // Rows are outlines, blockages carry the backward diagonal, pins are solid.
        assert_eq!(s[0].pattern, 0);
        assert_eq!(s[1].pattern, pattern_number(FillPattern::ReverseDiagonal));
        assert_eq!(s[3].fill, s[3].stroke);
        assert_eq!(
            s[2].stroke,
            rgba(style.object(sc_render::ObjectRole::Cell).stroke.color)
        );
    }
}
