//! A picture of a served design without a window: `sc-ui --snapshot FILE.png` connects to `sc
//! serve` the way the window does (the same session, the same `Connected` model, the same tile
//! fetch and cache), switches an overlay on through the rows of the Layers tab, waits for the
//! answers and tiles it needs, fits the die and paints the planned tiles with the paint callback of
//! the canvas (`canvas::frame_layers`, `canvas::tile_callback`) into a texture on any adapter, a
//! software one included. There is no second renderer: the picture is the tile layers of the
//! canvas; what egui draws over them (legends, cards, labels, the scale bar) is not in it.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use sc_tiles::heat::HeatMode;

use crate::layers::{Col, Mods2};
use crate::model::{Connected, OpenSpec};
use crate::session::Session;
use crate::tiles::offscreen;

/// The seconds to wait for the answers of the server and its tiles.
const PATIENCE: Duration = Duration::from_secs(180);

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

/// What a snapshot is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// The size of the picture in pixels.
    pub size: [u32; 2],
    /// The dark theme, else the light one.
    pub dark: bool,
    /// The overlay.
    pub overlay: Overlay,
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

/// Draws the view of `c` as `o` says and returns the picture. The model must be connected: it is
/// pumped here until the answers and tiles the overlay needs are in.
///
/// # Errors
/// Why the picture cannot be made: no adapter, an answer that does not come, an overlay the
/// design does not have.
#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "the wait is bounded by a timeout and no result depends on the clock; sizes are far below 2^24"
)]
pub fn render(c: &mut Connected, o: &Options) -> Result<Image, String> {
    let [w, h] = o.size;
    let (device, queue) = offscreen::device().ok_or("no graphics adapter")?;
    let ctx = egui::Context::default();
    ctx.set_theme(if o.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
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
    // The die fitted to the picture, a little margin around it.
    let die = c.die();
    let (dw, dh) = ((die[2] - die[0]).max(1.0), (die[3] - die[1]).max(1.0));
    let cam = crate::tiles::Camera {
        center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
        scale: (f64::from(w) / dw).min(f64::from(h) / dh) * 0.96,
    };
    c.cam = cam;
    let view = [f64::from(w), f64::from(h)];
    let style = crate::view_style::overlay_style(&ctx);
    let start = Instant::now();
    let mut calm = 0;
    let (plan, layers) = loop {
        c.clock = start.elapsed().as_secs_f64();
        c.hier.touch(c.clock);
        c.pump();
        c.core.poll(c.clock);
        let layers = crate::canvas::frame_layers(c, &ctx, &style, 1.0);
        let plan = c.core.plan(&cam, view, 1.0, c.clock);
        // Every needed tile known, and a moment longer for the uploads that follow.
        calm = if plan.sharp && plan.no_hole {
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
        &ctx,
        &plan,
        (&cam, [0.0; 2], [w as f32, h as f32]),
        1.0,
        (layers.ctree, drc, layers.hier, route),
    );
    let back = sc_render::style_for(&ctx).background;
    let clear = [back.r(), back.g(), back.b(), back.a()].map(|v| f64::from(v) / 255.0);
    let (rgba, _, _) = offscreen::paint(&device, &queue, &cb, 1.0, [w, h], clear)?;
    Ok(Image { size: [w, h], rgba })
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
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let cancel = AtomicBool::new(false);
    let session = match spec {
        OpenSpec::Socket(path) => Session::open_socket(path, repaint.clone())?,
        OpenSpec::Local(s) => Session::open_local(s, repaint.clone(), &cancel)?,
        OpenSpec::Remote(s) => Session::open_remote(s, repaint.clone(), &cancel)?,
    };
    let mut c = Connected::new(session, repaint);
    let image = render(&mut c, o)?;
    write_png(out, &image)
}
