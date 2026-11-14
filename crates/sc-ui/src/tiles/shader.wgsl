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

// The level of sample (x, y), clamped to the edge, as the byte q * 17.
fn raster_level(x: i32, y: i32) -> i32 {
    let last = i32(RASTER_PX) - 1;
    let cx = clamp(x, 0, last);
    let b = textureLoad(tex, vec2<i32>(cx >> 1u, clamp(y, 0, last)), 0).r;
    let q = select(b & 15u, b >> 4u, (cx & 1) == 0);
    return i32(q * 17u);
}

// a + (b - a) w / 256 for a weight w of 0 to 255, the step rounded to the nearest byte, ties to
// even.
fn lerp8(a: i32, b: i32, w: i32) -> i32 {
    let d = (b - a) * w;
    let q = d >> 8u;
    let r = d & 255;
    return a + q + select(0, 1, r > 128 || (r == 128 && (q & 1) == 1));
}

// The coverage at `uv`, filtered between the four nearest samples as the linear sampler of
// the software adapter filters a one-byte texture clamped to its edge: the position in 1/256 of
// a sample, the rows first, a byte after each step.
fn raster_cov(uv: vec2<f32>) -> f32 {
    let s = vec2<i32>(round(uv * (RASTER_PX * 256.0))) - vec2<i32>(128, 128);
    let i = s >> vec2<u32>(8u, 8u);
    let w = s & vec2<i32>(255, 255);
    let lo = lerp8(raster_level(i.x, i.y), raster_level(i.x + 1, i.y), w.x);
    let hi = lerp8(raster_level(i.x, i.y + 1), raster_level(i.x + 1, i.y + 1), w.x);
    return f32(lerp8(lo, hi, w.y)) * (1.0 / 255.0);
}

@fragment
fn fs_raster(in: VOut) -> @location(0) vec4<f32> {
    let cov = raster_cov(in.uv);
    let t = 1.0 / RASTER_PX;
    let up = raster_cov(in.uv + vec2<f32>(0.0, t));
    let down = raster_cov(in.uv - vec2<f32>(0.0, t));
    let right = raster_cov(in.uv + vec2<f32>(t, 0.0));
    let left = raster_cov(in.uv - vec2<f32>(t, 0.0));
    // The border of a cluster: coverage that drops towards a neighbour is drawn in the outline
    // colour, as the outline of the vectors is.
    let drop = max(max(cov - up, cov - down), max(cov - right, cov - left));
    let edge = select(0.0, clamp(drop, 0.0, 1.0), (u.flags & 2u) != 0u);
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
// with a half-pixel gap to its neighbours.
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
        let a = 0.08 + min(1.0, f32(ids.y) / u.boost) * 0.85;
        o.color = vec4<f32>(u.stroke.rgb, a);
        o.bin = 1u;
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
