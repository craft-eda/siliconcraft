// Tile drawing: instanced rectangles (translucent fill, pattern, crisp outline, cut cross) and
// coverage rasters. Every colour comes from the uniform; the pattern formulas are the ones of
// `sc_render::pattern_coverage`.
struct U {
    offset: vec2<f32>,   // tile origin minus camera centre, DBU
    view: vec2<f32>,     // canvas size, px
    scale: f32,          // px per DBU
    tile_size: f32,      // DBU
    phase: vec2<f32>,    // window pixel to world pixel, modulo the common period (see the CPU)
    stroke: vec4<f32>,   // outline colour, straight RGBA
    fill: vec4<f32>,     // fill colour, straight RGBA
    pcolor: vec4<f32>,   // pattern colour, straight RGBA
    boost: f32,          // coverage gain of a raster
    pattern: u32,        // pattern number, as sc_render::FillPattern::ALL
    flags: u32,          // bit 0: a cut, drawn with a cross; bit 1: cluster edges of a raster
    tier: u32,           // weight of the pattern lines: 0 fine, 1 normal, 2 heavy
    offset_lo: vec2<f32>, // what the rounding of `offset` left out, DBU
    ext_px: f32,         // how far a raster quad reaches past its tile, px
    outline_px: f32,     // width of the outline of a rectangle, px
    runs: array<vec4<u32>, 16>, // clock tree: node-number runs [start, end) of the selected subtree, two per entry
};

@group(0) @binding(0) var<uniform> u: U;
// A raster: 4-bit levels, two samples a texel, the even sample of a row in the high nibble.
@group(1) @binding(0) var tex: texture_2d<u32>;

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

// `local` is a tile-relative point in DBU, `extra_px` a pixel shift. The sum with the offset
// cancels near the camera, and the low part is added after it, so the position keeps its
// precision when one DBU is a thousand pixels.
fn to_clip(local: vec2<f32>, extra_px: vec2<f32>) -> vec4<f32> {
    let p = ((local + u.offset) + u.offset_lo) * u.scale + extra_px;
    let px = vec2<f32>(u.view.x * 0.5 + p.x, u.view.y * 0.5 - p.y);
    return vec4<f32>(px.x / u.view.x * 2.0 - 1.0, 1.0 - px.y / u.view.y * 2.0, 0.0, 1.0);
}

@vertex
fn vs_rect(@builtin(vertex_index) vi: u32, @location(0) rect: vec4<f32>) -> VOut {
    let c = corner(vi);
    // at least one pixel across, so tiny pins stay visible
    let half_px = max(rect.zw * u.scale, vec2<f32>(1.0, 1.0)) * 0.5;
    let centre = rect.xy + rect.zw * 0.5;
    var o: VOut;
    o.pos = to_clip(centre, (c * 2.0 - 1.0) * half_px);
    o.uv = c;
    o.size_px = half_px * 2.0;
    return o;
}

const ACROSS: f32 = 0.70710678;

// Spacing and width of the lines by tier, as `sc_render::pattern_coverage_tier`.
fn spacing() -> f32 { return select(select(8.0, 6.0, u.tier == 0u), 10.0, u.tier >= 2u); }
fn width() -> f32 { return select(select(1.4, 1.0, u.tier == 0u), 1.8, u.tier >= 2u); }

fn line(v: f32, period: f32) -> f32 {
    let m = v - period * floor(v / period);
    let d = min(m, period - m);
    return clamp(width() * 0.5 - d + 0.5, 0.0, 1.0);
}

fn dots(q: vec2<f32>, spacing: f32, radius: f32) -> f32 {
    let mx = q.x - spacing * floor(q.x / spacing);
    let my = q.y - spacing * floor(q.y / spacing);
    let r = length(vec2<f32>(min(mx, spacing - mx), min(my, spacing - my)));
    return clamp(radius + 0.5 - r, 0.0, 1.0);
}

fn forward(q: vec2<f32>) -> f32 { return line((q.x + q.y) * ACROSS, spacing() * ACROSS); }
fn backward(q: vec2<f32>) -> f32 { return line((q.x - q.y) * ACROSS, spacing() * ACROSS); }

// FillPattern::ALL order: none, horizontal, vertical, diagonal, reverse diagonal, dots, cross,
// solid, dense dots, sparse dots, diagonal cross.
fn coverage(pattern: u32, q: vec2<f32>) -> f32 {
    switch pattern {
        case 1u: { return line(q.y, spacing()); }
        case 2u: { return line(q.x, spacing()); }
        case 3u: { return forward(q); }
        case 4u: { return backward(q); }
        case 5u: { return dots(q, 6.0, 1.0); }
        case 6u: { return max(line(q.x, spacing()), line(q.y, spacing())); }
        case 7u: { return 1.0; }
        case 8u: { return dots(q, 4.0, 0.9); }
        case 9u: { return dots(q, 10.0, 1.0); }
        case 10u: { return max(forward(q), backward(q)); }
        default: { return 0.0; }
    }
}

// Premultiplied source over premultiplied destination.
fn over(dst: vec4<f32>, rgb: vec3<f32>, a: f32) -> vec4<f32> {
    return vec4<f32>(rgb * a, a) + dst * (1.0 - a);
}

@fragment
fn fs_rect(in: VOut) -> @location(0) vec4<f32> {
    let p = in.uv * in.size_px;
    // The pattern coordinate comes from the fragment position, so far vertices of a large
    // rectangle cannot spoil it; the phase carries the camera (f64 on the CPU).
    let q = in.pos.xy + u.phase;
    let d = min(min(p.x, in.size_px.x - p.x), min(p.y, in.size_px.y - p.y));
    let small = min(in.size_px.x, in.size_px.y);
    var col = vec4<f32>(0.0);
    col = over(col, u.fill.rgb, u.fill.a);
    // The pattern needs a rectangle of some size and is left out of a cut (outline and cross).
    if (u.pattern != 0u && (u.flags & 1u) == 0u && small >= 3.0) {
        col = over(col, u.pcolor.rgb, u.pcolor.a * coverage(u.pattern, q));
    }
    if ((u.flags & 1u) != 0u && small >= 5.0) {
        let len = length(in.size_px);
        let d1 = abs(p.x * in.size_px.y - p.y * in.size_px.x) / len;
        let d2 = abs((in.size_px.x - p.x) * in.size_px.y - p.y * in.size_px.x) / len;
        let cross = clamp(0.7 + 0.5 - min(d1, d2), 0.0, 1.0);
        col = over(col, u.stroke.rgb, u.stroke.a * cross);
    }
    if (d < u.outline_px) {
        col = over(col, u.stroke.rgb, u.stroke.a);
    }
    return col;
}

// Samples per raster edge (`sc_tiles::RASTER`).
const RASTER_PX: f32 = 512.0;

@vertex
fn vs_tile(@builtin(vertex_index) vi: u32) -> VOut {
    let c = corner(vi);
    // The quad reaches past its tile on every side (the texture clamps to its edge), so the
    // scissor of the tile alone decides which pixels it covers.
    let ext = (c * 2.0 - 1.0) * u.ext_px;
    var o: VOut;
    o.pos = to_clip(c * u.tile_size, ext);
    o.uv = c + ext / (u.tile_size * u.scale);
    o.size_px = vec2<f32>(0.0, 0.0);
    return o;
}

// a + (b - a) w / 256 for a weight w of 0 to 255, the step rounded to the nearest byte, ties to
// even.
fn lerp8(a: i32, b: i32, w: i32) -> i32 {
    let d = (b - a) * w;
    let q = d >> 8u;
    let r = d & 255;
    return a + q + select(0, 1, r > 128 || (r == 128 && (q & 1) == 1));
}

// The cell of `uv` in fixed point: the sample left of and below it (`xy`) and the weights of the
// next one in 1/256 (`zw`). The position is in 1/256 of a sample, rounded, as the linear sampler
// of the software adapter takes it from a one-byte texture.
fn raster_cell(uv: vec2<f32>) -> vec4<i32> {
    let s = vec2<i32>(round(uv * (RASTER_PX * 256.0))) - vec2<i32>(128, 128);
    return vec4<i32>(s >> vec2<u32>(8u, 8u), s & vec2<i32>(255, 255));
}

// Bilinear in whole bytes: the rows first, a byte after each step.
fn bilerp8(a: i32, b: i32, c: i32, d: i32, w: vec2<i32>) -> f32 {
    return f32(lerp8(lerp8(a, b, w.x), lerp8(c, d, w.x), w.y)) * (1.0 / 255.0);
}

// The texel `tx` of row `y`, both clamped to the edge.
fn raster_texel(tx: i32, y: i32) -> u32 {
    let last = i32(RASTER_PX) - 1;
    return textureLoad(tex, vec2<i32>(clamp(tx, 0, last >> 1u), clamp(y, 0, last)), 0).r;
}

// The sample of the clamped column `c` of a row whose texels from `base` are t0, t1, t2.
fn raster_pick(c: i32, base: i32, t0: u32, t1: u32, t2: u32) -> i32 {
    let k = (c >> 1u) - base;
    let b = select(select(t0, t1, k == 1), t2, k == 2);
    return i32(select(b & 15u, b >> 4u, (c & 1) == 0) * 17u);
}

// The samples of row `y` at the columns x - 1 to x + 2, clamped to the edge, from the three
// texels from the one that holds column x - 1 (the last may be one the row does not need). The
// loads do not depend on the position, so the fragments of a quad run the same code.
fn raster_row4(x: i32, y: i32) -> vec4<i32> {
    let last = i32(RASTER_PX) - 1;
    let c = clamp(vec4<i32>(x - 1, x, x + 1, x + 2), vec4<i32>(0), vec4<i32>(last));
    let base = c.x >> 1u;
    let t0 = raster_texel(base, y);
    let t1 = raster_texel(base + 1, y);
    let t2 = raster_texel(base + 2, y);
    return vec4<i32>(
        raster_pick(c.x, base, t0, t1, t2),
        raster_pick(c.y, base, t0, t1, t2),
        raster_pick(c.z, base, t0, t1, t2),
        raster_pick(c.w, base, t0, t1, t2));
}

// The samples of row `y` at the columns x and x + 1, clamped to the edge, from the two texels
// from the one that holds column x.
fn raster_row2(x: i32, y: i32) -> vec2<i32> {
    let last = i32(RASTER_PX) - 1;
    let c = clamp(vec2<i32>(x, x + 1), vec2<i32>(0), vec2<i32>(last));
    let base = c.x >> 1u;
    let t0 = raster_texel(base, y);
    let t1 = raster_texel(base + 1, y);
    return vec2<i32>(raster_pick(c.x, base, t0, t1, t1), raster_pick(c.y, base, t0, t1, t1));
}

@fragment
fn fs_raster(in: VOut) -> @location(0) vec4<f32> {
    let cell = raster_cell(in.uv);
    let i = cell.xy;
    let w = cell.zw;
    var cov: f32;
    var edge = 0.0;
    if ((u.flags & 2u) == 0u) {
        // No edges: the four samples of the cell, four loads.
        let lo = raster_row2(i.x, i.y);
        let hi = raster_row2(i.x, i.y + 1);
        cov = bilerp8(lo.x, lo.y, hi.x, hi.y, w);
    } else {
        // The cell and its four neighbours one sample away share the weights and a block of
        // four by four samples without its corners: ten loads.
        let r0 = raster_row4(i.x, i.y);
        let r1 = raster_row4(i.x, i.y + 1);
        let rd = raster_row2(i.x, i.y - 1);
        let ru = raster_row2(i.x, i.y + 2);
        cov = bilerp8(r0.y, r0.z, r1.y, r1.z, w);
        let up = bilerp8(r1.y, r1.z, ru.x, ru.y, w);
        let down = bilerp8(rd.x, rd.y, r0.y, r0.z, w);
        let right = bilerp8(r0.z, r0.w, r1.z, r1.w, w);
        let left = bilerp8(r0.x, r0.y, r1.x, r1.y, w);
        // The border of a cluster: coverage that drops towards a neighbour is drawn in the
        // outline colour, as the outline of the vectors is.
        let drop = max(max(cov - up, cov - down), max(cov - right, cov - left));
        edge = clamp(drop, 0.0, 1.0);
    }
    let a = max(clamp(cov * u.boost, 0.0, 1.0), edge) * u.stroke.a;
    return vec4<f32>(u.stroke.rgb * a, a);
}

// The clock tree layer: instanced segments and points. An edge is two instances (a horizontal
// and a vertical rectangle of no thickness), a sink one. The colour is the arrival of the
// instance on the scale of three stops (`stroke`, `fill`, `pcolor`), which of the four arrivals
// is `pattern`, the end of the scale is `boost`. `flags`: bit 0 sinks shown, bit 1 a selection;
// `tier` is the tree of the selection, whole; the trees that are hidden are a byte each in the
// texture `hidden_tex` (rows of 4096 trees); `outline_px` the opacity of what is not in the
// selection, `ext_px` the line width in px. The first word of the ids is the node, with bit 31
// set for a sink; the second is the tree, a whole u32.
@group(1) @binding(2) var hidden_tex: texture_2d<u32>;
struct CtOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
};

fn scale_color(t: f32) -> vec3<f32> {
    let x = clamp(t, 0.0, 1.0);
    return select(mix(u.stroke.rgb, u.fill.rgb, x * 2.0), mix(u.fill.rgb, u.pcolor.rgb, (x - 0.5) * 2.0), x > 0.5);
}

fn in_runs(node: u32) -> bool {
    for (var i = 0u; i < 16u; i = i + 1u) {
        let r = u.runs[i];
        if ((node >= r.x && node < r.y) || (node >= r.z && node < r.w)) {
            return true;
        }
    }
    return false;
}

@vertex
fn vs_ct(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) arr: vec4<f32>,
    @location(2) ids: vec2<u32>,
) -> CtOut {
    let tree = ids.y;
    let sink = (ids.x >> 31u) == 1u;
    let node = ids.x & 0x7fffffffu;
    // A tree past the last row of the texture is not hidden. A backend may clamp an out-of-range
    // load, which would read the byte of another tree (the same column of the last row), so the
    // row is tested first. Lavapipe returns zero for such a load, so no test can tell the two
    // apart and none is kept for it.
    var off = 0u;
    if (tree / 4096u < textureDimensions(hidden_tex).y) {
        off = textureLoad(hidden_tex, vec2<i32>(i32(tree % 4096u), i32(tree / 4096u)), 0).r;
    }
    var arrival = arr.x;
    switch u.pattern {
        case 1u: { arrival = arr.y; }
        case 2u: { arrival = arr.z; }
        case 3u: { arrival = arr.w; }
        default: {}
    }
    let hidden = (off != 0u)
        || (sink && ((u.flags & 1u) == 0u))
        || arrival < -1.0e29;
    var o: CtOut;
    if (hidden) {
        // Off the screen, all six vertices at one point: nothing is drawn.
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        o.color = vec4<f32>(0.0);
        return o;
    }
    let c = corner(vi);
    let thick = select(u.ext_px, u.ext_px * 3.0, sink);
    let half_px = max(rect.zw * u.scale, vec2<f32>(thick, thick)) * 0.5;
    let centre = rect.xy + rect.zw * 0.5;
    o.pos = to_clip(centre, (c * 2.0 - 1.0) * half_px);
    var alpha = 1.0;
    if ((u.flags & 2u) != 0u) {
        if (tree != u.tier || !in_runs(node)) {
            alpha = u.outline_px;
        }
    }
    o.color = vec4<f32>(scale_color(arrival / u.boost) * alpha, alpha);
    return o;
}

@fragment
fn fs_ct(in: CtOut) -> @location(0) vec4<f32> {
    return in.color;
}

// The rule check layer: instanced markers and bins. A marker is its rectangle drawn at least
// `ext_px` pixels across, centred on it, with a faint fill, an outline of `outline_px` and a cross
// in the hue of its rule; the hues are RGBA8 in `runs`, four to an entry, by the rule kind in the
// low byte of the first id word. `tier` has a bit per rule kind that is off. A bin (bit 31 of the
// first word) is its rectangle in the alert hue `stroke`, its alpha 0.08 + 0.85 * count / `boost`,
// with a half-pixel gap to its neighbours. A bin of the route map has `flags` bit 2 (one hue from
// transparent at 0, alpha 0.90 * value / `boost`) or bit 3 (diverging at the midpoint `phase.x`:
// `stroke` below it at alpha 0.35 * value / midpoint, the hue `pcolor` from it at alpha
// 0.55 + 0.40 * min(1, (value - midpoint) / midpoint)); its cells abut, and a cell at least 24
// pixels across has a brighter edge a pixel wide.
struct DrcOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) size_px: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) bin: u32,
};

fn rule_color(rule: u32) -> vec4<f32> {
    let e = u.runs[rule / 4u];
    var w = e.x;
    switch rule % 4u {
        case 1u: { w = e.y; }
        case 2u: { w = e.z; }
        case 3u: { w = e.w; }
        default: {}
    }
    return unpack4x8unorm(w);
}

@vertex
fn vs_drc(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) ids: vec2<u32>,
) -> DrcOut {
    let bin = (ids.x >> 31u) == 1u;
    let rule = ids.x & 0xffu;
    var o: DrcOut;
    if (!bin && rule < 32u && ((u.tier >> rule) & 1u) == 1u) {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        o.color = vec4<f32>(0.0);
        o.bin = 0u;
        return o;
    }
    let c = corner(vi);
    var half_px = rect.zw * u.scale * 0.5;
    if (!bin) {
        half_px = max(rect.zw * u.scale, vec2<f32>(u.ext_px, u.ext_px)) * 0.5;
    }
    let centre = rect.xy + rect.zw * 0.5;
    o.pos = to_clip(centre, (c * 2.0 - 1.0) * half_px);
    o.uv = c;
    o.size_px = half_px * 2.0;
    if (bin) {
        let v = f32(ids.y);
        if ((u.flags & 8u) != 0u) {
            if (v < u.phase.x) {
                o.color = vec4<f32>(u.stroke.rgb, 0.35 * v / u.phase.x);
            } else {
                o.color = vec4<f32>(u.pcolor.rgb, 0.55 + 0.40 * min(1.0, (v - u.phase.x) / u.phase.x));
            }
            o.bin = 2u;
        } else if ((u.flags & 4u) != 0u) {
            o.color = vec4<f32>(u.stroke.rgb, 0.90 * min(1.0, v / u.boost));
            o.bin = 2u;
        } else {
            let a = 0.08 + min(1.0, f32(ids.y) / u.boost) * 0.85;
            o.color = vec4<f32>(u.stroke.rgb, a);
            o.bin = 1u;
        }
    } else {
        o.color = rule_color(rule);
        o.bin = 0u;
    }
    return o;
}

@fragment
fn fs_drc(in: DrcOut) -> @location(0) vec4<f32> {
    let p = in.uv * in.size_px;
    let d = min(min(p.x, in.size_px.x - p.x), min(p.y, in.size_px.y - p.y));
    if (in.bin == 1u) {
        if (d < 0.5) {
            return vec4<f32>(0.0);
        }
        return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    }
    if (in.bin == 2u) {
        // The cells abut; a wide cell has a brighter edge.
        var a = in.color.a;
        if (min(in.size_px.x, in.size_px.y) >= 24.0 && d < 1.0) {
            a = min(1.0, a + 0.25);
        }
        return vec4<f32>(in.color.rgb * a, a);
    }
    var col = vec4<f32>(0.0);
    col = over(col, in.color.rgb, 0.14);
    let len = length(in.size_px);
    let d1 = abs(p.x * in.size_px.y - p.y * in.size_px.x) / len;
    let d2 = abs((in.size_px.x - p.x) * in.size_px.y - p.y * in.size_px.x) / len;
    let cross = clamp(u.outline_px * 0.5 + 0.5 - min(d1, d2), 0.0, 1.0);
    col = over(col, in.color.rgb, cross);
    if (d < u.outline_px) {
        col = over(col, in.color.rgb, 1.0);
    }
    return col;
}

// The hierarchy layer: instanced cells, macros and bins. The colour of a class is RGBA8 in `runs`,
// four to an entry, by the hue in the low four bits of the first id word (0 the cell colour of the
// placement, for a selected cell without a hue; 1 to 12 the hues; 13 the selection colour); bit 4
// marks a cell of a selected hierarchy and bit 5 one outside the selection, bit 8 a macro and bit
// 31 a bin, whose cover is the second word. A cell is its rectangle drawn at least `ext_px` pixels
// across, filled at the alpha `fill.x` with an outline of `outline_px`; a macro has dots over that
// fill; a bin is its rectangle at the alpha `fill.y` times its cover. A cell outside the selection
// is its hue at the alpha `fill.y` times `fill.z` with no outline, the alpha of a covered bin
// outside the selection, so the dimming is the same at every level. A selected cell or bin has its
// hue at full strength; a selected cell or macro (never a bin) has an outline of the selection
// colour one device pixel wide, none under 4 pixels across and faded in up to 12.
struct HierOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) size_px: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) kind: u32,
    @location(4) @interpolate(flat) strength: f32,
    @location(5) @interpolate(flat) selected: u32,
};

@vertex
fn vs_hier(
    @builtin(vertex_index) vi: u32,
    @location(0) rect: vec4<f32>,
    @location(1) ids: vec2<u32>,
) -> HierOut {
    let bin = (ids.x >> 31u) == 1u;
    let hue = ids.x & 0xfu;
    let sel = ((ids.x >> 4u) & 1u) == 1u;
    let dim = ((ids.x >> 5u) & 1u) == 1u;
    let mac = ((ids.x >> 8u) & 1u) == 1u;
    var kind = 0u;
    if (bin) {
        kind = 2u;
    } else if (mac) {
        kind = 1u;
    }
    let c = corner(vi);
    var half_px = rect.zw * u.scale * 0.5;
    if (kind != 2u) {
        half_px = max(rect.zw * u.scale, vec2<f32>(u.ext_px, u.ext_px)) * 0.5;
    }
    let centre = rect.xy + rect.zw * 0.5;
    var o: HierOut;
    o.pos = to_clip(centre, (c * 2.0 - 1.0) * half_px);
    o.uv = c;
    o.size_px = half_px * 2.0;
    o.kind = kind;
    o.selected = select(0u, 1u, sel);
    o.strength = select(1.0, u.fill.z, dim);
    // A selected cell of no colour keeps the cell colour of the placement (entry 0).
    var col = rule_color(hue);
    if (bin) {
        col = vec4<f32>(col.rgb, u.fill.y * f32(ids.y) / 255.0 * o.strength);
    }
    o.color = col;
    return o;
}

@fragment
fn fs_hier(in: HierOut) -> @location(0) vec4<f32> {
    let p = in.uv * in.size_px;
    let d = min(min(p.x, in.size_px.x - p.x), min(p.y, in.size_px.y - p.y));
    // A selected cell, macro or bin (a bin that holds a selected cell): its hue at full strength,
    // which marks it against the dimmed rest at every zoom. A cell or macro has an outline of the
    // selection colour one device pixel wide, none under 4 pixels across and faded in up to 12
    // pixels, so a small cell is its hue alone; a bin has none (a cluster of bins would read as a
    // grid of outlines).
    if (in.selected == 1u) {
        var sel = vec4<f32>(in.color.rgb, 1.0);
        if (in.kind == 1u) {
            let g = fract(in.pos.xy / 4.0) - vec2<f32>(0.5, 0.5);
            if (length(g) < 0.3) {
                sel = vec4<f32>(in.color.rgb * 0.7, 1.0);
            }
        }
        if (in.kind != 2u) {
            let fade = clamp((min(in.size_px.x, in.size_px.y) - 4.0) / 8.0, 0.0, 1.0);
            if (d < 1.0 && fade > 0.0) {
                sel = vec4<f32>(mix(sel.rgb, rule_color(13u).rgb, fade), 1.0);
            }
        }
        return sel;
    }
    if (in.kind >= 2u) {
        return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    }
    // A cell outside the selection: one flat alpha, that of a covered bin outside it.
    if (in.strength < 1.0) {
        var dimmed = over(vec4<f32>(0.0), in.color.rgb, u.fill.y * in.strength);
        if (in.kind == 1u) {
            let g = fract(in.pos.xy / 4.0) - vec2<f32>(0.5, 0.5);
            if (length(g) < 0.3) {
                dimmed = over(dimmed, in.color.rgb, 0.9 * in.strength);
            }
        }
        return dimmed;
    }
    var col = over(vec4<f32>(0.0), in.color.rgb, u.fill.x * in.strength);
    if (in.kind == 1u) {
        let g = fract(in.pos.xy / 4.0) - vec2<f32>(0.5, 0.5);
        if (length(g) < 0.3) {
            col = over(col, in.color.rgb, 0.9 * in.strength);
        }
    }
    if (d < u.outline_px) {
        col = over(col, in.color.rgb, in.strength);
    }
    return col;
}
