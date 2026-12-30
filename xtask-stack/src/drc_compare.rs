//! `cargo xtask bench drc-compare`: our rule checker (`sc-drc`) against `OpenROAD`'s checker
//! (`drt::check_drc`) on the same routed DEF.
//!
//! Both read the same technology and cell LEF files and the same DEF. With `--inject N` the
//! DEF is first changed by text: `N` shapes are added to the `NETS` section, chosen by a
//! splitmix64 stream from `--seed` (a wire of another net beside an existing wire, a
//! rectangle patch of an odd size at a wire point, a via of another net beside an existing
//! via), all on the manufacturing grid; the changed file is written next to the reports and
//! both tools read it. Our checker runs in this process at `--threads` (also at one thread,
//! which must give the same list, and with uniform windows, which must too), the reference
//! checker as a process under the memory cap and time limit of the ORFS runner, once reading only
//! and once reading and checking, so its check time is the difference.
//!
//! A reference marker that ours does not report is checked once more by the reference with the
//! check box set to the marker's own rectangle (one process per 250 markers, at most 5000 in all).
//! Its workers load pin rectangles by intersection with their box and routed vias whole, so a
//! worker edge through a pin can show a via pad next to a cut-off pin and flag a same-net spacing
//! that the merged polygon does not have. A marker that vanishes in the re-check is a worker-edge
//! artifact: it is not in the reference total, and the confirmed total and the artifacts are both
//! printed, written to `summary.json`, and the artifacts to `artifacts.tsv`.
//!
//! The violations are matched by rule kind, layer and rectangle (exact). Our scope is regular
//! wiring (`Scope::Routed`), the scope of the reference checker. It prints per rule kind the
//! matched, ours-only and theirs-only counts (the reference checker's kinds that we do not
//! check are listed apart), the time and CPU of each phase of ours, the parallel efficiency
//! (CPU over wall times threads) and the share of the wall time with at most one
//! thread running (sampled from `/proc`), for adaptive and uniform windows, and the reference
//! checker's time, with the load average. `--far DBU` adds one wire that far beyond the die, so
//! the same shapes fill only a corner of the area (a design with a large empty region), the case
//! that separates the two kinds of windows. Not part of CI (needs `nix develop .#ref` unless
//! `--ours-only`).

#![allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::assigning_clones,
    reason = "a measurement: wall-clock time, counts as floats, small random offsets"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::drc_tiles::{Marker, die_area};
use anyhow::{Context, Result, bail};
use sc_db::library::{Direction, LayerKind};
use sc_db::{Db, LibSet, LoadedLib};
use sc_drc::{Engine, Partition, Rule, Scope, Tech, Violation};
use sc_io::def::{self, LoadOptions};
use sc_libbuild::{LibInputs, SourceFile, build};

/// The technology kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Kit {
    /// sky130 HD (Liberty from `SC_SKY130_HD`, LEF files of the sky130hd platform of `SC_ORFS`).
    Sky130,
    /// ASAP7 RVT (`SC_ASAP7`).
    Asap7,
    /// IHP sg13g2, typical corner (`SC_IHP_IO`: the files of the ORFS platform `ihp-sg13g2`).
    Ihp,
}

/// The scope of our checker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ScopeArg {
    /// Regular wiring: the scope of the reference checker.
    Routed,
    /// Regular and special wiring.
    Wiring,
    /// Every shape.
    All,
}

/// The options of one run.
#[derive(Debug, Clone)]
pub struct Options {
    pub def: PathBuf,
    pub kit: Kit,
    pub tech_lef: Option<PathBuf>,
    pub cell_lefs: Vec<PathBuf>,
    pub inject: u32,
    pub seed: u64,
    pub threads: u32,
    pub out: Option<PathBuf>,
    pub ours_only: bool,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    pub scope: ScopeArg,
    pub far: Option<i64>,
    /// Supply nets to check with `check_power_grid` of the reference.
    pub power_grid: Vec<String>,
}

fn file(p: &Path) -> Result<SourceFile> {
    Ok(SourceFile {
        bytes: std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?,
        path: p.display().to_string(),
    })
}

pub(crate) fn env_dir(v: &str) -> Result<PathBuf> {
    std::env::var_os(v)
        .map(PathBuf::from)
        .with_context(|| format!("{v} is not set (run inside `nix develop`)"))
}

/// The technology LEF, the cell LEF files and the Liberty file of a kit; the LEF files given
/// replace the kit's.
fn kit_files(o: &Options) -> Result<(PathBuf, Vec<PathBuf>, PathBuf)> {
    kit_files_of(o.kit, o.tech_lef.as_deref(), &o.cell_lefs)
}

/// [`kit_files`] from the parts of the options.
pub(crate) fn kit_files_of(
    kit: Kit,
    tech_lef: Option<&Path>,
    cell_lefs: &[PathBuf],
) -> Result<(PathBuf, Vec<PathBuf>, PathBuf)> {
    let (tech, mut cells, lib) = match kit {
        Kit::Sky130 => {
            let d = env_dir("SC_SKY130_HD")?;
            let (tech, cells) = crate::ref_designs::sky130_lefs()?;
            (
                tech,
                vec![cells],
                d.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            )
        }
        Kit::Asap7 => {
            let d = env_dir("SC_ASAP7")?;
            (
                d.join("asap7_tech_1x_201209.lef"),
                vec![d.join("asap7sc7p5t_28_R_1x_220121a.lef")],
                d.join("asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib"),
            )
        }
        Kit::Ihp => {
            let d = env_dir("SC_IHP_IO")?;
            (
                d.join("sg13g2_tech.lef"),
                vec![d.join("sg13g2_stdcell.lef")],
                d.join("sg13g2_stdcell_typ_1p20V_25C.lib"),
            )
        }
    };
    let tech = tech_lef.map_or(tech, Path::to_path_buf);
    if !cell_lefs.is_empty() {
        cells = cell_lefs.to_vec();
    }
    Ok((tech, cells, lib))
}

pub(crate) fn libset(tech: &Path, cells: &[PathBuf], lib: &Path) -> Result<LibSet> {
    let inputs = LibInputs {
        liberty: file(lib)?,
        tech_lef: file(tech)?,
        cell_lefs: cells.iter().map(|p| file(p)).collect::<Result<Vec<_>>>()?,
    };
    let built = build(&inputs, "drc-compare").map_err(|d| {
        anyhow::anyhow!(
            "lib build: {}",
            d.first().map_or("", |x| x.message.as_str())
        )
    })?;
    let lib = LoadedLib {
        path: "kit".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).map_err(|e| anyhow::anyhow!("library set: {e:?}"))
}

pub(crate) fn load(libs: &LibSet, text: &str) -> Result<Db> {
    let (mut parsed, _) = sc_def::read(text.as_bytes(), "design.def")
        .map_err(|d| anyhow::anyhow!("read failed: {d:#?}"))?;
    let mut db = Db::new();
    let mut txn = db.begin();
    txn.set_libs(libs.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    def::load(
        &mut parsed,
        LoadOptions {
            require_placed: false,
            file_nets_win: false,
            skip_unknown_site_rows: false,
            scratch: None,
        },
        &mut txn,
    )
    .map_err(|d| anyhow::anyhow!("load failed: {d:#?}"))?;
    let _ = txn.commit("def");
    Ok(db)
}

/// A splitmix64 stream (Steele, Lea, Flood, OOPSLA 2014).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

/// A point of a net's routing: layer, x, y, and the via placed there, if any.
#[derive(Clone, Debug)]
struct RoutePoint {
    layer: String,
    x: i64,
    y: i64,
    via: Option<String>,
}

/// The routed signal nets of a `NETS` section: (start and end of each statement in `text`,
/// its points).
fn nets(text: &str) -> Result<Vec<(usize, usize, Vec<RoutePoint>)>> {
    let start = text.find("\nNETS ").context("no NETS section")?;
    let end = text[start..]
        .find("\nEND NETS")
        .map(|e| start + e)
        .context("no END NETS")?;
    let body_start = start + text[start..].find(";\n").context("bad NETS header")? + 1;
    let mut out = Vec::new();
    let mut s = body_start;
    while s < end {
        let Some(e) = text[s..end].find(';').map(|k| s + k) else {
            break;
        };
        let stmt = &text[s..e];
        if stmt.contains("ROUTED") && !stmt.contains("USE POWER") && !stmt.contains("USE GROUND") {
            let toks: Vec<&str> = stmt.split_whitespace().collect();
            let mut pts = Vec::new();
            let mut layer = String::new();
            let mut i = 0;
            let (mut lx, mut ly) = (0i64, 0i64);
            while i < toks.len() {
                match toks[i] {
                    "ROUTED" | "NEW" | "FIXED" | "COVER" | "NOSHIELD" if i + 1 < toks.len() => {
                        layer = toks[i + 1].to_owned();
                        i += 2;
                    }
                    // A parenthesis before the first layer is a connection, not a point.
                    "(" if i + 2 < toks.len() && !layer.is_empty() => {
                        let x = if toks[i + 1] == "*" {
                            lx
                        } else {
                            toks[i + 1].parse().unwrap_or(lx)
                        };
                        let y = if toks[i + 2] == "*" {
                            ly
                        } else {
                            toks[i + 2].parse().unwrap_or(ly)
                        };
                        lx = x;
                        ly = y;
                        let mut j = i + 3;
                        while j < toks.len() && toks[j] != ")" {
                            j += 1;
                        }
                        let via = toks.get(j + 1).filter(|t| {
                            !matches!(**t, "(" | "NEW" | "+" | "RECT" | "VIRTUAL" | "MASK")
                        });
                        pts.push(RoutePoint {
                            layer: layer.clone(),
                            x,
                            y,
                            via: via.map(|v| (*v).to_owned()),
                        });
                        i = j + 1;
                    }
                    _ => i += 1,
                }
            }
            if !pts.is_empty() {
                out.push((s, e, pts));
            }
        }
        s = e + 1;
    }
    Ok(out)
}

/// `text` with a `GCELLGRID` of 64 by 64 cells over the die when it has none, as a DEF of a
/// floorplan: the reference checker cuts its workers by it and stops without one.
fn with_gcell_grid(mut text: String) -> Result<String> {
    if text.contains("GCELLGRID") {
        return Ok(text);
    }
    let (x0, y0, x1, y1) = die_area(&text)?;
    let step = |lo: i64, hi: i64| ((hi - lo) / 64).max(1);
    let (sx, sy) = (step(x0, x1), step(y0, y1));
    let (nx, ny) = ((x1 - x0) / sx + 1, (y1 - y0) / sy + 1);
    let at = text.find("DIEAREA").context("no DIEAREA")?;
    let end = at + text[at..].find(';').context("bad DIEAREA")? + 1;
    text.insert_str(
        end,
        &format!("\nGCELLGRID X {x0} DO {nx} STEP {sx} ;\nGCELLGRID Y {y0} DO {ny} STEP {sy} ;"),
    );
    Ok(text)
}

/// What one injection added.
#[derive(Clone, Debug)]
struct Injected {
    kind: &'static str,
    net: usize,
    text: String,
}

/// `text` with `n` shapes added (see the module docs).
fn inject(text: &str, libs: &LibSet, n: u32, seed: u64) -> Result<(String, Vec<Injected>)> {
    let list = nets(text)?;
    if list.len() < 2 {
        bail!("the DEF has fewer than two routed signal nets");
    }
    let grid = i64::from(libs.manufacturing_grid().max(1));
    let snap = |v: i64| v.div_euclid(grid) * grid;
    let layer = |name: &str| libs.layers().iter().find(|l| l.name == name);
    let die = die_area(text)?;
    let mut rng = Rng(seed);
    let mut adds: Vec<Injected> = Vec::new();
    let mut tries = 0;
    while adds.len() < n as usize && tries < 100 * n.max(1) {
        tries += 1;
        let kind = adds.len() % 3;
        let a = rng.below(list.len() as u64) as usize;
        let b = (a + 1 + rng.below(list.len() as u64 - 1) as usize) % list.len();
        let pts = &list[a].2;
        let p = &pts[rng.below(pts.len() as u64) as usize];
        let Some(l) = layer(&p.layer) else { continue };
        if l.kind != LayerKind::Routing {
            continue;
        }
        let pitch = i64::from(l.pitch.x.max(l.pitch.y)).max(grid);
        let width = i64::from(l.width).max(grid);
        let horizontal = l.direction == Some(Direction::Horizontal);
        // Keep every added shape inside the die: the reference checker reports only inside it.
        let reach = 6 * pitch;
        if p.x - reach < die.0 || p.y - reach < die.1 || p.x + reach > die.2 || p.y + reach > die.3
        {
            continue;
        }
        match kind {
            0 => {
                // A wire of another net beside the wire.
                let off = snap(rng.below((3 * pitch / 2) as u64 + 1) as i64);
                let len = snap(pitch * (1 + rng.below(4) as i64));
                let (x0, y0, x1, y1) = if horizontal {
                    (p.x, p.y + off, p.x + len, p.y + off)
                } else {
                    (p.x + off, p.y, p.x + off, p.y + len)
                };
                adds.push(Injected {
                    kind: "wire",
                    net: b,
                    text: format!("\n      NEW {} ( {x0} {y0} ) ( {x1} {y1} )", p.layer),
                });
            }
            1 => {
                // A patch of an odd size at a wire point.
                let hx = snap(grid + rng.below(width as u64) as i64).max(grid);
                let hy = snap(grid + rng.below(width as u64) as i64).max(grid);
                let dx = snap(rng.below(pitch as u64 * 2) as i64 - pitch);
                adds.push(Injected {
                    kind: "patch",
                    net: a,
                    text: format!(
                        "\n      NEW {} ( {} {} ) RECT ( {} {} {hx} {hy} )",
                        p.layer,
                        p.x + if horizontal { 0 } else { dx },
                        p.y + if horizontal { dx } else { 0 },
                        -hx,
                        -hy
                    ),
                });
            }
            _ => {
                // A via of another net beside a via.
                let Some(v) = pts.iter().find_map(|q| q.via.clone().map(|v| (q, v))) else {
                    continue;
                };
                let (q, via) = v;
                let dx = snap(rng.below(pitch as u64 * 2) as i64 - pitch);
                let dy = snap(rng.below(pitch as u64 * 2) as i64 - pitch);
                adds.push(Injected {
                    kind: "via",
                    net: b,
                    text: format!(
                        "\n      NEW {} ( {} {} ) {via}",
                        q.layer,
                        q.x + dx,
                        q.y + dy
                    ),
                });
            }
        }
    }
    let mut out = String::with_capacity(text.len() + adds.len() * 64);
    let mut by_net: BTreeMap<usize, String> = BTreeMap::new();
    for a in &adds {
        by_net.entry(a.net).or_default().push_str(&a.text);
    }
    let mut at = 0;
    for (k, (_, e, _)) in list.iter().enumerate() {
        if let Some(t) = by_net.get(&k) {
            out.push_str(&text[at..*e]);
            out.push_str(t);
            out.push(' ');
            at = *e;
        }
    }
    out.push_str(&text[at..]);
    Ok((out, adds))
}

pub(crate) fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The time and CPU of one phase, in seconds.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Phase {
    pub wall: f64,
    pub cpu: f64,
}

fn cpu_now() -> f64 {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeValLike;
    getrusage(UsageWho::RUSAGE_SELF).map_or(0.0, |u| {
        #[allow(
            clippy::cast_precision_loss,
            reason = "microseconds of a run: far below 2^53"
        )]
        let t = |v: nix::sys::time::TimeVal| v.num_microseconds() as f64 * 1e-6;
        t(u.user_time()) + t(u.system_time())
    })
}

pub(crate) fn timed<R>(f: impl FnOnce() -> R) -> (R, Phase) {
    let (w, c) = (Instant::now(), cpu_now());
    let r = f();
    (
        r,
        Phase {
            wall: w.elapsed().as_secs_f64(),
            cpu: cpu_now() - c,
        },
    )
}

/// One run of our checker.
struct Ours {
    violations: Vec<Violation>,
    phases: Vec<(&'static str, Phase)>,
    windows: usize,
    /// The share of the samples of the whole run with at most one thread running.
    one_busy: f64,
    /// The same for the check phase.
    one_busy_check: f64,
    shapes: usize,
    polys: usize,
    peak_mib: u64,
}

/// The supply connections of the `SPECIALNETS` section: `( * pin )` as a rule by pin name and
/// `( instance pin )` by instance row and pin, as the file states them.
#[derive(Default)]
struct Supplies {
    by_name: Vec<(String, u32)>,
    by_inst: std::collections::HashMap<(u32, String), u32>,
}

impl Supplies {
    fn of(&self, inst: u32, pin: &str) -> Option<u32> {
        self.by_name
            .iter()
            .find(|x| x.0 == pin)
            .map(|x| x.1)
            .or_else(|| self.by_inst.get(&(inst, pin.to_owned())).copied())
    }
}

fn supplies(d: &sc_db::Design, text: &str) -> Supplies {
    let mut out = Supplies::default();
    let toks: Vec<&str> = text.split_whitespace().collect();
    let Some(start) = toks
        .windows(2)
        .position(|w| w[0] == "SPECIALNETS" && w[1].parse::<u32>().is_ok())
    else {
        return out;
    };
    let insts: std::collections::HashMap<std::borrow::Cow<'_, str>, u32> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| (d.inst_name(i), i))
        .collect();
    let mut i = start + 2;
    while i < toks.len() && toks[i] != "END" {
        if toks[i] == "-" && i + 1 < toks.len() {
            let name = toks[i + 1];
            let net = (0..d.nets.len()).find(|&n| *d.nets.alive.get(n) && &*d.net_name(n) == name);
            i += 2;
            while i < toks.len() && toks[i] != ";" && toks[i] != "+" {
                if toks[i] == "("
                    && let (Some(n), Some(&inst), Some(&pin)) =
                        (net, toks.get(i + 1), toks.get(i + 2))
                {
                    if inst == "*" {
                        out.by_name.push((pin.to_owned(), n));
                    } else if let Some(&k) = insts.get(inst.replace('\\', "").as_str()) {
                        out.by_inst.insert((k, pin.to_owned()), n);
                    }
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn run_ours(
    db: &Db,
    supplies: &Supplies,
    threads: usize,
    how: Partition,
    scope: Scope,
) -> Result<Ours> {
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_ref().context("no library set")?;
    sc_kernel::run_at(threads, || -> Result<Ours> {
        let run_start = Instant::now();
        let sampler = Sampler::start(run_start);
        let ((tech, _), p_rules) = timed(|| {
            Tech::new(
                libs.layers(),
                libs.layer_rules(),
                libs.dbu_per_micron(),
                libs.manufacturing_grid(),
            )
        });
        let (shapes, p_extract) =
            timed(|| sc_drc::extract::shapes_of(d, libs, &|i, p| supplies.of(i, p)));
        let (shapes, _) = shapes.map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let n = shapes.len();
        let (engine, p_build) = timed(|| Engine::build(tech, shapes, scope));
        let (engine, _) = engine.map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let (windows, p_windows) = timed(|| sc_drc::partition::windows(&engine, how));
        let windows = windows.map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let check_start = run_start.elapsed().as_secs_f64();
        let (res, p_check) =
            timed(|| sc_drc::check_windows(&engine, &windows, &sc_kernel::Job::default()));
        let check_end = run_start.elapsed().as_secs_f64();
        let violations = res.map_err(|e| anyhow::anyhow!("{}", e.message))?;
        let taken = sampler.finish();
        let share = |from: f64, to: f64| {
            let (mut one, mut all) = (0u32, 0u32);
            for &(t, n) in &taken {
                if t >= from && t <= to {
                    all += 1;
                    one += u32::from(n <= 1);
                }
            }
            f64::from(one) / f64::from(all.max(1))
        };
        Ok(Ours {
            violations,
            phases: vec![
                ("rules", p_rules),
                ("extract", p_extract),
                ("build", p_build),
                ("windows", p_windows),
                ("check", p_check),
            ],
            windows: windows.len(),
            one_busy: share(0.0, check_end),
            one_busy_check: share(check_start, check_end),
            shapes: n,
            polys: engine.polys.len(),
            peak_mib: peak_mib(),
        })
    })
    .map_err(|e| anyhow::anyhow!("{}", e.message))?
}

/// The peak resident set of this process so far, in MiB.
pub(crate) fn peak_mib() -> u64 {
    use nix::sys::resource::{UsageWho, getrusage};
    getrusage(UsageWho::RUSAGE_SELF).map_or(0, |u| u.max_rss().cast_unsigned() / 1024)
}

/// Samples how many threads of this process run, about every millisecond, leaving out itself.
pub(crate) struct Sampler {
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: std::thread::JoinHandle<Vec<(f64, u32)>>,
}

impl Sampler {
    pub(crate) fn start(from: Instant) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let me = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|p| p.file_name().map(std::borrow::ToOwned::to_owned));
            let mut out = Vec::new();
            while !flag.load(Ordering::Relaxed) {
                let mut running = 0;
                if let Ok(dir) = std::fs::read_dir("/proc/self/task") {
                    for e in dir.flatten() {
                        if Some(e.file_name()) == me {
                            continue;
                        }
                        let stat = std::fs::read_to_string(e.path().join("stat"));
                        // The state is the first word after the closing parenthesis of the name.
                        if let Ok(t) = stat
                            && let Some((_, rest)) = t.rsplit_once(')')
                            && rest.trim_start().starts_with('R')
                        {
                            running += 1;
                        }
                    }
                }
                out.push((from.elapsed().as_secs_f64(), running));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            out
        });
        Self { stop, handle }
    }

    pub(crate) fn finish(self) -> Vec<(f64, u32)> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.handle.join().unwrap_or_default()
    }
}

/// The reference checker's name of one of our rule kinds.
fn their_name(r: Rule) -> &'static str {
    match r {
        Rule::Short => "Short",
        Rule::CutShort => "Cut Short",
        Rule::MinWidth => "Min Width",
        Rule::MetalSpacing => "Metal Spacing",
        Rule::EolSpacing => "EOL Spacing",
        Rule::CutSpacing => "Cut Spacing",
        Rule::Enclosure => "(enclosure: not checked by the reference)",
        Rule::MinArea => "Min Area",
        Rule::MinEnclosedArea => "Min Hole",
        Rule::MinStep => "Min Step",
        Rule::OffGrid => "Off Grid",
        Rule::NsMetal => "NS Metal",
        Rule::Lef58Eol => "Lef58SpacingEndOfLine",
        Rule::EolKeepOut => "Lef58EolKeepOut",
        Rule::CornerSpacing => "Corner Spacing",
        Rule::RectOnly => "Rect Only",
        Rule::CutClassSpacing => "Lef58CutSpacingTable",
        Rule::CutClassEnclosure => "Lef58Enclosure",
        Rule::MinimumCut => "Minimum Cut",
        Rule::RightWayOnGrid => "(right way on grid: not checked by the reference)",
    }
}

/// Runs `OpenROAD` on a script; the measurement.
fn openroad(
    work: &Path,
    name: &str,
    tcl: &str,
    o: &Options,
) -> Result<crate::pulp::proctree::Measured> {
    let exe = std::env::current_exe()?;
    let bin = env_dir("SC_OPENROAD")?.join("bin/openroad");
    let path = work.join(format!("{name}.tcl"));
    std::fs::write(&path, tcl)?;
    let argv = [
        bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-exit".to_owned(),
        path.display().to_string(),
    ];
    let (m, log) = crate::pulp::proc::measure(
        &exe,
        work,
        work,
        name,
        o.timeout_s.unwrap_or(1800),
        o.mem_cap_gib.unwrap_or(16),
        &argv,
    )?;
    if m.exit_code != Some(0) {
        bail!(
            "OpenROAD failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 30)
        );
    }
    Ok(m)
}

/// Our violations as markers: the kind and layer names of the reference and the rectangle.
fn markers_of(libs: &LibSet, v: &[Violation]) -> Vec<Marker> {
    v.iter()
        .map(|v| {
            (
                their_name(v.rule).to_owned(),
                libs.layers()[v.layer as usize].name.clone(),
                v.rect,
            )
        })
        .collect()
}

/// The comparison of our markers with the reference markers on one DEF.
pub(crate) struct Compared {
    /// The markers the reference reported.
    pub reported: usize,
    /// The reference markers that stand: reported, less the artifacts.
    pub confirmed: Vec<Marker>,
    /// The worker-edge artifacts with their counts.
    pub artifacts: Vec<(Marker, usize)>,
    /// The candidates that were re-checked.
    pub rechecked: usize,
    pub rounds: u32,
    pub wall_s: f64,
    /// Our markers, each distinct one with its count.
    pub ours_keys: BTreeMap<Marker, usize>,
    /// The confirmed reference markers, each distinct one with its count.
    pub theirs_keys: BTreeMap<Marker, usize>,
}

impl Compared {
    /// The number of artifact markers.
    pub fn artifact_count(&self) -> usize {
        self.artifacts.iter().map(|a| a.1).sum()
    }

    /// Distinct markers both sides report.
    pub fn matched(&self) -> usize {
        self.ours_keys
            .keys()
            .filter(|k| self.theirs_keys.contains_key(*k))
            .count()
    }

    /// Distinct markers only ours reports.
    pub fn ours_only(&self) -> usize {
        self.ours_keys.len() - self.matched()
    }

    /// Distinct confirmed markers only the reference reports.
    pub fn theirs_only(&self) -> usize {
        self.theirs_keys.len() - self.matched()
    }

    /// The rows of `artifacts.tsv`.
    pub fn artifacts_tsv(&self) -> String {
        let mut t = String::from("rule\tlayer\txlo\tylo\txhi\tyhi\tcount\n");
        for (k, n) in &self.artifacts {
            let _ = writeln!(
                t,
                "{}\t{}\t{}\t{}\t{}\t{}\t{n}",
                k.0, k.1, k.2.lo.x, k.2.lo.y, k.2.hi.x, k.2.hi.y
            );
        }
        t
    }

    /// The counts for a report, as JSON.
    pub fn detail(&self) -> serde_json::Value {
        serde_json::json!({
            "ours": self.ours_keys.values().sum::<usize>(),
            "theirs_reported": self.reported,
            "theirs_confirmed": self.confirmed.len(),
            "theirs_artifacts": self.artifact_count(),
            "matched": self.matched(),
            "ours_only": self.ours_only(),
            "theirs_only": self.theirs_only(),
        })
    }
}

/// Matches our markers with the reference markers by kind, layer and rectangle (exact). A
/// reference marker ours does not report goes to `confirm`, which re-checks it with the check box
/// set to the marker; one it does not confirm is a worker-edge artifact and leaves the reference
/// total. Markers both sides report are not checked again.
///
/// # Errors
/// A failed `confirm`.
pub(crate) fn compare(
    ours: &[Marker],
    theirs: &[Marker],
    confirm: &mut dyn FnMut(&[Marker]) -> Result<crate::drc_tiles::Recheck>,
) -> Result<Compared> {
    let mut ours_keys: BTreeMap<Marker, usize> = BTreeMap::new();
    for m in ours {
        *ours_keys.entry(m.clone()).or_default() += 1;
    }
    let mut theirs_keys: BTreeMap<Marker, usize> = BTreeMap::new();
    for m in theirs {
        *theirs_keys.entry(m.clone()).or_default() += 1;
    }
    let candidates: Vec<Marker> = theirs_keys
        .keys()
        .filter(|k| !ours_keys.contains_key(*k))
        .cloned()
        .collect();
    let re = confirm(&candidates)?;
    let mut artifacts = Vec::new();
    for k in &re.artifacts {
        if let Some(n) = theirs_keys.remove(k) {
            artifacts.push((k.clone(), n));
        }
    }
    let confirmed: Vec<Marker> = theirs
        .iter()
        .filter(|m| theirs_keys.contains_key(*m))
        .cloned()
        .collect();
    Ok(Compared {
        reported: theirs.len(),
        confirmed,
        artifacts,
        rechecked: candidates.len().min(crate::drc_tiles::CONFIRM_MAX),
        rounds: re.rounds,
        wall_s: re.wall_s,
        ours_keys,
        theirs_keys,
    })
}

/// The comparison on a routed DEF for the routing benches: our checker (`sc-drc`, regular
/// wiring) and the reference checker (`drt::check_drc`, tile by tile), the reference-only
/// markers re-checked. `lefs` are the technology LEF and then the cell LEF files; `liberty` is
/// the Liberty file of the kit. Writes `<name>-artifacts.tsv` to `work`.
///
/// # Errors
/// A missing input, a failed run of either checker.
pub(crate) fn compare_def(
    bin: &Path,
    lefs: &[PathBuf],
    liberty: &Path,
    def: &Path,
    threads: u32,
    work: &Path,
    name: &str,
) -> Result<Compared> {
    let (tech, cells) = lefs.split_first().context("no technology LEF")?;
    let libs = libset(tech, cells, liberty)?;
    let text = with_gcell_grid(
        std::fs::read_to_string(def).with_context(|| format!("cannot read {}", def.display()))?,
    )?;
    let db = load(&libs, &text)?;
    let supply = supplies(&db.snapshot().design, &text);
    let ours = run_ours(
        &db,
        &supply,
        threads.max(1) as usize,
        Partition::Adaptive,
        Scope::Routed,
    )?;
    let mut run = |n: &str, tcl: &str| -> Result<f64> {
        Ok(crate::route_detailed::openroad(bin, work, n, tcl)?.0.wall_s)
    };
    let theirs = crate::drc_tiles::check(lefs, def, threads.max(1), work, name, &mut run)?;
    let confirm_name = format!("{name}-confirm");
    let cmp = compare(
        &markers_of(&libs, &ours.violations),
        &theirs.markers,
        &mut |c| {
            crate::drc_tiles::confirm(lefs, def, threads.max(1), work, &confirm_name, c, &mut run)
        },
    )?;
    std::fs::write(
        work.join(format!("{name}-artifacts.tsv")),
        cmp.artifacts_tsv(),
    )?;
    Ok(cmp)
}

/// Runs the comparison.
///
/// # Errors
/// A missing input or tool, a failed tool, or a difference between our runs.
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let (tech, cells, lib) = kit_files(o)?;
    let libs = libset(&tech, &cells, &lib)?;
    let work = o.out.clone().unwrap_or_else(|| {
        root.join("target/bench/drc-compare").join(
            o.def
                .file_stem()
                .map_or_else(|| "design".to_owned(), |s| s.to_string_lossy().into_owned()),
        )
    });
    std::fs::create_dir_all(&work)?;
    let work = work.canonicalize()?;
    let mut text = std::fs::read_to_string(&o.def)
        .with_context(|| format!("cannot read {}", o.def.display()))?;
    if o.inject > 0 {
        let (t, adds) = inject(&text, &libs, o.inject, o.seed)?;
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for a in &adds {
            *kinds.entry(a.kind).or_default() += 1;
        }
        println!(
            "injected {} shapes (seed {}): {kinds:?}",
            adds.len(),
            o.seed
        );
        text = t;
    }
    if let Some(far) = o.far {
        let die = die_area(&text)?;
        let list = nets(&text)?;
        let (_, end, pts) = list.first().context("no routed net")?;
        let x = die.2 + far;
        let wire = format!(
            "\n      NEW {} ( {x} {} ) ( {} * ) ",
            pts[0].layer,
            pts[0].y,
            x + 1000
        );
        text.insert_str(*end, &wire);
    }
    let text = with_gcell_grid(text)?;
    let def_path = work.join("design.def");
    std::fs::write(&def_path, &text)?;
    let (db, p_read) = timed(|| load(&libs, &text));
    let db = db?;
    println!("load average: {}", load_average());
    println!("ours: read {:.3} s", p_read.wall);
    let threads = o.threads.max(1) as usize;
    let scope = match o.scope {
        ScopeArg::Routed => Scope::Routed,
        ScopeArg::Wiring => Scope::Wiring,
        ScopeArg::All => Scope::All,
    };
    let supply = supplies(&db.snapshot().design, &text);
    let ours = run_ours(&db, &supply, threads, Partition::Adaptive, scope)?;
    let uniform_n = (ours.windows as f64).sqrt().ceil() as u32;
    let uni = run_ours(&db, &supply, threads, Partition::Uniform(uniform_n), scope)?;
    let one = run_ours(&db, &supply, 1, Partition::Adaptive, scope)?;
    if uni.violations != ours.violations || one.violations != ours.violations {
        bail!("our checker gave different lists for uniform windows or one thread");
    }
    println!(
        "ours: {} shapes, {} polygons, {} violations (same at 1 thread and with uniform windows)",
        ours.shapes,
        ours.polys,
        ours.violations.len()
    );
    for (name, r) in [("adaptive", &ours), ("uniform", &uni), ("1 thread", &one)] {
        let mut line = format!("ours {name:<9} windows {:>6}", r.windows);
        let (mut w, mut c) = (0.0, 0.0);
        for (p, ph) in &r.phases {
            let _ = write!(line, "  {p} {:.3}/{:.3}", ph.wall, ph.cpu);
            w += ph.wall;
            c += ph.cpu;
        }
        let check = r
            .phases
            .iter()
            .find(|p| p.0 == "check")
            .map_or(Phase::default(), |p| p.1);
        let th = if name == "1 thread" {
            1.0
        } else {
            threads as f64
        };
        let _ = write!(
            line,
            "  total {w:.3} s wall {c:.3} s cpu  efficiency {:.2} (check {:.2})  one-busy share {:.2} (check {:.2})  peak {} MiB",
            c / (w * th).max(1e-9),
            check.cpu / (check.wall * th).max(1e-9),
            r.one_busy,
            r.one_busy_check,
            r.peak_mib
        );
        println!("{line}");
    }
    let mut ours_tsv = String::from("rule\tlayer\txlo\tylo\txhi\tyhi\n");
    for v in &ours.violations {
        let _ = writeln!(
            ours_tsv,
            "{}\t{}\t{}\t{}\t{}\t{}",
            v.rule.name(),
            libs.layers()[v.layer as usize].name,
            v.rect.lo.x,
            v.rect.lo.y,
            v.rect.hi.x,
            v.rect.hi.y
        );
    }
    std::fs::write(work.join("ours.tsv"), ours_tsv)?;
    if o.ours_only {
        return Ok(());
    }
    let mut lefs = format!("read_lef {}\n", tech.display());
    for c in &cells {
        let _ = writeln!(lefs, "catch {{ read_lef {} }}", c.display());
    }
    let read = format!(
        "{lefs}read_def {}\nset_thread_count {threads}\n",
        def_path.display()
    );
    for net in &o.power_grid {
        let name = format!("or-grid-{net}");
        openroad(
            &work,
            &name,
            &format!(
                "{read}check_power_grid -net {net} -floorplanning -dont_require_terminals\nexit\n"
            ),
            o,
        )
        .with_context(|| format!("check_power_grid on {net}"))?;
        println!("theirs: check_power_grid on {net}: connected");
    }
    let m_read = openroad(&work, "or-read", &format!("{read}exit\n"), o)?;
    // Tile by tile, a tile at the cap of the report cut again, each marker once.
    let mut lef_files = vec![tech.clone()];
    lef_files.extend(cells.iter().cloned());
    let mut peak_kib = 0;
    let mut cpu_s = 0.0;
    let mut run = |name: &str, tcl: &str| -> Result<f64> {
        let m = openroad(&work, name, tcl, o)?;
        peak_kib = peak_kib.max(m.max_rss_kib);
        cpu_s += m.cpu_s;
        Ok(m.wall_s)
    };
    let checked = crate::drc_tiles::check(
        &lef_files,
        &def_path,
        o.threads.max(1),
        &work,
        "or-check",
        &mut run,
    )?;
    let theirs = checked.markers;
    println!(
        "theirs: read {:.3} s, check {:.3} s wall ({} runs, the read of each taken off) {:.3} s cpu, peak {} MiB; {} violations",
        m_read.wall_s,
        checked.wall_s - f64::from(checked.rounds) * m_read.wall_s,
        checked.rounds,
        cpu_s,
        peak_kib / 1024,
        theirs.len()
    );
    let ours_markers = markers_of(&libs, &ours.violations);
    let mut run2 =
        |name: &str, tcl: &str| -> Result<f64> { Ok(openroad(&work, name, tcl, o)?.wall_s) };
    let cmp = compare(&ours_markers, &theirs, &mut |c| {
        crate::drc_tiles::confirm(
            &lef_files,
            &def_path,
            o.threads.max(1),
            &work,
            "or-confirm",
            c,
            &mut run2,
        )
    })?;
    std::fs::write(work.join("artifacts.tsv"), cmp.artifacts_tsv())?;
    println!(
        "theirs: {} confirmed, {} worker-edge artifacts (reported {}; {} candidates re-checked in {} runs, {:.3} s wall)",
        cmp.confirmed.len(),
        cmp.artifact_count(),
        cmp.reported,
        cmp.rechecked,
        cmp.rounds,
        cmp.wall_s
    );
    std::fs::write(
        work.join("summary.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "ours": ours.violations.len(),
            "theirs_reported": cmp.reported,
            "theirs_confirmed": cmp.confirmed.len(),
            "theirs_artifacts": cmp.artifact_count(),
            "rechecked": cmp.rechecked,
        }))?,
    )?;
    let (ours_keys, their_keys) = (cmp.ours_keys, cmp.theirs_keys);
    let mut table: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    let ours_kinds: Vec<&str> = Rule::ALL.iter().map(|r| their_name(*r)).collect();
    for k in ours_keys.keys() {
        let e = table.entry(k.0.clone()).or_default();
        if their_keys.contains_key(k) {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
    }
    for k in their_keys.keys() {
        if !ours_keys.contains_key(k) {
            table.entry(k.0.clone()).or_default().2 += 1;
        }
    }
    let mut diff = String::new();
    for k in ours_keys.keys().filter(|k| !their_keys.contains_key(*k)) {
        let _ = writeln!(diff, "ours\t{}\t{}\t{:?}", k.0, k.1, k.2);
    }
    for k in their_keys.keys().filter(|k| !ours_keys.contains_key(*k)) {
        let _ = writeln!(diff, "theirs\t{}\t{}\t{:?}", k.0, k.1, k.2);
    }
    std::fs::write(work.join("diff.tsv"), diff)?;
    println!(
        "{:<42} {:>8} {:>10} {:>12}",
        "rule kind", "matched", "ours-only", "theirs-only"
    );
    for (k, (m, a, b)) in &table {
        let tag = if ours_kinds.contains(&k.as_str()) {
            ""
        } else {
            " (not in our list)"
        };
        println!("{:<42} {m:>8} {a:>10} {b:>12}", format!("{k}{tag}"));
    }
    println!("files: {}", work.display());
    Ok(())
}

/// The flops of the generated netlist of the ASAP7 fixture.
const FLOPS: usize = 16;

/// The default flops of the generated netlist of the IHP fixture.
const IHP_FLOPS: usize = 48;

/// A generated netlist of `flops` flops: flop `i` is fed by the `xor` of flop `i + 1` and flop
/// `i + 5` (modulo `flops`), except that the first two take the inputs `a` and `b`; `y` is the
/// `xor` of two flops. On ASAP7 an inverter gives each flop its true output; the IHP flop has
/// one, and its reset is the input `rst`.
fn fixture_netlist(kit: Kit, flops: usize) -> String {
    let ihp = kit == Kit::Ihp;
    let (xor, ff, inputs) = if ihp {
        ("sg13g2_xor2_1", "sg13g2_dfrbp_1", "clk, rst, a, b")
    } else {
        ("XOR2xp5_ASAP7_75t_R", "DFFHQNx1_ASAP7_75t_R", "clk, a, b")
    };
    let xp = if ihp {
        ("A", "B", "X")
    } else {
        ("A", "B", "Y")
    };
    let mut t = format!("module top ({inputs}, y);\n  input {inputs};\n  output y;\n");
    for i in 0..flops {
        let _ = writeln!(t, "  wire q{i}, d{i}, qn{i};");
    }
    for i in 0..flops {
        let second = match i {
            0 => "a".to_owned(),
            1 => "b".to_owned(),
            _ => format!("q{}", (i + 5) % flops),
        };
        let _ = writeln!(
            t,
            "  {xor} x{i} (.{}(q{}), .{}({second}), .{}(d{i}));",
            xp.0,
            (i + 1) % flops,
            xp.1,
            xp.2
        );
        if ihp {
            let _ = writeln!(
                t,
                "  {ff} f{i} (.CLK(clk), .D(d{i}), .RESET_B(rst), .Q(q{i}), .Q_N(qn{i}));"
            );
        } else {
            let _ = writeln!(t, "  {ff} f{i} (.CLK(clk), .D(d{i}), .QN(qn{i}));");
            let _ = writeln!(t, "  INVx1_ASAP7_75t_R n{i} (.A(qn{i}), .Y(q{i}));");
        }
    }
    let _ = writeln!(t, "  {xor} xo (.A(q3), .B(q9), .{}(y));\nendmodule", xp.2);
    t
}

/// `OpenROAD` places and routes [`fixture_netlist`] with the platform files of
/// OpenROAD-flow-scripts and replaces the committed fixture
/// `bench/reference/routed-def/asap7-routed.def`, or for the IHP kit (`flops` flops) writes the routed DEF to
/// `target/bench/drc-compare/ihp-fixture/routed.def` (not committed; the antenna comparison
/// reads it).
///
/// # Errors
/// A missing tool or a failed flow.
pub fn route_fixture(root: &Path, kit: Kit, flops: Option<usize>) -> Result<()> {
    let o = Options {
        def: PathBuf::new(),
        kit,
        tech_lef: None,
        cell_lefs: Vec::new(),
        inject: 0,
        seed: 0,
        threads: 8,
        out: None,
        ours_only: false,
        timeout_s: None,
        mem_cap_gib: None,
        scope: ScopeArg::Routed,
        far: None,
        power_grid: Vec::new(),
    };
    let ihp = kit == Kit::Ihp;
    let work = root.join(if ihp {
        "target/bench/drc-compare/ihp-fixture"
    } else {
        "target/bench/drc-compare/asap7-fixture"
    });
    std::fs::create_dir_all(&work)?;
    let work = work.canonicalize()?;
    let flops = flops.unwrap_or(if ihp { IHP_FLOPS } else { FLOPS });
    std::fs::write(work.join("top.v"), fixture_netlist(kit, flops))?;
    let tcl = if ihp {
        let d = env_dir("SC_IHP_IO")?;
        format!(
            "read_lef {d}/sg13g2_tech.lef\n\
             read_lef {d}/sg13g2_stdcell.lef\n\
             read_liberty {d}/sg13g2_stdcell_typ_1p20V_25C.lib\n\
             read_verilog top.v\n\
             link_design top\n\
             initialize_floorplan -utilization 30 -aspect_ratio 1 -core_space 25 -site CoreSite\n\
             source {d}/make_tracks.tcl\n\
             source {d}/pdn.tcl\n\
             pdngen\n\
             place_pins -hor_layers Metal3 -ver_layers Metal2\n\
             global_placement -skip_io\n\
             global_placement -density 0.5\n\
             detailed_placement\n\
             set_routing_layers -signal Metal2-Metal5\n\
             global_route\n\
             detailed_route\n\
             write_def routed.def\n",
            d = d.display()
        )
    } else {
        let p = env_dir("SC_ORFS")?.join("flow/platforms/asap7");
        let a = env_dir("SC_ASAP7")?;
        format!(
            "read_lef {p}/lef/asap7_tech_1x_201209.lef\n\
             read_lef {p}/lef/asap7sc7p5t_28_R_1x_220121a.lef\n\
             read_liberty {a}/asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib\n\
             read_liberty {a}/asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib\n\
             read_liberty {a}/asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib\n\
             read_verilog top.v\n\
             link_design top\n\
             initialize_floorplan -utilization 30 -aspect_ratio 1 -core_space 1 -site asap7sc7p5t\n\
             source {p}/openRoad/make_tracks.tcl\n\
             source {p}/openRoad/pdn/grid_strategy-M1-M2-M5-M6.tcl\n\
             pdngen\n\
             place_pins -hor_layers M4 -ver_layers M5\n\
             global_placement -skip_io\n\
             global_placement -density 0.5\n\
             detailed_placement\n\
             set_routing_layers -signal M2-M7\n\
             global_route\n\
             detailed_route\n\
             write_def routed.def\n",
            p = p.display(),
            a = a.display()
        )
    };
    openroad(&work, "route", &tcl, &o)?;
    if !ihp {
        std::fs::copy(
            work.join("routed.def"),
            root.join("bench/reference/routed-def/asap7-routed.def"),
        )?;
    }
    println!("{}", work.join("routed.def").display());
    Ok(())
}

#[cfg(test)]
mod gcell_tests {
    use super::with_gcell_grid;

    #[test]
    fn a_def_without_a_gcell_grid_gets_one_over_its_die() {
        let t = "DESIGN a ;\nDIEAREA ( 0 0 ) ( 6400 3200 ) ;\nEND DESIGN\n".to_owned();
        let g = with_gcell_grid(t).unwrap();
        assert!(g.contains("GCELLGRID X 0 DO 65 STEP 100 ;"), "{g}");
        assert!(g.contains("GCELLGRID Y 0 DO 65 STEP 50 ;"), "{g}");
        // A file with a grid stays as it is.
        assert_eq!(with_gcell_grid(g.clone()).unwrap(), g);
    }
}

#[cfg(test)]
mod compare_tests {
    use sc_core::geom::{Point, Rect};

    use super::*;
    use crate::drc_tiles::Recheck;

    fn m(rule: &str, x: i32) -> Marker {
        (
            rule.to_owned(),
            "met1".to_owned(),
            Rect::new(Point { x, y: 0 }, Point { x: x + 10, y: 10 }),
        )
    }

    #[test]
    fn a_matched_marker_is_not_rechecked_an_artifact_leaves_and_a_confirmed_one_stays() {
        let ours = [m("Short", 0), m("Short", 0), m("Metal Spacing", 100)];
        // Reported: the match (once), an artifact seen twice, a reference-only one that stands.
        let theirs = [
            m("Short", 0),
            m("Metal Spacing", 200),
            m("Metal Spacing", 200),
            m("Cut Spacing", 300),
        ];
        let mut asked = Vec::new();
        let c = compare(&ours, &theirs, &mut |cands| {
            asked = cands.to_vec();
            Ok(Recheck {
                confirmed: vec![m("Cut Spacing", 300)],
                artifacts: vec![m("Metal Spacing", 200)],
                rounds: 1,
                wall_s: 0.5,
            })
        })
        .unwrap();
        assert_eq!(asked, vec![m("Cut Spacing", 300), m("Metal Spacing", 200)]);
        assert_eq!(c.reported, 4);
        assert_eq!(c.confirmed, vec![m("Short", 0), m("Cut Spacing", 300)]);
        assert_eq!(c.artifacts, vec![(m("Metal Spacing", 200), 2)]);
        assert_eq!(c.artifact_count(), 2);
        assert_eq!((c.matched(), c.ours_only(), c.theirs_only()), (1, 1, 1));
        assert_eq!(c.rechecked, 2);
        let d = c.detail();
        assert_eq!(d["ours"], 3);
        assert_eq!(d["theirs_reported"], 4);
        assert_eq!(d["theirs_confirmed"], 2);
        assert_eq!(d["theirs_artifacts"], 2);
        assert_eq!(
            c.artifacts_tsv(),
            "rule\tlayer\txlo\tylo\txhi\tyhi\tcount\nMetal Spacing\tmet1\t200\t0\t210\t10\t2\n"
        );
    }
}

#[cfg(test)]
mod tests {
    use sc_core::geom::{Point, Rect};

    use super::*;

    /// The rules of the sky130 kit with `load` and the full check of a routed fixture. Both
    /// committed routed fixtures were routed clean by the reference tool.
    #[test]
    fn our_checker_finds_the_routed_fixture_clean_and_an_added_short() {
        let libs = crate::timing::design::sky130().unwrap();
        let text = include_str!("../../bench/reference/routed-def/routed.def");
        let check = |t: &str| {
            let db = load(&libs, t).unwrap();
            run_ours(
                &db,
                &supplies(&db.snapshot().design, t),
                2,
                Partition::Adaptive,
                Scope::Routed,
            )
            .unwrap()
            .violations
        };
        assert_eq!(check(text), []);
        // A wire of net `a` on the met3 wire of net `b`.
        let shorted = text.replacen(
            "NEW met1 ( 3910 17510 ) M1M2_PR ;",
            "NEW met1 ( 3910 17510 ) M1M2_PR\n      NEW met3 ( 3000 22100 ) ( 3500 * ) ;",
            1,
        );
        let v = check(&shorted);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].rule, Rule::Short);
        assert_eq!(libs.layers()[v[0].layer as usize].name, "met3");
        assert_eq!(
            v[0].rect,
            Rect::new(Point { x: 2850, y: 21950 }, Point { x: 3650, y: 22250 })
        );
    }

    #[test]
    fn the_supply_connections_are_read_by_rule_and_by_instance() {
        let libs = crate::timing::design::sky130().unwrap();
        let text = include_str!("../../bench/reference/routed-def/routed.def");
        let db = load(&libs, text).unwrap();
        let s = supplies(&db.snapshot().design, text);
        assert_ne!(s.by_name.len() + s.by_inst.len(), 0);
    }

    #[test]
    fn the_nets_and_their_points_are_found() {
        let t = "X\nNETS 2 ;\n - a ( PIN a ) + USE SIGNAL\n + ROUTED met3 ( 460 19380 0 ) ( 3910 * )\n NEW met2 ( 3910 19380 ) M2M3_PR ;\n - b ( x B ) ;\nEND NETS\n";
        let n = nets(t).unwrap();
        assert_eq!(n.len(), 1);
        let p = &n[0].2;
        assert_eq!(p.len(), 3);
        assert_eq!((p[1].x, p[1].y), (3910, 19380));
        assert_eq!(p[2].via.as_deref(), Some("M2M3_PR"));
        assert_eq!(p[2].layer, "met2");
    }
}
