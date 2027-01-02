//! `sc-ui [--local CHECKPOINT [--live]] [--socket PATH] [--remote HOST RUN_DIR [--start CHECKPOINT [--live-work DIR]]]`
//!
//! With `--snapshot FILE.png` there is no window: the design is drawn into a picture of `--size
//! WxH` (default 1024x1024) with `--overlay none|route|drc|hier`; the route map takes
//! `--route-mode use|overflow|demand` and `--route-layers met1,met2`. The look is the window's
//! default (Medium Dark, generated layer colours) unless `--window-settings [FILE]` reads the saved
//! settings of the window; `--theme dark|medium-dark|medium-light|light`, `--scheme
//! generated|classic` and `--preset NAME` override either.
//!
//! With `--snapshot-dir DIR` there is no window either: each view of `--views
//! placement,routing,power` (default: all) is drawn into `DIR/<view>.png` at `--size`, in the look
//! of `--theme`, `--scheme` and `--window-settings`, and `DIR/snapshot.json` has the die, the
//! layers of each view with their colours, the shape counts and the notes of the build.
//!
//! With `--export-web DIR` there is no window either: the design of `--local CHECKPOINT` is
//! written to `DIR` as the files of a static snapshot (`--title TEXT` names it, `--hier-depth N`,
//! `--hier-nodes N`, `--colour-depths N` and `--paths N` bound what is saved). The browser build of this binary is `sc_ui::web`.

use sc_ui::snapshot::{Look, Options, Overlay, VIEWS, View};
use sc_ui::{LocalSpec, OpenSpec, RemoteSpec, RemoteStart};

/// What the command line asks for: a server to open and, for a picture, where it goes and what it
/// shows.
struct Args {
    spec: Option<OpenSpec>,
    snapshot: Option<(Output, Options)>,
    export: Option<sc_ui::export::Options>,
}

/// Where the pictures go: one file, or a folder with a file for each view.
enum Output {
    File(std::path::PathBuf),
    Views(std::path::PathBuf, Vec<View>),
}

/// The output of `--snapshot` or `--snapshot-dir`. A view is a preset without an overlay, so a
/// folder of views takes neither.
fn output_of(
    file: Option<std::path::PathBuf>,
    dir: Option<std::path::PathBuf>,
    views: Option<Vec<View>>,
    has_preset: bool,
    has_overlay: bool,
) -> Result<Option<Output>, String> {
    match (file, dir) {
        (Some(_), Some(_)) => Err("use one of --snapshot and --snapshot-dir".into()),
        (_, Some(_)) if has_preset || has_overlay => Err(
            "--snapshot-dir takes no --preset and no --overlay: --views names what it draws".into(),
        ),
        (_, Some(dir)) => Ok(Some(Output::Views(
            dir,
            views.unwrap_or_else(|| VIEWS.to_vec()),
        ))),
        (_, None) if views.is_some() => Err("--views needs --snapshot-dir".into()),
        (file, None) => Ok(file.map(Output::File)),
    }
}

/// The overlay named `name`, with the mode and layers of the route map.
fn overlay_of(
    name: &str,
    mode: sc_tiles::heat::HeatMode,
    layers: Vec<String>,
) -> Result<Overlay, String> {
    match name {
        "none" => Ok(Overlay::None),
        "route" => Ok(Overlay::Route { mode, layers }),
        "drc" => Ok(Overlay::Drc),
        "hier" => Ok(Overlay::Hier),
        _ => Err("--overlay is none, route, drc or hier".into()),
    }
}

/// The look: the defaults, or the window's saved settings when asked, then the flags.
fn look_of(
    window_settings: Option<&Option<std::path::PathBuf>>,
    theme: Option<String>,
    scheme: Option<String>,
    preset: Option<String>,
) -> Result<Look, String> {
    let mut look = Look::default();
    if let Some(path) = window_settings {
        let (saved, notes) = sc_ui::snapshot::window_settings(path.as_deref())?;
        for note in notes {
            eprintln!("note: {note}");
        }
        look = saved;
    }
    if let Some(t) = theme {
        look.brightness = sc_ui::snapshot::parse_brightness(&t)?;
    }
    if let Some(s) = scheme {
        look.scheme = sc_ui::snapshot::parse_scheme(&s)?;
    }
    if preset.is_some() {
        look.preset = preset;
    }
    Ok(look)
}

/// Reads `flag` into the options of the export; false when it is not one of its flags.
fn export_flag(
    flag: &str,
    args: &mut impl Iterator<Item = String>,
    o: &mut sc_ui::export::Options,
) -> Result<bool, String> {
    let mut value = |what: &str| args.next().ok_or(format!("{flag} needs {what}"));
    match flag {
        "--export-web" => o.out = value("a folder")?.into(),
        "--title" => o.title = value("a text")?,
        "--hier-depth" => {
            o.hier_depth = value("a number of levels")?
                .parse()
                .map_err(|_| "--hier-depth is a number")?;
        }
        "--hier-nodes" => {
            o.hier_nodes = value("a number of nodes")?
                .parse()
                .map_err(|_| "--hier-nodes is a number")?;
        }
        "--colour-depths" => {
            o.colour_depths = value("a number of levels")?
                .parse()
                .map_err(|_| "--colour-depths is a number")?;
        }
        "--paths" => {
            o.paths = value("a number of paths")?
                .parse()
                .map_err(|_| "--paths is a number")?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The size `WxH`.
fn size_of(text: &str) -> Result<[u32; 2], String> {
    let (w, h) = text.split_once('x').ok_or("--size is WxH")?;
    Ok([
        w.parse().map_err(|_| "--size is WxH")?,
        h.parse().map_err(|_| "--size is WxH")?,
    ])
}

/// The server of a checkpoint on this machine.
fn local_spec(checkpoint: &str, live: bool) -> OpenSpec {
    OpenSpec::Local(LocalSpec {
        sc: std::env::var_os("SC_BIN").map_or_else(|| "siliconcraft".into(), Into::into),
        checkpoint: checkpoint.into(),
        live,
        on_demand: false,
    })
}

/// The server of a checkpoint on the other machine.
fn remote_start(checkpoint: String, live_work: Option<String>) -> RemoteStart {
    RemoteStart {
        sc: std::env::var("SC_REMOTE_BIN").unwrap_or_else(|_| "siliconcraft".into()),
        checkpoint,
        live_work,
        on_demand: false,
    }
}

fn parse() -> Result<Args, String> {
    let mut args = std::env::args().skip(1).peekable();
    let mut spec: Option<OpenSpec> = None;
    let mut live = false;
    let mut start: Option<String> = None;
    let mut live_work: Option<String> = None;
    let mut remote: Option<(String, String)> = None;
    let mut local: Option<String> = None;
    let mut out: Option<std::path::PathBuf> = None;
    let mut dir: Option<std::path::PathBuf> = None;
    let mut views: Option<Vec<View>> = None;
    let mut size = [1024u32, 1024];
    let mut theme: Option<String> = None;
    let mut scheme: Option<String> = None;
    let mut preset: Option<String> = None;
    // `--window-settings` alone reads the file the window writes, with a path that one.
    let mut window_settings: Option<Option<std::path::PathBuf>> = None;
    let mut overlay = "none".to_owned();
    let mut mode = sc_tiles::heat::HeatMode::Use;
    let mut layers: Vec<String> = Vec::new();
    let mut export = sc_ui::export::Options::default();
    while let Some(a) = args.next() {
        if export_flag(&a, &mut args, &mut export)? {
            continue;
        }
        let mut value = |what: &str| args.next().ok_or(format!("{a} needs {what}"));
        match a.as_str() {
            "--local" => local = Some(value("a checkpoint")?),
            "--live" => live = true,
            "--socket" => spec = Some(OpenSpec::Socket(value("a path")?.into())),
            "--remote" => {
                let host = value("a host")?;
                let dir = args.next().ok_or("--remote needs a run directory")?;
                remote = Some((host, dir));
            }
            "--start" => start = Some(value("a checkpoint on the host")?),
            "--live-work" => live_work = Some(value("a directory on the host")?),
            "--snapshot" => out = Some(value("a PNG file")?.into()),
            "--snapshot-dir" => dir = Some(value("a folder")?.into()),
            "--views" => {
                let names = value("placement, routing or power")?;
                views = Some(sc_ui::snapshot::parse_views(&names)?);
            }
            "--size" => size = size_of(&value("WxH")?)?,
            "--theme" => theme = Some(value("dark, medium-dark, medium-light or light")?),
            "--scheme" => scheme = Some(value("generated or classic")?),
            "--preset" => preset = Some(value("a preset of the Layers tab")?),
            "--window-settings" => {
                let path = args.next_if(|n| !n.starts_with("--")).map(Into::into);
                window_settings = Some(path);
            }
            "--overlay" => overlay = value("none, route, drc or hier")?,
            "--route-mode" => {
                mode = match value("use, overflow or demand")?.as_str() {
                    "use" => sc_tiles::heat::HeatMode::Use,
                    "overflow" => sc_tiles::heat::HeatMode::Overflow,
                    "demand" => sc_tiles::heat::HeatMode::Demand,
                    _ => return Err("--route-mode is use, overflow or demand".into()),
                };
            }
            "--route-layers" => {
                layers = value("layer names")?
                    .split(',')
                    .map(str::to_owned)
                    .collect();
            }
            other => return Err(format!("unexpected argument {other}")),
        }
    }
    if let Some(checkpoint) = local {
        spec = Some(local_spec(&checkpoint, live));
    }
    if let Some((host, run_dir)) = remote {
        spec = Some(OpenSpec::Remote(RemoteSpec {
            ssh: "ssh".into(),
            host,
            run_dir,
            start: start.map(|checkpoint| remote_start(checkpoint, live_work)),
        }));
    }
    let overlay = overlay_of(&overlay, mode, layers)?;
    let out = output_of(out, dir, views, preset.is_some(), overlay != Overlay::None)?;
    let look = look_of(window_settings.as_ref(), theme, scheme, preset)?;
    let snapshot = out.map(|p| {
        (
            p,
            Options {
                size,
                look,
                overlay,
            },
        )
    });
    Ok(Args {
        spec,
        snapshot,
        export: (!export.out.as_os_str().is_empty()).then_some(export),
    })
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Args {
        spec,
        snapshot,
        export,
    } = parse()?;
    if let Some(export) = export {
        let Some(OpenSpec::Local(local)) = spec else {
            return Err("--export-web needs --local CHECKPOINT".into());
        };
        let report = sc_ui::export::run(&local, &export)?;
        println!(
            "export-web: {} files, {} bytes ({} tiles, {} answers), largest {} bytes: {}",
            report.files,
            report.bytes,
            report.tiles,
            report.answers,
            report.largest.0,
            report.largest.1
        );
        return Ok(());
    }
    if let Some((out, options)) = snapshot {
        let spec = spec.ok_or("a snapshot needs --local, --socket or --remote")?;
        match out {
            Output::File(file) => sc_ui::snapshot::run(&spec, &options, &file)?,
            Output::Views(dir, views) => {
                sc_ui::snapshot::run_views(&spec, &options, &views, &dir)?;
            }
        }
        return Ok(());
    }
    let options = sc_ui::native_options()?;
    eframe::run_native(
        craft_ui_adapter::brand::APP_NAME,
        options,
        Box::new(move |cc| {
            let mut app = sc_ui::Workstation::new(cc);
            if let Some(spec) = spec {
                app.open(spec);
            }
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
