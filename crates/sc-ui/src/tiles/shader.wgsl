// Tile drawing: instanced rectangles (outline or filled) and coverage rasters.
struct U {
    offset: vec2<f32>,   // tile origin minus camera centre, DBU
    view: vec2<f32>,     // canvas size, px
    scale: f32,          // px per DBU
    tile_size: f32,      // DBU
    pad: vec2<f32>,
    color: vec4<f32>,
    fill: f32,           // fill alpha of a rectangle
    boost: f32,          // coverage gain of a raster
    mode: u32,           // 0 outline + fill, 1 filled, 2 outline + diagonal hatch
    pad2: u32,
};

@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) size_px: vec2<f32>,
};

fn corner(i: u32) -> vec2<f32> {
    var c = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));
    return c[i];
}

fn to_clip(local: vec2<f32>) -> vec4<f32> {
    let p = (local + u.offset) * u.scale;
    let px = vec2<f32>(u.view.x * 0.5 + p.x, u.view.y * 0.5 - p.y);
    return vec4<f32>(px.x / u.view.x * 2.0 - 1.0, 1.0 - px.y / u.view.y * 2.0, 0.0, 1.0);
}

@vertex
fn vs_rect(@builtin(vertex_index) vi: u32, @location(0) rect: vec4<f32>) -> VOut {
    let c = corner(vi);
    // at least one pixel across, so tiny pins stay visible
    let half_px = max(rect.zw * u.scale, vec2<f32>(1.0, 1.0)) * 0.5;
    let centre = rect.xy + rect.zw * 0.5;
    let p = centre + (c * 2.0 - 1.0) * half_px / u.scale;
    var o: VOut;
    o.pos = to_clip(p);
    o.uv = c;
    o.size_px = half_px * 2.0;
    return o;
}

@fragment
fn fs_rect(in: VOut) -> @location(0) vec4<f32> {
    var a = u.fill;
    if (u.mode == 2u) {
        // Diagonal hatch of the fill, with an outline; the hatch needs a rectangle of some size.
        let p = in.uv * in.size_px;
        let big = min(in.size_px.x, in.size_px.y) >= 4.0;
        a = select(0.0, u.fill, fract((p.x + p.y) / 8.0) < 0.4 && big);
        let d = min(min(in.uv.x * in.size_px.x, (1.0 - in.uv.x) * in.size_px.x),
                    min(in.uv.y * in.size_px.y, (1.0 - in.uv.y) * in.size_px.y));
        if (d < 1.0) {
            a = 1.0;
        }
    }
    if (u.mode == 0u) {
        let d = min(min(in.uv.x * in.size_px.x, (1.0 - in.uv.x) * in.size_px.x),
                    min(in.uv.y * in.size_px.y, (1.0 - in.uv.y) * in.size_px.y));
        if (d < 1.0) {
            a = 1.0;
        }
    }
    a = a * u.color.a;
    return vec4<f32>(u.color.rgb * a, a);
}

@vertex
fn vs_tile(@builtin(vertex_index) vi: u32) -> VOut {
    let c = corner(vi);
    var o: VOut;
    o.pos = to_clip(c * u.tile_size);
    o.uv = c;
    o.size_px = vec2<f32>(0.0, 0.0);
    return o;
}

@fragment
fn fs_raster(in: VOut) -> @location(0) vec4<f32> {
    let cov = textureSample(tex, samp, in.uv).r;
    let a = clamp(cov * u.boost, 0.0, 1.0) * u.color.a;
    return vec4<f32>(u.color.rgb * a, a);
}
