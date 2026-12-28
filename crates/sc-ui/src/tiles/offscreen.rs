//! Painting a tile callback into a texture and reading the pixels back: the one path of the render
//! tests and of the headless snapshot (`snapshot.rs`), which draw the planned tiles with the same
//! callback as the window (`canvas::tile_callback`) on any adapter, a software one included.

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use egui_wgpu::wgpu;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};

use super::gpu::{GpuState, TileCallback};

/// The longest one wait of the readback takes before it looks at the answer again.
const READBACK_SLICE: std::time::Duration = std::time::Duration::from_secs(1);

/// The waits of the readback of a frame before it fails (counted, not read from a clock): far above
/// a software adapter on a loaded box.
const READBACK_SLICES: u32 = 300;

/// Runs a future to its end on this thread.
pub(crate) fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

pub(crate) fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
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

/// Paints `cb` into a texture of `size` pixels at `ppp` physical pixels per point over the colour
/// `clear` and returns the RGBA pixels (row 0 at the top), the number of tiles resident on the GPU,
/// their bytes, and how many draws of `cb` had no tile there and are not in the picture.
pub(crate) fn paint(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cb: &TileCallback,
    ppp: f32,
    [w, h]: [u32; 2],
    clear: [f64; 4],
) -> Result<(Vec<u8>, usize, u64, usize), String> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut resources = CallbackResources::default();
    resources.insert(GpuState::new(device, queue, format));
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view_t = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let screen = ScreenDescriptor {
        size_in_pixels: [w, h],
        pixels_per_point: ppp,
    };
    let _ = cb.prepare(device, queue, &screen, &mut enc, &mut resources);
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
                            r: clear[0],
                            g: clear[1],
                            b: clear[2],
                            a: clear[3],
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
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32));
        let info = egui::PaintCallbackInfo {
            viewport: rect,
            clip_rect: rect,
            pixels_per_point: ppp,
            screen_size_px: [w, h],
        };
        cb.paint(info, &mut pass, &resources);
    }
    // A row of the copy is a multiple of 256 bytes; the padding is cut off below.
    let bytes_per_row = (w * 4).div_ceil(256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: u64::from(bytes_per_row * h),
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
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    let submitted = queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    // Waits in slices of a second for the submission, and looks for the answer of the map after
    // each: a wait that ends without running the callback (an error of the poll, a driver that
    // does not signal) must not leave this thread blocked on the channel for good.
    let mut slices = 0u32;
    let answer = loop {
        let polled = device.poll(wgpu::PollType::Wait {
            submission_index: Some(submitted.clone()),
            timeout: Some(READBACK_SLICE),
        });
        match rx.try_recv() {
            Ok(r) => break r,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return Err("the readback callback was dropped".to_owned());
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                slices += 1;
                if slices > READBACK_SLICES {
                    return Err(format!(
                        "the readback did not finish in {READBACK_SLICES} waits of {} s (last poll: {polled:?})",
                        READBACK_SLICE.as_secs()
                    ));
                }
            }
        }
    };
    answer.map_err(|e| e.to_string())?;
    let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for row in mapped.chunks(bytes_per_row as usize).take(h as usize) {
        px.extend_from_slice(&row[..(w * 4) as usize]);
    }
    drop(mapped);
    let state = resources.get::<GpuState>().ok_or("the GPU state is gone")?;
    Ok((px, state.resident, state.gpu_bytes, state.missing(cb)))
}
