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
use sc_tiles::{Layer, RASTER, TileId, World};

use super::{Draw, GpuWork, Loaded, Residency, instance_rect};

/// The drawable layers in paint order.
pub const ORDER: [Layer; 5] = [
    Layer::Rows,
    Layer::Blockages,
    Layer::Instances,
    Layer::Pins,
    Layer::IoPins,
];

/// How one layer is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerStyle {
    /// Straight RGBA, 0 to 1.
    pub color: [f32; 4],
    /// Alpha of the fill of a rectangle.
    pub fill: f32,
    /// Gain of the coverage of a raster.
    pub boost: f32,
    /// 0 outline and fill, 1 filled, 2 outline and diagonal hatch.
    pub mode: u32,
}

/// The colour of an egui colour as straight RGBA floats.
#[must_use]
pub fn rgba(c: egui::Color32) -> [f32; 4] {
    [
        f32::from(c.r()) / 255.0,
        f32::from(c.g()) / 255.0,
        f32::from(c.b()) / 255.0,
        f32::from(c.a()) / 255.0,
    ]
}

/// The styles of the five layers in [`ORDER`], with the colours of the workstation's roles:
/// rows, blockages (hatched), instances, pins and I/O pins.
#[must_use]
pub fn styles(
    rows: egui::Color32,
    blockages: egui::Color32,
    instances: egui::Color32,
    pins: egui::Color32,
    io_pins: egui::Color32,
) -> [LayerStyle; 5] {
    [
        LayerStyle {
            color: rgba(rows),
            fill: 0.0,
            boost: 3.0,
            mode: 0,
        },
        LayerStyle {
            color: rgba(blockages),
            fill: 0.45,
            boost: 1.5,
            mode: 2,
        },
        LayerStyle {
            color: rgba(instances),
            fill: 0.18,
            boost: 1.0,
            mode: 0,
        },
        LayerStyle {
            color: rgba(pins),
            fill: 1.0,
            boost: 4.0,
            mode: 1,
        },
        LayerStyle {
            color: rgba(io_pins),
            fill: 1.0,
            boost: 4.0,
            mode: 1,
        },
    ]
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniform {
    offset: [f32; 2],
    view: [f32; 2],
    scale: f32,
    tile_size: f32,
    pad: [f32; 2],
    color: [f32; 4],
    fill: f32,
    boost: f32,
    mode: u32,
    pad2: u32,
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
        for (slot, layer) in ORDER.iter().enumerate() {
            let feats = l.tile.vectors.iter().find(|v| v.0 == *layer).map(|v| &v.1);
            let raster = l.tile.rasters.iter().find(|r| r.0 == *layer).map(|r| &r.1);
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
    /// Enabled layers, by `ORDER` slot.
    pub mask: [bool; 5],
    /// The style of each layer, by `ORDER` slot.
    pub styles: [LayerStyle; 5],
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
            let Some(tile) = state.res.tiles.get(&d.source) else {
                continue;
            };
            for (li, gl) in tile.layers.iter().enumerate() {
                if !self.mask[gl.slot] {
                    continue;
                }
                let st = self.styles[gl.slot];
                for raster in [true, false] {
                    if (raster && gl.raster.is_none()) || (!raster && gl.instances.is_none()) {
                        continue;
                    }
                    let u = Uniform {
                        offset: d.offset,
                        view: self.view,
                        scale: self.scale,
                        tile_size: d.tile_size,
                        pad: [0.0; 2],
                        color: st.color,
                        fill: st.fill,
                        boost: st.boost,
                        mode: st.mode,
                        pad2: 0,
                    };
                    let at = bytes.len();
                    bytes.extend_from_slice(bytemuck::bytes_of(&u));
                    bytes.resize(at + align, 0);
                    state.frame.push(Prepared {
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
            let Some(tile) = state.res.tiles.get(&p.source) else {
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
