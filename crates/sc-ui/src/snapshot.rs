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

use sc_craft_adapter::theme::{self, Brightness};

use crate::layers::{Col, Mods2, SavedPresets};
use crate::model::{Connected, OpenSpec};
use crate::session::Session;
use crate::tiles::offscreen;
use crate::view_style::LayerScheme;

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
    let ctx = context(&o.look);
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
    frame(c, &ctx, o.size)
}

/// The frame of the die of `c` in `ctx` at `size` pixels: the die fitted with a little margin, the
/// tiles of the plan waited for, and the layers of the canvas painted over the canvas colour of the
/// theme of `ctx` with the paint callback of the window. The one function of the picture, so a
/// picture in a theme is the frame the window draws in that theme.
///
/// # Errors
/// No adapter, or tiles that do not come.
#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::similar_names,
    reason = "the wait is bounded by a timeout and no result depends on the clock; sizes are far below 2^24"
)]
pub fn frame(c: &mut Connected, ctx: &egui::Context, size: [u32; 2]) -> Result<Image, String> {
    let [w, h] = size;
    let (device, queue) = offscreen::device().ok_or("no graphics adapter")?;
    // The die fitted to the picture, a little margin around it.
    let die = c.die();
    let (dw, dh) = ((die[2] - die[0]).max(1.0), (die[3] - die[1]).max(1.0));
    let cam = crate::tiles::Camera {
        center: [f64::midpoint(die[0], die[2]), f64::midpoint(die[1], die[3])],
        scale: (f64::from(w) / dw).min(f64::from(h) / dh) * 0.96,
    };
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
    let back = sc_render::style_for(ctx).background;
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
}
