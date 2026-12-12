//! The images of the README and the docs: `cargo xtask screenshots [--only tui|gui] [--out DIR]`.
//!
//! Everything is made again from fixed inputs, so it can be redone after a change of the UI:
//!
//! - The terminal recording. `docs/demo/tui.tape` is a script for VHS. It runs in a fresh example
//!   kit (`cargo xtask example-kit build`) with the `siliconcraft` of this checkout first on the
//!   `PATH`, and writes a raw video of a terminal window in the GitHub dark colours. Two lines of
//!   the tape's header are read here: `Set Width` and `Set Height` (the size of the window, which
//!   is placed on its background) and `# speedup: FROM_S FACTOR` (the video is played FACTOR times
//!   faster from the second `FROM_S` on; frames that do not change are dropped). ffmpeg sets the
//!   window on a gradient with rounded corners and a shadow and writes `tui.gif`.
//! - The stills of the GUI. The Ibex core of the kit is run once (`flow.tcl`), and the headless
//!   mode of `sc-ui` (`--snapshot`) draws its checkpoint: the layout, and the routing congestion.
//!
//! The tools (VHS with a browser, ffmpeg, a monospace font, the workers of the flow) come from the
//! `demo` shell of the flake; outside it the command starts itself in that shell.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;

use crate::{cmd, kit};

/// The tape of the terminal recording, below the repository root.
pub const TAPE: &str = "docs/demo/tui.tape";
/// The folder of the images, below the repository root: the docs site serves it and the README
/// links to it.
pub const OUT_DIR: &str = "docs/site/public/demo";
/// The recording.
pub const TUI_GIF: &str = "tui.gif";
/// The recording as a video, for a page that can play one.
pub const TUI_MP4: &str = "tui.mp4";
/// The raw video that the tape writes (its `Output` line), in the kit folder.
const RAW: &str = "tui-raw.mp4";
/// The space around the window, in pixels.
const PAD: u32 = 56;
/// The radius of the corners of the window, in pixels.
const RADIUS: u32 = 14;
/// The frame rate of the GIF.
const GIF_FPS: u32 = 8;
/// How many times VHS is started before its failure is the failure of the command.
const VHS_TRIES: u32 = 3;
/// The frame rate of the video.
const MP4_FPS: u32 = 25;
/// The width of the GIF, in pixels (the canvas is scaled to it).
const GIF_WIDTH: u32 = 860;
/// The thresholds of the filter that drops frames that do not change. The defaults of ffmpeg
/// (`hi=768:lo=320:frac=0.33`) also drop the frames where only a counter, the shimmer of the
/// running step or a point of the chart moved, which is all the live view does between two
/// steps; with these, a frame is dropped only when no block of 8 by 8 pixels changed by more than
/// a few levels.
const DECIMATE: &str = "mpdecimate=hi=64:lo=32:frac=0.0";
/// The size limit of one image, in bytes.
pub const LIMIT: u64 = 500 * 1024;
/// The limit that the recording is aimed at, in bytes.
pub const GIF_AIM: u64 = 2 * 1024 * 1024;

/// What to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Only {
    /// Every image.
    All,
    /// The terminal recording.
    Tui,
    /// The stills of the GUI.
    Gui,
}

impl Only {
    /// Whether the terminal recording is made.
    #[must_use]
    pub fn tui(self) -> bool {
        matches!(self, Only::All | Only::Tui)
    }

    /// Whether the stills of the GUI are made.
    #[must_use]
    pub fn gui(self) -> bool {
        matches!(self, Only::All | Only::Gui)
    }
}

/// One still of the GUI: its file and the arguments of `sc-ui` after `--local CHECKPOINT`.
pub struct Still {
    /// The file name below the output folder.
    pub file: &'static str,
    /// The arguments that choose the picture.
    pub args: &'static [&'static str],
}

/// The size of the stills, in pixels.
pub const STILL_SIZE: &str = "1600x1000";

/// The stills, all dark.
pub const STILLS: &[Still] = &[
    Still {
        file: "layout.png",
        args: &["--overlay", "none"],
    },
    Still {
        file: "congestion.png",
        args: &["--overlay", "route", "--route-mode", "use"],
    },
];

/// The arguments of `sc-ui` for `still` on `checkpoint`, written to `out`.
#[must_use]
pub fn snapshot_args(checkpoint: &Path, still: &Still, out: &Path) -> Vec<String> {
    let mut a = vec!["--local".to_owned(), checkpoint.display().to_string()];
    a.extend(still.args.iter().map(|s| (*s).to_owned()));
    a.extend([
        "--theme".to_owned(),
        "dark".to_owned(),
        "--size".to_owned(),
        STILL_SIZE.to_owned(),
        "--snapshot".to_owned(),
        out.display().to_string(),
    ]);
    a
}

/// What the header of a tape says.
#[derive(Debug, PartialEq)]
pub struct Tape {
    /// The width of the window.
    pub width: u32,
    /// The height of the window.
    pub height: u32,
    /// The second from which the video is played faster, and by which factor.
    pub speedup: Option<(f64, f64)>,
}

/// Reads `Set Width`, `Set Height` and `# speedup: FROM_S FACTOR` from the text of a tape.
///
/// # Errors
/// A size is missing or a number cannot be read.
pub fn parse_tape(text: &str) -> Result<Tape> {
    let (mut width, mut height, mut speedup) = (None, None, None);
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("Set Width ") {
            width = Some(v.trim().parse::<u32>().context("Set Width")?);
        } else if let Some(v) = line.strip_prefix("Set Height ") {
            height = Some(v.trim().parse::<u32>().context("Set Height")?);
        } else if let Some(v) = line.strip_prefix("# speedup:") {
            let mut it = v.split_whitespace();
            let (Some(from), Some(factor), None) = (it.next(), it.next(), it.next()) else {
                bail!("`# speedup:` takes FROM_S and FACTOR");
            };
            let from: f64 = from.parse().context("speedup start")?;
            let factor: f64 = factor.parse().context("speedup factor")?;
            if from < 0.0 || factor < 1.0 {
                bail!("`# speedup:` needs a start of 0 or more and a factor of 1 or more");
            }
            speedup = Some((from, factor));
        }
    }
    Ok(Tape {
        width: width.context("the tape has no `Set Width`")?,
        height: height.context("the tape has no `Set Height`")?,
        speedup,
    })
}

/// The size of the canvas around a window of `w` by `h`.
#[must_use]
pub fn canvas(w: u32, h: u32) -> (u32, u32) {
    (w + 2 * PAD, h + 2 * PAD)
}

/// The filter that plays a video at its speed up to `from` seconds and `factor` times faster
/// after it.
#[must_use]
pub fn speed_filter(speedup: Option<(f64, f64)>) -> String {
    match speedup {
        None => "setpts=PTS-STARTPTS".to_owned(),
        Some((from, factor)) => {
            format!("setpts='if(lt(T,{from}),PTS-STARTPTS,{from}/TB+(PTS*TB-{from})/{factor}/TB)'")
        }
    }
}

/// The ffmpeg arguments that write the mask of the corners (white inside) of a window.
#[must_use]
pub fn mask_args(w: u32, h: u32, out: &Path) -> Vec<String> {
    let r = RADIUS;
    let a = format!(
        "if(lte(hypot(max(0,abs(X-{w}/2)-({w}/2-{r})),max(0,abs(Y-{h}/2)-({h}/2-{r}))),{r}),255,0)"
    );
    vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("color=c=white:s={w}x{h},format=gray,geq=lum='{a}'"),
        "-frames:v".into(),
        "1".into(),
        out.display().to_string(),
    ]
}

/// The ffmpeg arguments that write the background of the canvas and the shadow of the window
/// (a blurred black copy of the mask, below the window). The first writes the background to
/// `bg`, the second the shadow to `shadow`.
#[must_use]
pub fn backdrop_args(w: u32, h: u32, mask: &Path, bg: &Path, shadow: &Path) -> [Vec<String>; 2] {
    let (cw, ch) = canvas(w, h);
    let bg_args = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!(
            "gradients=s={cw}x{ch}:c0=0x2a3a5c:c1=0x0d1117:x0=0:y0=0:x1={cw}:y1={ch}:d=1:speed=0"
        ),
        "-frames:v".into(),
        "1".into(),
        bg.display().to_string(),
    ];
    let offset = PAD + 12;
    let shadow_args = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        mask.display().to_string(),
        "-vf".into(),
        format!(
            "format=rgba,colorchannelmixer=rr=0:gg=0:bb=0:aa=0.7,\
             pad={cw}:{ch}:{PAD}:{offset}:color=black@0,boxblur=28:3"
        ),
        "-frames:v".into(),
        "1".into(),
        shadow.display().to_string(),
    ];
    [bg_args, shadow_args]
}

/// The filter graph that sets the window (input 0) on the background (1), with the shadow (2) and
/// the mask (3), and writes a palette GIF of `GIF_WIDTH` pixels, or an H.264 video (`gif` false).
#[must_use]
pub fn compose_filter(speedup: Option<(f64, f64)>, gif: bool) -> String {
    let speed = speed_filter(speedup);
    // The frames are thinned before they are composed, so the cost follows the clip and not the
    // recording; the GIF is also scaled before its palette, which buffers every frame.
    let (fps, tail) = if gif {
        (
            GIF_FPS,
            format!(
                "scale={GIF_WIDTH}:-1:flags=lanczos,split[a][b];\
                 [a]palettegen=max_colors=40:stats_mode=diff[p];\
                 [b][p]paletteuse=dither=none:diff_mode=rectangle"
            ),
        )
    } else {
        (MP4_FPS, "format=yuv420p".to_owned())
    };
    format!(
        "[0:v]{speed},fps={fps},{DECIMATE},setpts=N/{fps}/TB,format=rgba[w];[3:v]format=gray[m];[w][m]alphamerge=shortest=1[win];\
         [1:v][2:v]overlay=0:0[bs];[bs][win]overlay={PAD}:{PAD}:shortest=1,tpad=stop_mode=clone:stop_duration=2,{tail}"
    )
}

fn strings(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

fn ffmpeg(args: &[String]) -> Result<()> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    cmd::run("ffmpeg", &refs)
}

/// The file size, for the report.
fn size(p: &Path) -> Result<u64> {
    Ok(std::fs::metadata(p)
        .with_context(|| format!("cannot read {}", p.display()))?
        .len())
}

/// Makes the images.
///
/// # Errors
/// A tool fails, the tape is not valid, or an image is over its size limit.
pub fn run(root: &Path, only: Only, out: Option<PathBuf>) -> Result<()> {
    if !cmd::exists("vhs") {
        if std::env::var_os("SC_SCREENSHOTS_IN_SHELL").is_some() {
            bail!("`vhs` is not on the PATH of the demo shell");
        }
        // The child sees the variable, so a shell without `vhs` fails instead of looping.
        return cmd::run_with(
            "nix",
            &shell_args(only, out.as_deref()),
            None,
            &[("SC_SCREENSHOTS_IN_SHELL", "1")],
        );
    }
    let out_dir = out.unwrap_or_else(|| root.join(OUT_DIR));
    std::fs::create_dir_all(&out_dir)?;
    let work = root.join("target/screenshots");
    std::fs::create_dir_all(&work)?;

    cmd::run(
        "cargo",
        &[
            "build",
            "--release",
            "-p",
            "sc-cli",
            "--bin",
            "siliconcraft",
        ],
    )?;
    if only.gui() {
        cmd::run("cargo", &["build", "--release", "-p", "sc-ui"])?;
    }
    let bin = root.join("target/release");
    let kit_dir = work.join("kit").join(kit::NAME);
    if kit_dir.exists() {
        std::fs::remove_dir_all(&kit_dir)?;
    }
    kit::build(root, &kit_dir)?;

    if only.tui() {
        tui(root, &bin, &kit_dir, &work, &out_dir)?;
    }
    if only.gui() {
        gui(&bin, &kit_dir, &out_dir)?;
    }
    for f in std::iter::once(TUI_GIF)
        .chain(std::iter::once(TUI_MP4))
        .chain(STILLS.iter().map(|s| s.file))
    {
        let p = out_dir.join(f);
        if p.is_file() {
            eprintln!("screenshots: {} {} bytes", p.display(), size(&p)?);
        }
    }
    Ok(())
}

fn shell_args(only: Only, out: Option<&Path>) -> Vec<&str> {
    let mut a = vec![
        "develop",
        ".#demo",
        "-c",
        "cargo",
        "xtask",
        "screenshots",
        "--only",
        match only {
            Only::All => "all",
            Only::Tui => "tui",
            Only::Gui => "gui",
        },
    ];
    if let Some(o) = out.and_then(Path::to_str) {
        a.extend(["--out", o]);
    }
    a
}

/// `LD_LIBRARY_PATH` without the entries inside `target`. `cargo run` puts the target folders
/// (`<target>/<profile>/deps`, which holds the shared libraries of proc macros) first on it, and
/// VHS's `ttyd` or browser then loads one of them in place of a system library and never starts
/// (`ERR_CONNECTION_REFUSED`).
pub fn library_path_outside(value: &str, target: &Path) -> String {
    std::env::split_paths(value)
        .filter(|p| !p.starts_with(target))
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(":")
}

/// The `PATH` with `dir` first.
fn path_with(dir: &Path) -> String {
    let old = std::env::var("PATH").unwrap_or_default();
    format!("{}:{old}", dir.display())
}

fn tui(root: &Path, bin: &Path, kit_dir: &Path, work: &Path, out_dir: &Path) -> Result<()> {
    let tape_path = root.join(TAPE);
    let tape = parse_tape(&std::fs::read_to_string(&tape_path).context("cannot read the tape")?)?;
    // The recording of a run that starts cold shows the one-off build of the library; the run
    // before it fills the caches, so the recorded run is the steady one.
    let path = path_with(bin);
    let target = bin.parent().context("the binary folder has a parent")?;
    let libs = library_path_outside(
        &std::env::var("LD_LIBRARY_PATH").unwrap_or_default(),
        target,
    );
    let env = [("PATH", path.as_str()), ("LD_LIBRARY_PATH", libs.as_str())];
    // VHS sometimes cannot reach the `ttyd` it has just started ("ERR_CONNECTION_REFUSED"); the
    // recording has not begun then, so a second start is the same recording.
    let mut tries = 0;
    while let Err(e) = run_in(kit_dir, "vhs", &[tape_path.to_str().context("path")?], &env) {
        tries += 1;
        if tries == VHS_TRIES {
            return Err(e);
        }
        eprintln!("screenshots: vhs failed ({e}); starting it again");
    }
    let raw = kit_dir.join(RAW);
    if !raw.is_file() {
        bail!("the tape did not write {RAW}: its `Output` line must name it");
    }
    let (w, h) = (tape.width, tape.height);
    let mask = work.join("mask.png");
    let bg = work.join("bg.png");
    let shadow = work.join("shadow.png");
    ffmpeg(&mask_args(w, h, &mask))?;
    let [bg_args, shadow_args] = backdrop_args(w, h, &mask, &bg, &shadow);
    ffmpeg(&bg_args)?;
    ffmpeg(&shadow_args)?;
    for (gif, file) in [(true, TUI_GIF), (false, TUI_MP4)] {
        let mut a = strings(&["-v", "error", "-y", "-i"]);
        a.push(raw.display().to_string());
        for img in [&bg, &shadow, &mask] {
            a.extend(strings(&["-loop", "1", "-i"]));
            a.push(img.display().to_string());
        }
        a.extend([
            "-filter_complex".to_owned(),
            compose_filter(tape.speedup, gif),
        ]);
        if !gif {
            a.extend(strings(&[
                "-c:v", "libx264", "-crf", "26", "-preset", "slow", "-an",
            ]));
        }
        a.push(out_dir.join(file).display().to_string());
        ffmpeg(&a)?;
    }
    let gif_size = size(&out_dir.join(TUI_GIF))?;
    if gif_size > GIF_AIM {
        eprintln!(
            "screenshots: {TUI_GIF} is {gif_size} bytes, over the aim of {GIF_AIM}; {TUI_MP4} is the smaller file"
        );
    }
    Ok(())
}

/// Runs `program args` in `dir` with extra environment variables.
fn run_in(dir: &Path, program: &str, args: &[&str], env: &[(&str, &str)]) -> Result<()> {
    eprintln!("$ (cd {} && {program} {})", dir.display(), args.join(" "));
    let status = std::process::Command::new(program)
        .args(args)
        .envs(env.iter().copied())
        .current_dir(dir)
        .status()
        .with_context(|| format!("cannot start `{program}`"))?;
    if !status.success() {
        bail!("`{program}` failed with {status}");
    }
    Ok(())
}

fn gui(bin: &Path, kit_dir: &Path, out_dir: &Path) -> Result<()> {
    let path = path_with(bin);
    let icd = std::env::var("SC_LVP_ICD").unwrap_or_default();
    let mut env = vec![("PATH", path.as_str())];
    // No GPU is needed: the software adapter of the dev shell draws the pictures.
    if std::env::var_os("VK_ICD_FILENAMES").is_none() && !icd.is_empty() {
        env.push(("VK_ICD_FILENAMES", icd.as_str()));
    }
    run_in(
        kit_dir,
        "siliconcraft",
        &["run", "flow.tcl", "--run-dir", "out/ibex"],
        &env,
    )?;
    let ckpt = find_checkpoint(&kit_dir.join("out/ibex/checkpoints"))?;
    let sc = bin.join("siliconcraft");
    let mut env_ui = env.clone();
    env_ui.push(("SC_BIN", sc.to_str().context("path")?));
    for still in STILLS {
        let target = out_dir.join(still.file);
        let args = snapshot_args(&ckpt, still, &target);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let bin_ui = bin.join("sc-ui");
        run_in(kit_dir, bin_ui.to_str().context("path")?, &refs, &env_ui)?;
        let s = size(&target)?;
        if s > LIMIT {
            bail!("{} is {s} bytes, over {LIMIT}", target.display());
        }
    }
    Ok(())
}

/// The one checkpoint of a run directory.
fn find_checkpoint(dir: &Path) -> Result<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sckpt"))
        .collect();
    found.sort();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no checkpoint in {}", dir.display()),
        _ => bail!("more than one checkpoint in {}", dir.display()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_library_path_of_vhs_leaves_out_the_target_folders() {
        let target = std::path::Path::new("/w/target");
        let value =
            "/w/target/release/deps:/w/target/release:/nix/store/x-vulkan/lib:/w/targetx/lib";
        assert_eq!(
            super::library_path_outside(value, target),
            "/nix/store/x-vulkan/lib:/w/targetx/lib"
        );
        assert_eq!(super::library_path_outside("", target), "");
    }

    use super::*;

    #[test]
    fn the_tape_header_gives_the_size_and_the_speedup() {
        let t = parse_tape("# speedup: 3.5 10\nSet Width 1280\nSet Height 720\n").unwrap();
        assert_eq!(
            t,
            Tape {
                width: 1280,
                height: 720,
                speedup: Some((3.5, 10.0))
            }
        );
        let t = parse_tape("Set Width 10\nSet Height 20\n").unwrap();
        assert_eq!(t.speedup, None);
    }

    #[test]
    fn a_bad_tape_header_is_an_error_with_the_line_named() {
        let e = parse_tape("Set Height 20\n").unwrap_err().to_string();
        assert!(e.contains("Set Width"), "{e}");
        let e = parse_tape("Set Width x\nSet Height 2\n").unwrap_err();
        assert!(format!("{e:#}").contains("Set Width"), "{e:#}");
        let e = parse_tape("Set Width 1\nSet Height 2\n# speedup: 3\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("FROM_S and FACTOR"), "{e}");
        let e = parse_tape("Set Width 1\nSet Height 2\n# speedup: 3 0.5\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("factor of 1 or more"), "{e}");
    }

    #[test]
    fn the_shipped_tape_is_valid_and_writes_the_raw_video() {
        let root = crate::workspace_root();
        let text = std::fs::read_to_string(root.join(TAPE)).unwrap();
        let t = parse_tape(&text).unwrap();
        assert!(t.width >= 800 && t.height >= 400);
        assert!(text.contains(&format!("Output {RAW}")), "Output line");
    }

    #[test]
    fn the_canvas_adds_the_margin_on_every_side() {
        assert_eq!(canvas(1280, 720), (1280 + 2 * PAD, 720 + 2 * PAD));
    }

    #[test]
    fn a_speedup_keeps_the_start_and_divides_the_rest() {
        assert_eq!(speed_filter(None), "setpts=PTS-STARTPTS");
        let f = speed_filter(Some((4.0, 8.0)));
        assert!(f.contains("lt(T,4)") && f.contains("/8/"), "{f}");
    }

    #[test]
    fn the_compose_graph_has_four_inputs_and_the_right_tail() {
        let gif = compose_filter(None, true);
        assert!(gif.contains("paletteuse") && gif.contains(&format!("scale={GIF_WIDTH}")));
        for i in 0..4 {
            assert!(gif.contains(&format!("[{i}:v]")), "input {i}: {gif}");
        }
        let mp4 = compose_filter(None, false);
        assert!(mp4.ends_with("format=yuv420p") && !mp4.contains("palettegen"));
        // Small changes of the live view (a counter, a chart point) are not duplicates.
        assert!(gif.contains("mpdecimate=hi=64:lo=32:frac=0.0,"), "{gif}");
    }

    #[test]
    fn the_mask_and_the_backdrop_have_the_size_of_the_window_and_the_canvas() {
        let m = mask_args(200, 100, Path::new("m.png")).join(" ");
        assert!(m.contains("s=200x100") && m.contains("m.png"), "{m}");
        let [bg, sh] = backdrop_args(
            200,
            100,
            Path::new("m.png"),
            Path::new("b.png"),
            Path::new("s.png"),
        );
        let (cw, ch) = canvas(200, 100);
        assert!(bg.join(" ").contains(&format!("s={cw}x{ch}")));
        assert!(sh.join(" ").contains(&format!("pad={cw}:{ch}:")));
        assert_eq!(sh.last().unwrap(), "s.png");
    }

    #[test]
    fn a_still_is_dark_has_one_size_and_goes_to_its_file() {
        let a = snapshot_args(
            Path::new("c.sckpt"),
            &STILLS[1],
            Path::new("o/congestion.png"),
        );
        let s = a.join(" ");
        assert!(s.starts_with("--local c.sckpt --overlay route"), "{s}");
        assert!(s.contains("--theme dark") && s.contains(&format!("--size {STILL_SIZE}")));
        assert!(s.ends_with("--snapshot o/congestion.png"), "{s}");
    }

    #[test]
    fn the_stills_have_distinct_png_names() {
        let mut names: Vec<_> = STILLS.iter().map(|s| s.file).collect();
        assert!(names.iter().all(|n| n.rsplit('.').next() == Some("png")));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), STILLS.len());
    }

    #[test]
    fn only_selects_the_parts() {
        assert!(Only::All.tui() && Only::All.gui());
        assert!(Only::Tui.tui() && !Only::Tui.gui());
        assert!(!Only::Gui.tui() && Only::Gui.gui());
    }

    #[test]
    fn the_demo_shell_command_names_the_part_and_the_folder() {
        let a = shell_args(Only::Gui, Some(Path::new("/x")));
        assert_eq!(&a[..3], ["develop", ".#demo", "-c"]);
        assert!(a.ends_with(&["--only", "gui", "--out", "/x"]));
    }

    #[test]
    fn one_checkpoint_is_found_and_two_are_refused() {
        let d = tempfile::tempdir().unwrap();
        assert!(
            find_checkpoint(d.path())
                .unwrap_err()
                .to_string()
                .contains("no checkpoint")
        );
        std::fs::write(d.path().join("a.sckpt"), b"").unwrap();
        assert_eq!(find_checkpoint(d.path()).unwrap(), d.path().join("a.sckpt"));
        std::fs::write(d.path().join("b.sckpt"), b"").unwrap();
        assert!(
            find_checkpoint(d.path())
                .unwrap_err()
                .to_string()
                .contains("more than one")
        );
    }
}
