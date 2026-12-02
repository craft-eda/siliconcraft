//! `sc-ui [--local CHECKPOINT [--live]] [--socket PATH] [--remote HOST RUN_DIR [--start CHECKPOINT [--live-work DIR]]]`
//!
//! With `--snapshot FILE.png` there is no window: the design is drawn into a picture of `--size
//! WxH` (default 1024x1024) in the `--theme dark|light` with `--overlay none|route|drc|hier`; the
//! route map takes `--route-mode use|overflow|demand` and `--route-layers met1,met2`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use sc_ui::snapshot::{Options, Overlay};
use sc_ui::{LocalSpec, OpenSpec, RemoteSpec, RemoteStart};

/// What the command line asks for: a server to open and, for a picture, where it goes and what it
/// shows.
struct Args {
    spec: Option<OpenSpec>,
    snapshot: Option<(std::path::PathBuf, Options)>,
}

fn parse() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut spec: Option<OpenSpec> = None;
    let mut live = false;
    let mut start: Option<String> = None;
    let mut live_work: Option<String> = None;
    let mut remote: Option<(String, String)> = None;
    let mut local: Option<String> = None;
    let mut out: Option<std::path::PathBuf> = None;
    let mut size = [1024u32, 1024];
    let mut dark = true;
    let mut overlay = "none".to_owned();
    let mut mode = sc_tiles::heat::HeatMode::Use;
    let mut layers: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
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
            "--size" => {
                let v = value("WxH")?;
                let (w, h) = v.split_once('x').ok_or("--size is WxH")?;
                size = [
                    w.parse().map_err(|_| "--size is WxH")?,
                    h.parse().map_err(|_| "--size is WxH")?,
                ];
            }
            "--theme" => {
                dark = match value("dark or light")?.as_str() {
                    "dark" => true,
                    "light" => false,
                    _ => return Err("--theme is dark or light".into()),
                };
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
        spec = Some(OpenSpec::Local(LocalSpec {
            sc: std::env::var_os("SC_BIN").map_or_else(|| "sc".into(), Into::into),
            checkpoint: checkpoint.into(),
            live,
        }));
    }
    if let Some((host, run_dir)) = remote {
        spec = Some(OpenSpec::Remote(RemoteSpec {
            ssh: "ssh".into(),
            host,
            run_dir,
            start: start.map(|checkpoint| RemoteStart {
                sc: std::env::var("SC_REMOTE_BIN").unwrap_or_else(|_| "sc".into()),
                checkpoint,
                live_work,
            }),
        }));
    }
    let overlay = match overlay.as_str() {
        "none" => Overlay::None,
        "route" => Overlay::Route { mode, layers },
        "drc" => Overlay::Drc,
        "hier" => Overlay::Hier,
        _ => return Err("--overlay is none, route, drc or hier".into()),
    };
    let snapshot = out.map(|p| {
        (
            p,
            Options {
                size,
                dark,
                overlay,
            },
        )
    });
    Ok(Args { spec, snapshot })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Args { spec, snapshot } = parse()?;
    if let Some((out, options)) = snapshot {
        let spec = spec.ok_or("--snapshot needs --local, --socket or --remote")?;
        sc_ui::snapshot::run(&spec, &options, &out)?;
        return Ok(());
    }
    let options = sc_ui::native_options()?;
    eframe::run_native(
        sc_craft_adapter::brand::APP_NAME,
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
