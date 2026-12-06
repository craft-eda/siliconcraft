//! `cargo xtask view-bench --client`: the tile viewer of the workstation on the whole die of a
//! served design with every group on (memory, frame time, the way back to a sharp view after a
//! pan and a zoom, the adapter). It runs the ignored measurement of `sc-ui`
//! (`tiles::render::measure_the_whole_die_with_every_group`) against a running `siliconcraft serve` and
//! prints the JSON line of each run, with the load average before it. The test needs a wgpu
//! adapter: lavapipe (`SC_LVP_ICD` of the dev shell) when `VK_ICD_FILENAMES` is not set.

use std::path::Path;

use anyhow::{Result, bail};

use crate::cmd;

/// The measurement of `sc-ui`.
pub const TEST: &str = "tiles::render::measure_the_whole_die_with_every_group";

/// The address the measurement connects to: `url` as given, else the session socket of the run
/// directory of `siliconcraft serve --run`.
pub fn target(run_dir: Option<&Path>, url: Option<&str>) -> Result<String> {
    match (run_dir, url) {
        (_, Some(u)) => Ok(u.to_owned()),
        (Some(d), None) => Ok(format!("unix:{}", d.join("session.sock").display())),
        (None, None) => {
            bail!("name the run directory of `siliconcraft serve` (--run) or its address (--url)")
        }
    }
}

/// The arguments of the nextest run of the measurement; `release` builds the client with the
/// release profile (the window ships with it).
#[must_use]
pub fn nextest_args(release: bool) -> Vec<String> {
    let profile = release.then(|| "--release".to_owned());
    [
        "nextest",
        "run",
        "-p",
        "sc-ui",
        "--run-ignored",
        "only",
        "--no-capture",
        "-E",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([format!("test(={TEST})")])
    .chain(profile)
    .collect()
}

/// Runs the measurement `runs` times with `frames` timed frames each.
pub fn run(
    run_dir: Option<&Path>,
    url: Option<&str>,
    frames: usize,
    runs: usize,
    release: bool,
) -> Result<()> {
    let target = target(run_dir, url)?;
    let frames = frames.to_string();
    let icd = std::env::var("VK_ICD_FILENAMES")
        .or_else(|_| std::env::var("SC_LVP_ICD"))
        .unwrap_or_default();
    if icd.is_empty() {
        eprintln!(
            "view-bench: no VK_ICD_FILENAMES or SC_LVP_ICD: the adapter of the machine is used"
        );
    }
    let args = nextest_args(release);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut env = vec![
        ("SC_TILE_BENCH_URL", target.as_str()),
        ("SC_TILE_BENCH_FRAMES", frames.as_str()),
    ];
    if !icd.is_empty() {
        env.push(("VK_ICD_FILENAMES", icd.as_str()));
    }
    for n in 1..=runs {
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        eprintln!(
            "view-bench: client run {n} of {runs} against {target}, load average {}",
            load.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
        );
        cmd::run_with("cargo", &args, None, &env)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_the_session_socket_of_the_run_or_the_url() {
        assert_eq!(
            target(Some(Path::new("/tmp/r")), None).unwrap(),
            "unix:/tmp/r/session.sock"
        );
        assert_eq!(
            target(Some(Path::new("/tmp/r")), Some("http://h:1")).unwrap(),
            "http://h:1"
        );
        let e = target(None, None).unwrap_err().to_string();
        assert!(e.contains("--run") && e.contains("--url"), "{e}");
    }

    #[test]
    fn nextest_runs_only_the_ignored_measurement() {
        let a = nextest_args(false);
        assert_eq!(a[..4], ["nextest", "run", "-p", "sc-ui"]);
        assert!(a.windows(2).any(|w| w == ["--run-ignored", "only"]));
        assert_eq!(a.last().unwrap(), &format!("test(={TEST})"));
        let r = nextest_args(true);
        assert_eq!(r.last().unwrap(), "--release");
        assert_eq!(r.len(), a.len() + 1);
    }
}
