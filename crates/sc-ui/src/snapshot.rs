//! A picture of a served design without a window: `sc-ui --snapshot FILE.png` connects to `sc
//! serve` the way the window does (the same session, the same `Connected` model, the same tile
//! fetch and cache), switches an overlay on through the rows of the Layers tab, waits for the
//! answers and tiles it needs, fits the die and paints the planned tiles with the paint callback of
//! the canvas (`canvas::frame_layers`, `canvas::tile_callback`) into a texture on any adapter, a
//! software one included. There is no second renderer: the picture is the tile layers of the
//! canvas and the outline of the die; the rest of what egui draws over them (legends, cards,
//! labels, the scale bar) is not in it.
//!
//! `sc-ui --snapshot-dir DIR` draws several views of one design in one session ([`VIEWS`]) and
//! writes what a page needs to show them without the program ([`FACTS`]).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use sc_tiles::heat::HeatMode;

use sc_craft_adapter::theme::{self, Brightness};

use crate::layers::{Col, Mods2, SavedPresets};
use crate::model::{Connected, OpenSpec};
use crate::session::Session;
use crate::tiles::offscreen;
use crate::view_style::LayerScheme;

/// The seconds to wait for the answers of the server and its tiles.
const PATIENCE: Duration = Duration::from_secs(180);

/// A view of `--snapshot-dir`: a name, which is also the name of its file, and the built-in preset
/// of the Layers tab it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// The name: `placement` gives `placement.png`.
    pub name: &'static str,
    /// The preset.
    pub preset: &'static str,
}

/// The views there are, in the order they are drawn when no view is named.
pub const VIEWS: [View; 3] = [
    View {
        name: "placement",
        preset: "Placement",
    },
    View {
        name: "routing",
        preset: "Routing",
    },
    View {
        name: "power",
        preset: "Power grid",
    },
];

/// The file of `--snapshot-dir` that describes the pictures. It is written last, so a folder that
/// has it is complete.
pub const FACTS: &str = "snapshot.json";

/// The overlay of a snapshot, over the placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Overlay {
    /// The placement only.
    None,
    /// The route map: the mode and the routing layers that are summed (every layer when empty).
    Route {
        /// Use, overflow or demand.
        mode: HeatMode,
        /// The names of the layers, as the route lists them.
        layers: Vec<String>,
    },
    /// The rule check: the markers or the bins of the zoom, after the check has run.
    Drc,
    /// The hierarchy colours the server holds.
    Hier,
}

/// An RGBA picture, row 0 at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Width and height in pixels.
    pub size: [u32; 2],
    /// The pixels.
    pub rgba: Vec<u8>,
}

/// Pumps the model of `c` until `done` holds.
#[allow(
    clippy::disallowed_methods,
    reason = "a wait for a server and its tiles is bounded by a timeout, and no result depends on the clock"
)]
fn settle(
    c: &mut Connected,
    what: &str,
    done: impl Fn(&mut Connected) -> bool,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        c.clock = start.elapsed().as_secs_f64();
        c.hier.touch(c.clock);
        c.pump();
        if done(c) {
            return Ok(());
        }
        if start.elapsed() > PATIENCE {
            return Err(format!("timed out waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(c: &mut Connected, id: &str) {
    c.layers.click(id, Col::Visible, Mods2::default());
    c.apply_layers();
}

/// Switches the route map on in the Layers tab with `mode` over `layers`.
fn route_on(c: &mut Connected, mode: HeatMode, layers: &[String]) -> Result<(), String> {
    if !c.layers.item("an.route").is_some_and(|i| i.v) {
        click(c, "an.route");
    }
    settle(c, "the route map", |c| {
        c.routemap.build().is_some()
            || c.routemap
                .state
                .as_ref()
                .is_some_and(|s| matches!(s.state.as_str(), "failed" | "unavailable"))
    })?;
    if let Some(text) = c.routemap.status_text()
        && c.routemap.build().is_none()
    {
        return Err(text);
    }
    // The rows of the mode and the layers exist once the map is ready.
    settle(c, "the rows of the route map", |c| {
        c.layers
            .item("an.route")
            .is_some_and(|i| !i.subs.is_empty())
    })?;
    let key = crate::layers::ROUTE_MODES
        .iter()
        .find(|m| m.2 == mode)
        .map(|m| m.0)
        .ok_or("no such mode")?;
    let subs = c
        .layers
        .item("an.route")
        .map(|i| i.subs.clone())
        .unwrap_or_default();
    let Some(at) = subs.iter().position(|s| s.key == key) else {
        return Err(
            "this route has no capacity recorded: only the demand can be shown (mode demand)"
                .to_owned(),
        );
    };
    c.layers.click_sub("an.route", at, Col::Visible);
    let names: Vec<&str> = subs
        .iter()
        .filter(|s| s.key.starts_with("layer:"))
        .map(|s| s.name.as_str())
        .collect();
    for want in layers {
        if !names.contains(&want.as_str()) {
            return Err(format!(
                "the route has no layer {want}; it has {}",
                names.join(", ")
            ));
        }
    }
    for (k, s) in subs.iter().enumerate() {
        if s.key.starts_with("layer:") {
            let on = layers.is_empty() || layers.contains(&s.name);
            if s.v != on {
                c.layers.click_sub("an.route", k, Col::Visible);
            }
        }
    }
    c.apply_layers();
    Ok(())
}

/// How a picture looks: what the window takes from its settings and the Layers tab. The default
/// is the window's own default (Medium Dark, the generated layer colours, the layers of a fresh
/// design), so a picture depends only on its arguments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// The theme of the workstation (`sc_craft_adapter::theme`).
    pub brightness: Brightness,
    /// The colour scheme of the technology layers.
    pub scheme: LayerScheme,
    /// A built-in or saved preset of the Layers tab to apply before the overlay.
    pub preset: Option<String>,
    /// The saved presets, as the window loads them.
    pub presets: SavedPresets,
}

/// What a snapshot is.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The size of the picture in pixels.
    pub size: [u32; 2],
    /// The look of the picture.
    pub look: Look,
    /// The overlay.
    pub overlay: Overlay,
}

/// The brightness named `text`: `dark`, `medium-dark`, `medium-light` or `light`.
///
/// # Errors
/// The names there are, when `text` is none of them.
pub fn parse_brightness(text: &str) -> Result<Brightness, String> {
    match text {
        "dark" => Ok(Brightness::Dark),
        "medium-dark" => Ok(Brightness::MediumDark),
        "medium-light" => Ok(Brightness::MediumLight),
        "light" => Ok(Brightness::Light),
        other => Err(format!(
            "no theme {other}; there are dark, medium-dark, medium-light and light"
        )),
    }
}

/// The layer colour scheme named `text`: `generated` or `classic`.
///
/// # Errors
/// The names there are, when `text` is none of them.
pub fn parse_scheme(text: &str) -> Result<LayerScheme, String> {
    match text {
        "generated" => Ok(LayerScheme::Generated),
        "classic" => Ok(LayerScheme::Classic),
        other => Err(format!(
            "no scheme {other}; there are generated and classic"
        )),
    }
}

/// The views named in `text`, separated by commas.
///
/// # Errors
/// The names there are, when one of `text` is none of them.
pub fn parse_views(text: &str) -> Result<Vec<View>, String> {
    text.split(',')
        .map(|name| {
            VIEWS
                .iter()
                .find(|v| v.name == name)
                .copied()
                .ok_or_else(|| {
                    let names: Vec<&str> = VIEWS.iter().map(|v| v.name).collect();
                    format!("no view {name}; there are {}", names.join(", "))
                })
        })
        .collect()
}

/// The look the window would start with from its saved settings: the file `path`, or the one the
/// window writes (`app.ron` in the data folder of the application, `eframe::storage_dir`). A
/// missing file or entry gives the default look and a note. Settings that cannot be read give the
/// default look and a note too, as the window keeps its defaults and says so. The scheme is not
/// saved by the window, so it is the default.
///
/// # Errors
/// The file exists and cannot be read as a settings file.
pub fn window_settings(path: Option<&Path>) -> Result<(Look, Vec<String>), String> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => eframe::storage_dir(sc_craft_adapter::brand::APP_NAME)
            .ok_or("this system has no data folder for the window settings")?
            .join("app.ron"),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((
                Look::default(),
                vec![format!("{} does not exist: the defaults", path.display())],
            ));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let entries: std::collections::BTreeMap<String, String> =
        ron::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(saved) = entries.get(crate::settings::KEY) else {
        return Ok((
            Look::default(),
            vec![format!(
                "{} holds no UI settings: the defaults",
                path.display()
            )],
        ));
    };
    Ok(match crate::settings::decode(saved) {
        Ok(prefs) => (
            Look {
                brightness: prefs.brightness,
                presets: SavedPresets::load(&prefs.layer_presets),
                ..Look::default()
            },
            Vec::new(),
        ),
        Err(error) => (Look::default(), vec![format!("{error}: the defaults")]),
    })
}

/// The egui context of a picture: the theme set through `sc_craft_adapter::theme::apply`, as the
/// window does, and the colour scheme of the layers.
#[must_use]
pub fn context(look: &Look) -> egui::Context {
    let ctx = egui::Context::default();
    theme::apply(&ctx, look.brightness);
    crate::kit::install(&ctx, theme::tokens(look.brightness));
    crate::view_style::set_scheme(&ctx, look.scheme);
    ctx
}

/// Draws the view of `c` as `o` says and returns the picture. The model must be connected: it is
/// pumped here until the answers and tiles the overlay needs are in.
///
/// # Errors
/// Why the picture cannot be made: no adapter, an answer that does not come, an overlay or preset
/// the design does not have.
pub fn render(c: &mut Connected, o: &Options) -> Result<Image, String> {
    render_in(c, &context(&o.look), o)
}

/// [`render`] in the context `ctx` of its look.
fn render_in(c: &mut Connected, ctx: &egui::Context, o: &Options) -> Result<Image, String> {
    if let Some(name) = &o.look.preset {
        if c.layers.apply_preset(name, &o.look.presets).is_none() {
            let mut names: Vec<&str> = crate::layers::BUILTIN.to_vec();
            names.extend(o.look.presets.names());
            return Err(format!("no preset {name}; there are {}", names.join(", ")));
        }
        c.apply_layers();
    }
    match &o.overlay {
        Overlay::None => {}
        Overlay::Route { mode, layers } => route_on(c, *mode, layers)?,
        Overlay::Drc => {
            c.drc.run();
            settle(c, "the rule check", |c| c.drc.build().is_some())?;
            if !c.layers.item("an.drc").is_some_and(|i| i.v) {
                click(c, "an.drc");
            }
        }
        Overlay::Hier => {
            settle(c, "the hierarchy colours", |c| {
                crate::hier::tilelayer::group_name(&c.hier).is_some()
            })
            .map_err(|_| "the server holds no hierarchy colours".to_owned())?;
        }
    }
    frame(c, ctx, o.size)
}

/// The camera that fits the box `die` (DBU) to a picture of `size` pixels with a little margin.
fn fit(die: [f64; 4], size: [u32; 2]) -> crate::tiles::Camera {
    let (dw, dh) = ((die[2] - die[0]).max(1.0), (die[3] - die[1]).max(1.0));
    crate::tiles::Camera {
        center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
        scale: (f64::from(size[0]) / dw).min(f64::from(size[1]) / dh) * 0.96,
    }
}

/// The picture of `size` pixels as the canvas of a window at one pixel per point.
#[allow(
    clippy::cast_precision_loss,
    reason = "a picture is far below 2^24 pixels wide"
)]
fn canvas_of(size: [u32; 2]) -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32))
}

/// Draws the outline of the die into `image`, one pixel wide, in the colour of the window. The
/// sides are the ones the window draws, and each runs along an axis.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the pixels are clamped to the picture before they are integers"
)]
fn outline(image: &mut Image, sides: &[[egui::Pos2; 2]], color: egui::Color32) {
    let [w, h] = image.size;
    if w == 0 || h == 0 {
        return;
    }
    let pixel = |v: f32, n: u32| (v.max(0.0) as u32).min(n - 1);
    let inside = canvas_of(image.size);
    for side in sides {
        let line = egui::Rect::from_two_pos(side[0], side[1]);
        if !inside.intersects(line) {
            continue;
        }
        for y in pixel(line.min.y, h)..=pixel(line.max.y, h) {
            for x in pixel(line.min.x, w)..=pixel(line.max.x, w) {
                let at = (y as usize * w as usize + x as usize) * 4;
                image.rgba[at..at + 4].copy_from_slice(&color.to_opaque().to_array());
            }
        }
    }
}

/// The frame of the die of `c` in `ctx` at `size` pixels: the die fitted with a little margin, the
/// tiles of the plan waited for, and the layers of the canvas painted over the canvas colour of the
/// theme of `ctx` with the paint callback of the window, and the outline of the die on top. The one
/// function of the picture, so a picture in a theme is the frame the window draws in that theme.
///
/// # Errors
/// No adapter, tiles that do not come, or tiles that did not reach the adapter.
#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "the wait is bounded by a timeout and no result depends on the clock; sizes are far below 2^24"
)]
pub fn frame(c: &mut Connected, ctx: &egui::Context, size: [u32; 2]) -> Result<Image, String> {
    let [w, h] = size;
    let (device, queue) = offscreen::device().ok_or("no graphics adapter")?;
    let cam = fit(c.die(), size);
    c.cam = cam;
    let view = [f64::from(w), f64::from(h)];
    // The styles of the technology layers of this design, as the window installs them each frame.
    crate::view_style::install(ctx, &c.catalog);
    let style = crate::view_style::overlay_style(ctx);
    // The frame paints with a GPU state of its own, so what an earlier frame of this model
    // uploaded is uploaded again.
    c.core.gpu_lost();
    let start = Instant::now();
    let mut calm = 0;
    let (plan, layers) = loop {
        c.clock = start.elapsed().as_secs_f64();
        c.hier.touch(c.clock);
        c.pump();
        c.core.poll(c.clock);
        let layers = crate::canvas::frame_layers(c, ctx, &style, 1.0);
        let plan = c.core.plan(&cam, view, 1.0, c.clock);
        // Every needed tile known, and a moment longer for the uploads that follow.
        calm = if plan.sharp && plan.no_hole && !c.core.reuploading() {
            calm + 1
        } else {
            0
        };
        if calm >= 20 {
            break (plan, layers);
        }
        if start.elapsed() > PATIENCE {
            return Err("timed out waiting for the tiles".to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let (drc, route) = crate::canvas::frame_params(c, &style, 1.0, plan.z);
    let cb = crate::canvas::tile_callback(
        c,
        ctx,
        &plan,
        (&cam, [0.0; 2], [w as f32, h as f32]),
        1.0,
        (layers.ctree, drc, layers.hier, route),
    );
    let look = sc_render::style_for(ctx);
    let back = look.background;
    let clear = [back.r(), back.g(), back.b(), back.a()].map(|v| f64::from(v) / 255.0);
    let (rgba, _, _, missing) = offscreen::paint(&device, &queue, &cb, 1.0, [w, h], clear)?;
    if missing > 0 {
        return Err(format!(
            "{missing} of the {} tiles of the picture are not on the graphics adapter",
            cb.draws.len()
        ));
    }
    let mut image = Image { size: [w, h], rgba };
    let sides = crate::canvas::die_sides(c.die(), &cam, canvas_of(size));
    let die = look.object(sc_render::ObjectRole::Die).stroke.color;
    outline(&mut image, &sides, die);
    Ok(image)
}

/// Writes `image` as a PNG.
///
/// # Errors
/// Why the file cannot be written.
pub fn write_png(path: &Path, image: &Image) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), image.size[0], image.size[1]);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&image.rgba).map_err(|e| e.to_string())
}

/// Opens the server `spec` the way the window does, draws the snapshot `o` and writes it to `out`.
///
/// # Errors
/// Why the server did not open, or why the picture was not made or written.
pub fn run(spec: &OpenSpec, o: &Options, out: &Path) -> Result<(), String> {
    let image = render(&mut connect(spec)?, o)?;
    write_png(out, &image)
}

/// The tile requests a picture sends at once: the tiles of a large one. A server that builds tiles
/// on request fills those that arrive together in one pass over the design.
const REQUESTS: usize = 128;

/// `spec` with a server that builds the tiles on request, when the snapshot starts the server: a
/// picture needs a few tiles of the pyramid. A live session needs them all.
fn on_demand(spec: &OpenSpec) -> OpenSpec {
    let mut spec = spec.clone();
    match &mut spec {
        OpenSpec::Local(s) => s.on_demand = !s.live,
        OpenSpec::Remote(s) => {
            if let Some(start) = &mut s.start {
                start.on_demand = start.live_work.is_none();
            }
        }
        OpenSpec::Socket(_) => {}
    }
    spec
}

/// Opens the server `spec` the way the window does, with a server of its own that builds only the
/// tiles of the pictures.
fn connect(spec: &OpenSpec) -> Result<Connected, String> {
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let cancel = AtomicBool::new(false);
    let session = match &on_demand(spec) {
        OpenSpec::Socket(path) => Session::open_socket(path, repaint.clone())?,
        OpenSpec::Local(s) => Session::open_local(s, repaint.clone(), &cancel)?,
        OpenSpec::Remote(s) => Session::open_remote(s, repaint.clone(), &cancel)?,
    };
    Ok(Connected::with_requests(session, repaint, REQUESTS))
}

/// Opens the server `spec` once, draws each of `views` in the look and size of `o` and writes the
/// pictures and [`FACTS`] into the folder `dir`, which is made when it does not exist.
///
/// # Errors
/// Why the server did not open, or why a file was not made or written.
pub fn run_views(spec: &OpenSpec, o: &Options, views: &[View], dir: &Path) -> Result<(), String> {
    write_views(&mut connect(spec)?, o, views, dir)
}

/// Draws `views` of `c` into `dir`: see [`run_views`].
///
/// # Errors
/// Why a file was not made or written.
pub fn write_views(
    c: &mut Connected,
    o: &Options,
    views: &[View],
    dir: &Path,
) -> Result<(), String> {
    let said = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    std::fs::create_dir_all(dir).map_err(|e| said(dir, e))?;
    let facts_path = dir.join(FACTS);
    // Facts of an earlier run do not describe the pictures of this one.
    match std::fs::remove_file(&facts_path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(said(&facts_path, e)),
        _ => {}
    }
    let mut drawn = Vec::with_capacity(views.len());
    for view in views {
        let o = Options {
            look: Look {
                preset: Some(view.preset.to_owned()),
                ..o.look.clone()
            },
            ..o.clone()
        };
        let ctx = context(&o.look);
        let image = render_in(c, &ctx, &o)?;
        let file = format!("{}.png", view.name);
        write_png(&dir.join(&file), &image)?;
        drawn.push(serde_json::json!({
            "name": view.name,
            "file": file,
            "layers": legend(c, &ctx),
        }));
    }
    let mut text = serde_json::to_string_pretty(&facts(c, o.size, &drawn))
        .map_err(|e| format!("{}: {e}", facts_path.display()))?;
    text.push('\n');
    std::fs::write(&facts_path, text).map_err(|e| said(&facts_path, e))
}

/// The rows of the Layers tab that have shapes in the picture, with their colour: the placement
/// kinds, then the technology layers from the lowest to the highest. A layer whose shapes are all of
/// a kind or class that is off is not in it.
fn legend(c: &Connected, ctx: &egui::Context) -> Vec<serde_json::Value> {
    use crate::layers::{Count, What};
    let style = sc_render::style_for(ctx);
    let shown = c.visibility();
    let drawn = |layer: u16| {
        let counts = &c.core.meta().counts;
        // A server that sends no counts leaves it open what a layer has.
        counts.is_empty()
            || counts
                .iter()
                .any(|&(l, kind, n)| l == layer && n > 0 && shown.shows(layer, kind))
    };
    let mut out = Vec::new();
    for item in c.layers.groups.iter().flat_map(|g| &g.items) {
        let (group, color, has) = match item.what {
            What::Place(kind) => (
                "placement",
                style.object(crate::view_style::placement_role(kind)),
                item.count != Count::N(0),
            ),
            What::Tech(layer) => (
                "technology",
                style.technology(u32::from(layer)),
                drawn(layer),
            ),
            _ => continue,
        };
        if item.v && has {
            let [r, g, b, _] = color.stroke.color.to_opaque().to_array();
            out.push(serde_json::json!({
                "name": item.name,
                "group": group,
                "color": format!("#{r:02x}{g:02x}{b:02x}"),
            }));
        }
    }
    out
}

/// The facts of the pictures `views` of `c`: the die in database units, in microns and in pixels
/// of the pictures, the shapes the design has, and what the build of the tiles left out.
fn facts(c: &Connected, size: [u32; 2], views: &[serde_json::Value]) -> serde_json::Value {
    let meta = c.core.meta();
    let cam = fit(c.die(), size);
    let die = meta.die.map(|d| {
        let canvas = canvas_of(size);
        let low = crate::canvas::screen_point(canvas, &cam, [d[0], d[1]]);
        let high = crate::canvas::screen_point(canvas, &cam, [d[2], d[3]]);
        serde_json::json!({
            "dbu": d,
            "um": meta.dbu_per_micron.map(|n| d.map(|v| v / f64::from(n))),
            // Row 0 of a picture is at the top: the left, top, right and bottom side.
            "px": [low[0], high[1], high[0], low[1]],
        })
    });
    let shapes: Vec<serde_json::Value> = meta
        .counts
        .iter()
        .map(|&(layer, kind, count)| {
            serde_json::json!({
                "layer": meta.tech.get(usize::from(layer)),
                "kind": kind.name(),
                "count": count,
            })
        })
        .collect();
    let notes: Vec<serde_json::Value> = meta
        .notes
        .iter()
        .map(|n| serde_json::json!({ "code": n.code, "text": n.text }))
        .collect();
    serde_json::json!({
        "version": 1,
        "content_id": meta.cid,
        "size": size,
        "dbu_per_micron": meta.dbu_per_micron,
        "die": die,
        "views": views,
        "shapes": shapes,
        "notes": notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_craft_adapter::docking::Workspace;

    fn app_ron(dir: &Path, entries: &[(&str, &str)]) -> std::path::PathBuf {
        let map: std::collections::BTreeMap<&str, &str> = entries.iter().copied().collect();
        let path = dir.join("app.ron");
        std::fs::write(&path, ron::to_string(&map).unwrap()).unwrap();
        path
    }

    #[test]
    fn the_default_look_is_the_window_default_and_the_names_of_the_flags_are_exact() {
        let look = Look::default();
        assert_eq!(look.brightness, Brightness::MediumDark);
        assert_eq!(look.scheme, LayerScheme::Generated);
        assert_eq!(look.preset, None);
        for (name, b) in [
            ("dark", Brightness::Dark),
            ("medium-dark", Brightness::MediumDark),
            ("medium-light", Brightness::MediumLight),
            ("light", Brightness::Light),
        ] {
            assert_eq!(parse_brightness(name), Ok(b));
        }
        assert_eq!(
            parse_brightness("Medium Dark").unwrap_err(),
            "no theme Medium Dark; there are dark, medium-dark, medium-light and light"
        );
        assert_eq!(parse_scheme("classic"), Ok(LayerScheme::Classic));
        assert_eq!(parse_scheme("generated"), Ok(LayerScheme::Generated));
        assert_eq!(
            parse_scheme("x").unwrap_err(),
            "no scheme x; there are generated and classic"
        );
    }

    #[test]
    fn views_are_named_and_an_unknown_one_is_refused_with_the_names_there_are() {
        assert_eq!(
            parse_views("power,placement"),
            Ok(vec![VIEWS[2], VIEWS[0]]),
            "in the order they are named"
        );
        for bad in ["density", "", "placement,"] {
            let name = bad.trim_start_matches("placement,");
            assert_eq!(
                parse_views(bad).unwrap_err(),
                format!("no view {name}; there are placement, routing, power")
            );
        }
        // Every view shows a preset the Layers tab has.
        for v in VIEWS {
            assert!(crate::layers::BUILTIN.contains(&v.preset), "{v:?}");
        }
    }

    #[test]
    fn the_outline_is_one_pixel_wide_and_stays_in_the_picture() {
        let red = egui::Color32::from_rgb(255, 0, 0);
        let draw = |die: [f64; 4], cam: &crate::tiles::Camera| {
            let mut image = Image {
                size: [20, 10],
                rgba: vec![0; 20 * 10 * 4],
            };
            let sides = crate::canvas::die_sides(die, cam, canvas_of(image.size));
            outline(&mut image, &sides, red);
            let hit = |x: usize, y: usize| image.rgba[(y * 20 + x) * 4] == 255;
            (0..10)
                .map(|y| (0..20).map(|x| if hit(x, y) { '#' } else { '.' }).collect())
                .collect::<Vec<String>>()
        };
        let cam = crate::tiles::Camera {
            center: [0.0, 0.0],
            scale: 1.0,
        };
        let got = draw([-5.0, -2.0, 5.0, 3.0], &cam);
        assert_eq!(got[2], ".....###########....");
        for row in &got[3..7] {
            assert_eq!(row, ".....#.........#....");
        }
        assert_eq!(got[7], ".....###########....");
        assert_eq!(got.join("").matches('#').count(), 2 * 11 + 2 * 4);
        // A die larger than the picture has no side in it.
        let got = draw([-50.0, -50.0, 50.0, 50.0], &cam);
        assert_eq!(got.join("").matches('#').count(), 0, "{got:?}");
    }

    #[test]
    fn the_window_settings_give_the_saved_theme() {
        let dir = tempfile::tempdir().unwrap();
        let text = crate::settings::encode(
            Brightness::MediumLight,
            &Workspace::default(),
            false,
            false,
            "",
        )
        .unwrap();
        let path = app_ron(dir.path(), &[(crate::settings::KEY, &text)]);
        let (look, notes) = window_settings(Some(&path)).unwrap();
        assert_eq!(look.brightness, Brightness::MediumLight);
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn settings_that_cannot_be_read_give_the_defaults_and_a_note_as_the_window_does() {
        let dir = tempfile::tempdir().unwrap();
        // Text that is not settings: the window keeps its defaults and says so.
        let path = app_ron(dir.path(), &[(crate::settings::KEY, "{not settings")]);
        let (look, notes) = window_settings(Some(&path)).unwrap();
        assert_eq!(look, Look::default());
        assert!(
            notes.len() == 1 && notes[0].starts_with("Cannot read UI settings"),
            "{notes:?}"
        );
        // No entry of ours, and no file at all.
        let path = app_ron(dir.path(), &[("other", "x")]);
        let (look, notes) = window_settings(Some(&path)).unwrap();
        assert_eq!((look, notes.len()), (Look::default(), 1));
        let (look, notes) = window_settings(Some(&dir.path().join("none.ron"))).unwrap();
        assert_eq!(look, Look::default());
        assert!(
            notes[0].ends_with("does not exist: the defaults"),
            "{notes:?}"
        );
        // A file that is not RON is an error, not a silent default.
        std::fs::write(dir.path().join("bad.ron"), "(((").unwrap();
        assert!(window_settings(Some(&dir.path().join("bad.ron"))).is_err());
    }
    #[test]
    fn a_snapshot_asks_its_own_server_for_tiles_on_request_unless_it_is_live() {
        let local = |live| {
            OpenSpec::Local(crate::session::LocalSpec {
                sc: "siliconcraft".into(),
                checkpoint: "c.sckpt".into(),
                live,
                on_demand: false,
            })
        };
        let remote = |live_work: Option<&str>| {
            OpenSpec::Remote(crate::session::RemoteSpec {
                ssh: "ssh".into(),
                host: "h".into(),
                run_dir: "/r".into(),
                start: Some(crate::session::RemoteStart {
                    sc: "siliconcraft".into(),
                    checkpoint: "c.sckpt".into(),
                    live_work: live_work.map(str::to_owned),
                    on_demand: false,
                }),
            })
        };
        for (spec, want) in [
            (local(false), true),
            (local(true), false),
            (remote(None), true),
            (remote(Some("/w")), false),
        ] {
            let got = match on_demand(&spec) {
                OpenSpec::Local(s) => s.on_demand,
                OpenSpec::Remote(s) => s.start.unwrap().on_demand,
                OpenSpec::Socket(_) => unreachable!("the kind does not change"),
            };
            assert_eq!(got, want, "{spec:?}");
        }
    }
}
