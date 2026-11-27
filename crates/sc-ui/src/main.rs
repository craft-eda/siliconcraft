//! `sc-ui [--local CHECKPOINT [--live]] [--socket PATH] [--remote HOST RUN_DIR [--start CHECKPOINT [--live-work DIR]]]`
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use sc_ui::{LocalSpec, OpenSpec, RemoteSpec, RemoteStart};

fn parse() -> Result<Option<OpenSpec>, String> {
    let mut args = std::env::args().skip(1);
    let mut spec: Option<OpenSpec> = None;
    let mut live = false;
    let mut start: Option<String> = None;
    let mut live_work: Option<String> = None;
    let mut remote: Option<(String, String)> = None;
    let mut local: Option<String> = None;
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
    Ok(spec)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let spec = parse()?;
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
