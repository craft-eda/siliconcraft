//! `bench corpus synth --corpus epfl --best`: a research table that puts the best published
//! LUT-6 netlist of an EPFL circuit next to our LUT-6 cover of it.
//!
//! The published netlists are the files of `best_results/size` of the suite (`SC_EPFL_BEST`,
//! `nix/epfl-best.nix`), BLIF `.names` tables read by `sc-blif`. Per circuit the command
//!
//! 1. checks the published netlist against the original circuit (the AIG of the Bit IR after
//!    the stage `lower`): ports paired by name, or by position when the netlist has anonymous names (`pi0`, `n2`), then the SAT sweep of `sc-check` with 256 random
//!    patterns first (`oracle_logic::prove_sc`);
//! 2. measures the structure of six LUT-6 networks (see [`Graph`]): the published one, our
//!    size cover of the original before and after the stage `logic_opt`, our size cover of the
//!    published netlist as an AIG with nothing between, and the flow of `synth` run on the
//!    published netlist written as Verilog, covered before and after the stage `logic_opt`;
//! 3. for the arbiter, describes the logic that consecutive grants share.
//!
//! The reader of the BLIF files is `sc_blif`; the conversion to Verilog here writes one `assign`
//! per `.names` (the form of the other circuits of the suite, with escaped port names).
//! Nothing is recorded.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_aiger::{Aig, AigAnd, SymKind};
use sc_bit::aiger::aig_to_module;
use sc_bit::{BIT, BModuleId, BitIr};
use sc_blif::{Model, Node};
use sc_synth::map::lut::{LutCover, LutMode, LutOpts, lut_check, lut_cover};

use crate::oracle_logic::{Proved, prove_sc};

/// The folder of the best size netlists below `SC_EPFL_BEST`.
const SIZE_DIR: &str = "best_results/size";

/// The seed of the check of our cover against the Bit IR it covers.
const SEED: u64 = 0x5C_E9F1;

/// The published netlist of circuit `id`: the file `<id>_size_<year>.blif`.
pub(crate) fn best_file(id: &str) -> Result<PathBuf> {
    let root = std::env::var_os("SC_EPFL_BEST")
        .context("SC_EPFL_BEST is not set; run inside `nix develop .#synth`")?;
    let dir = Path::new(&root).join(SIZE_DIR);
    let prefix = format!("{id}_size_");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with(&prefix)
                    && Path::new(n)
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("blif"))
            })
        })
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("no `{prefix}*.blif` in {}", dir.display()),
        _ => bail!("more than one `{prefix}*.blif` in {}", dir.display()),
    }
}

// ---------------------------------------------------------------------------------------
// The LUT network

/// The source of a LUT input or an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Src {
    Const,
    Pi(u32),
    Lut(u32),
}

/// A network of LUTs: the fan-in of each LUT, in dependency order, and the outputs.
#[derive(Debug, Default)]
pub(crate) struct Graph {
    pub pis: usize,
    pub fanin: Vec<Vec<Src>>,
    pub tt: Vec<Option<u64>>,
    pub outputs: Vec<Src>,
    /// The name of each output, when the network has them.
    pub out_names: Vec<String>,
    pub pi_names: Vec<String>,
}

/// The network of the published netlist. A node with more than one input is a LUT; a node with
/// one input or none is a wire to its input or a constant, as in our cover, so the count is the
/// published "LUT-6 count".
pub(crate) fn graph_of_model(m: &Model) -> Result<Graph> {
    let mut src: Vec<Option<Src>> = vec![None; m.signals.len()];
    let mut g = Graph {
        pis: m.inputs.len(),
        ..Graph::default()
    };
    for (i, &s) in m.inputs.iter().enumerate() {
        src[s as usize] = Some(Src::Pi(u32::try_from(i)?));
        g.pi_names.push(m.signals[s as usize].clone());
    }
    let mut driver: HashMap<u32, usize> = HashMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        driver.insert(n.out, i);
    }
    let mut state = vec![0u8; m.nodes.len()];
    // An iterative walk in dependency order.
    for start in 0..m.nodes.len() {
        let mut stack = vec![start];
        while let Some(&i) = stack.last() {
            if state[i] == 2 {
                stack.pop();
                continue;
            }
            let n: &Node = &m.nodes[i];
            let mut waiting = false;
            for &s in &n.ins {
                if src[s as usize].is_none() {
                    let d = *driver.get(&s).with_context(|| {
                        format!("signal `{}` has no driver", m.signals[s as usize])
                    })?;
                    if state[d] == 1 {
                        bail!("a combinational cycle through `{}`", m.signals[s as usize]);
                    }
                    if state[d] == 0 {
                        stack.push(d);
                        waiting = true;
                    }
                }
            }
            if waiting {
                state[i] = 1;
                continue;
            }
            state[i] = 2;
            stack.pop();
            let ins: Vec<Src> = n
                .ins
                .iter()
                .map(|&s| src[s as usize].unwrap_or(Src::Const))
                .collect();
            let tt = n.truth_table();
            src[n.out as usize] = Some(if n.ins.len() >= 2 {
                g.fanin.push(ins);
                g.tt.push(tt);
                Src::Lut(u32::try_from(g.fanin.len() - 1)?)
            } else if n.ins.is_empty() {
                Src::Const
            } else {
                match tt {
                    Some(0b01 | 0b10) => ins[0],
                    _ => Src::Const,
                }
            });
            state[i] = 2;
        }
    }
    for &s in &m.outputs {
        g.outputs.push(
            src[s as usize]
                .with_context(|| format!("output `{}` has no driver", m.signals[s as usize]))?,
        );
        g.out_names.push(m.signals[s as usize].clone());
    }
    Ok(g)
}

/// The network of one cover of ours. Its outputs are in the port order of the Bit IR.
pub(crate) fn graph_of_cover(cover: &LutCover) -> Graph {
    let mut lut_of: HashMap<u32, u32> = HashMap::new();
    for (i, l) in cover.luts.iter().enumerate() {
        lut_of.insert(l.root.raw(), u32::try_from(i).unwrap_or(u32::MAX));
    }
    let mut pi_of: HashMap<u32, u32> = HashMap::new();
    let mut g = Graph::default();
    let resolve = |node: u32, pi_of: &mut HashMap<u32, u32>| -> Src {
        if let Some(&l) = lut_of.get(&node) {
            return Src::Lut(l);
        }
        if node == sc_bit::Lit::FALSE.node().raw() {
            return Src::Const;
        }
        let next = u32::try_from(pi_of.len()).unwrap_or(u32::MAX);
        Src::Pi(*pi_of.entry(node).or_insert(next))
    };
    for l in &cover.luts {
        let ins: Vec<Src> = l
            .leaves
            .iter()
            .map(|n| resolve(n.raw(), &mut pi_of))
            .collect();
        g.fanin.push(ins);
        g.tt.push(Some(l.tt));
    }
    for o in &cover.outputs {
        let s = resolve(o.node().raw(), &mut pi_of);
        g.outputs.push(s);
    }
    g.pis = pi_of.len();
    g
}

// ---------------------------------------------------------------------------------------
// The structure

/// The structure of one network.
pub(crate) struct Stats {
    pub luts: usize,
    pub levels: u32,
    /// LUTs in the cone of each output, in `order`.
    pub cone: Vec<usize>,
    /// Primary inputs in the cone of each output.
    pub support: Vec<usize>,
    /// How many outputs reach each LUT.
    pub reach: Vec<u32>,
}

/// The output positions in the order of their names: by base name, then by index.
fn natural_order(names: &[String]) -> Vec<usize> {
    let key = |s: &str| -> (String, u64) {
        if let Some(inner) = s.strip_suffix(']')
            && let Some(open) = inner.rfind('[')
            && let Ok(bit) = inner[open + 1..].parse::<u64>()
        {
            return (inner[..open].to_owned(), bit);
        }
        (s.to_owned(), 0)
    };
    let mut o: Vec<usize> = (0..names.len()).collect();
    o.sort_by_key(|&i| key(&names[i]));
    o
}

/// The LUTs below `root` (in `out`, as a list) and the inputs it reads, with a stamp table.
fn cone_of(
    g: &Graph,
    root: Src,
    stamp: u32,
    seen: &mut [u32],
    pi_seen: &mut [u32],
    out: &mut Vec<u32>,
) -> usize {
    out.clear();
    let mut pis = 0usize;
    let mut stack = Vec::new();
    let mut push = |s: Src, stack: &mut Vec<u32>, pis: &mut usize| match s {
        Src::Lut(l) => {
            if seen[l as usize] != stamp {
                seen[l as usize] = stamp;
                stack.push(l);
            }
        }
        Src::Pi(p) => {
            if pi_seen[p as usize] != stamp {
                pi_seen[p as usize] = stamp;
                *pis += 1;
            }
        }
        Src::Const => {}
    };
    push(root, &mut stack, &mut pis);
    while let Some(l) = stack.pop() {
        out.push(l);
        for &s in &g.fanin[l as usize] {
            push(s, &mut stack, &mut pis);
        }
    }
    pis
}

pub(crate) fn analyse(g: &Graph, order: &[usize]) -> Stats {
    let n = g.fanin.len();
    let mut level = vec![0u32; n];
    for (i, f) in g.fanin.iter().enumerate() {
        level[i] = 1 + f
            .iter()
            .map(|s| {
                if let Src::Lut(l) = s {
                    level[*l as usize]
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
    }
    let levels = g
        .outputs
        .iter()
        .map(|s| {
            if let Src::Lut(l) = s {
                level[*l as usize]
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0);
    let mut seen = vec![0u32; n];
    let mut pi_seen = vec![0u32; g.pis];
    let mut reach = vec![0u32; n];
    let (mut cone, mut support) = (Vec::new(), Vec::new());
    let mut buf = Vec::new();
    for (k, &o) in order.iter().enumerate() {
        let stamp = u32::try_from(k).unwrap_or(u32::MAX - 1) + 1;
        let pis = cone_of(g, g.outputs[o], stamp, &mut seen, &mut pi_seen, &mut buf);
        cone.push(buf.len());
        support.push(pis);
        for &l in &buf {
            reach[l as usize] += 1;
        }
    }
    Stats {
        luts: n,
        levels,
        cone,
        support,
        reach,
    }
}

fn mmm(v: &[usize]) -> String {
    if v.is_empty() {
        return "-".to_owned();
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    format!("{}/{}/{}", s[0], s[s.len() / 2], s[s.len() - 1])
}

fn buckets(reach: &[u32]) -> Vec<(String, usize)> {
    const EDGES: [(u32, u32, &str); 9] = [
        (1, 1, "1"),
        (2, 2, "2"),
        (3, 4, "3-4"),
        (5, 8, "5-8"),
        (9, 16, "9-16"),
        (17, 32, "17-32"),
        (33, 64, "33-64"),
        (65, 128, "65-128"),
        (129, u32::MAX, "129+"),
    ];
    let mut out: Vec<(String, usize)> = EDGES
        .iter()
        .map(|&(lo, hi, name)| {
            (
                name.to_owned(),
                reach.iter().filter(|&&r| r >= lo && r <= hi).count(),
            )
        })
        .collect();
    out.insert(
        0,
        ("0".to_owned(), reach.iter().filter(|&&r| r == 0).count()),
    );
    out.retain(|(_, c)| *c > 0);
    out
}

fn row(label: &str, s: &Stats) -> String {
    let shared = s.reach.iter().filter(|&&r| r >= 2).count();
    let sum: usize = s.cone.iter().sum();
    #[allow(clippy::cast_precision_loss, reason = "a printed ratio")]
    let dup = if s.luts == 0 {
        0.0
    } else {
        sum as f64 / s.luts as f64
    };
    format!(
        "{label:<44} {:>6} {:>5} {:>17} {:>13} {:>7} {:>7.2}\n",
        s.luts,
        s.levels,
        mmm(&s.cone),
        mmm(&s.support),
        shared,
        dup
    )
}

// ---------------------------------------------------------------------------------------
// The equivalence check

/// The AIG of the Bit IR of a module with the symbols of its ports.
fn aig_of_ir(ir: &BitIr, m: BModuleId) -> Result<Aig> {
    sc_bit::aiger::module_to_aig(ir, m).map_err(|d| anyhow::anyhow!("{}", d.message))
}

fn names_of(a: &Aig, kind: SymKind, n: usize) -> Vec<String> {
    (0..n)
        .map(|k| {
            a.symbols
                .iter()
                .find(|s| s.kind == kind && s.pos as usize == k)
                .map_or_else(|| format!("#{k}"), |s| s.name.clone())
        })
        .collect()
}

/// The name of a port bit of the Bit IR as the BLIF writes it: the Bit IR names a bit
/// `<port>[<bit>]` and keeps the backslashes of an escaped identifier (`a\[0\]`), so one bit of
/// a one-bit port `x` is `x[0]` and the port `a[0]` of the circuit is `a\[0\][0]`.
fn blif_name(sym: &str) -> String {
    sym.strip_suffix("[0]").unwrap_or(sym).replace('\\', "")
}

/// `b` with its inputs and outputs in the order of `r`, paired by name or by position.
pub(crate) fn align(b: &Aig, r: &Aig) -> Result<(Aig, &'static str)> {
    let bin = names_of(b, SymKind::Input, b.inputs.len());
    let bout = names_of(b, SymKind::Output, b.outputs.len());
    let rin: Vec<String> = names_of(r, SymKind::Input, r.inputs.len());
    let rout: Vec<String> = names_of(r, SymKind::Output, r.outputs.len());
    let pair = |want: &[String], have: &[String], what: &str| -> Result<Vec<usize>> {
        let at: HashMap<&str, usize> = have
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        if want.len() != have.len() {
            bail!(
                "{what}: the circuit has {}, the published netlist {}",
                want.len(),
                have.len()
            );
        }
        want.iter()
            .map(|w| {
                at.get(w.as_str())
                    .copied()
                    .or_else(|| at.get(blif_name(w).as_str()).copied())
                    .with_context(|| {
                        format!("{what} `{w}` of the circuit is not in the published netlist")
                    })
            })
            .collect()
    };
    // By name when every port of the circuit is in the netlist (the arbiter); else by position,
    // when the netlist has anonymous names (`pi0`, `n2`, `po00`) and as many ports. A wrong
    // pairing is a difference of the check, so the choice is checked by what follows.
    let (in_perm, out_perm, how) = match (pair(&rin, &bin, "input"), pair(&rout, &bout, "output")) {
        (Ok(i), Ok(o)) => (i, o, "by name"),
        (Err(e), _) | (_, Err(e)) => {
            if rin.len() != bin.len() || rout.len() != bout.len() {
                return Err(e);
            }
            (
                (0..bin.len()).collect(),
                (0..bout.len()).collect(),
                "by position",
            )
        }
    };
    // old input index -> new position
    let mut new_pos = vec![0usize; in_perm.len()];
    for (new, &old) in in_perm.iter().enumerate() {
        new_pos[old] = new;
    }
    let n_in = u32::try_from(b.inputs.len())?;
    let map = |l: u32| -> u32 {
        let v = l >> 1;
        let nv = if (1..=n_in).contains(&v) {
            u32::try_from(new_pos[(v - 1) as usize]).unwrap_or(0) + 1
        } else {
            v
        };
        nv << 1 | (l & 1)
    };
    let aligned = Aig {
        max_var: b.max_var,
        inputs: (0..b.inputs.len())
            .map(|p| (u32::try_from(p).unwrap_or(0) + 1) << 1)
            .collect(),
        outputs: out_perm.iter().map(|&o| map(b.outputs[o])).collect(),
        ands: b
            .ands
            .iter()
            .map(|a| AigAnd {
                lhs: a.lhs,
                rhs0: map(a.rhs0),
                rhs1: map(a.rhs1),
            })
            .collect(),
        symbols: r
            .symbols
            .iter()
            .filter(|s| matches!(s.kind, SymKind::Input | SymKind::Output))
            .cloned()
            .collect(),
        ..Aig::default()
    };
    Ok((aligned, how))
}

fn proved_word(p: &Proved) -> String {
    match p {
        Proved::Equal => "equal".to_owned(),
        Proved::Different(w) => format!("DIFFERENT ({w})"),
        Proved::Open(n) => format!("open ({n} outputs undecided)"),
    }
}

// ---------------------------------------------------------------------------------------
// The checkpoints of a run

/// Runs `f` on the module `top` of the Bit IR in the checkpoint of the step `step` of the run
/// folder `work`.
fn with_stage<R>(
    work: &Path,
    step: &str,
    top: &str,
    f: impl FnOnce(&BitIr, BModuleId) -> Result<R>,
) -> Result<R> {
    let run = work.join(format!("run-{step}"));
    let cp = std::fs::read_dir(run.join("checkpoints"))
        .with_context(|| format!("no checkpoint of the step {step} under {}", run.display()))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "sckpt"))
        .with_context(|| format!("no checkpoint file of the step {step}"))?;
    let scratch = tempfile::tempdir()?;
    let db = crate::footprint::open_db(&cp, scratch.path())?;
    let snap = db.snapshot();
    let ir = snap
        .design
        .ext::<BitIr>(&BIT)
        .context("the checkpoint has no Bit IR")?;
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == top)
        .with_context(|| format!("no module `{top}`"))?;
    f(ir, m)
}

/// Our size cover of a module, checked against it by simulation, as a network.
fn size_graph(ir: &BitIr, m: BModuleId) -> Result<Graph> {
    let cover = lut_cover(ir, m, LutMode::Size, &LutOpts::default())
        .map_err(|d| anyhow::anyhow!("lut cover: {}", d.message))?;
    lut_check(ir, m, &cover, 16, SEED).map_err(|e| anyhow::anyhow!("lut cover: {e}"))?;
    Ok(graph_of_cover(&cover))
}

// ---------------------------------------------------------------------------------------
// The Verilog of a netlist

/// The Verilog of the model as the module `top`: one `assign` per `.names` over the sum of
/// its rows, ports with their escaped BLIF names as in the original files of the suite.
pub(crate) fn to_verilog(m: &Model, top: &str) -> Result<String> {
    let mut is_port = vec![false; m.signals.len()];
    for &s in m.inputs.iter().chain(&m.outputs) {
        is_port[s as usize] = true;
    }
    let id = |s: u32| -> String {
        if is_port[s as usize] {
            format!("\\{} ", m.signals[s as usize])
        } else {
            format!("s{s}")
        }
    };
    for s in &m.signals {
        if s.chars().any(char::is_whitespace) {
            bail!("the name `{s}` has white space");
        }
    }
    let mut v = String::new();
    let ports: Vec<String> = m.inputs.iter().chain(&m.outputs).map(|&s| id(s)).collect();
    let _ = writeln!(v, "module {top} (\n    {} );", ports.join(",\n    "));
    for &s in &m.inputs {
        let _ = writeln!(v, "  input {};", id(s));
    }
    for &s in &m.outputs {
        let _ = writeln!(v, "  output {};", id(s));
    }
    for n in &m.nodes {
        if !is_port[n.out as usize] {
            let _ = writeln!(v, "  wire {};", id(n.out));
        }
    }
    for n in &m.nodes {
        let mut terms = Vec::new();
        for r in 0..n.rows {
            let lits: Vec<String> = n
                .row(r)
                .iter()
                .enumerate()
                .filter(|(_, e)| **e != 2)
                .map(|(k, e)| {
                    let x = id(n.ins[k]);
                    if *e == 1 { x } else { format!("~{x}") }
                })
                .collect();
            terms.push(if lits.is_empty() {
                "1'b1".to_owned()
            } else {
                format!("({})", lits.join(" & "))
            });
        }
        let sum = if terms.is_empty() {
            "1'b0".to_owned()
        } else {
            terms.join(" | ")
        };
        let rhs = if n.off_set { format!("~({sum})") } else { sum };
        let _ = writeln!(v, "  assign {} = {rhs};", id(n.out));
    }
    v.push_str("endmodule\n");
    Ok(v)
}

// ---------------------------------------------------------------------------------------
// The arbiter

/// One LUT as text: index, level, truth table and inputs.
fn describe(g: &Graph, level: &[u32], l: usize) -> String {
    let ins: Vec<String> = g.fanin[l]
        .iter()
        .map(|s| match s {
            Src::Lut(x) => format!("L{x}"),
            Src::Pi(p) => g.pi_names[*p as usize].clone(),
            Src::Const => "0".to_owned(),
        })
        .collect();
    let tt = g.tt[l].map_or_else(|| "-".to_owned(), |t| format!("{t:#x}"));
    format!("L{l} level {} tt {tt} <{}>", level[l], ins.join(" "))
}

/// The structure that consecutive grants share, from the cones of the outputs named
/// `<prefix>[<k>]`.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one table of the outputs and its sets"
)]
pub(crate) fn chain(g: &Graph, s: &Stats, order: &[usize], prefix: &str) -> String {
    let mut out = String::new();
    let key = |name: &str| -> Option<usize> {
        name.strip_prefix(prefix)?
            .strip_prefix('[')?
            .strip_suffix(']')?
            .parse()
            .ok()
    };
    // The outputs of the family, by index; each as its position in `order`.
    let mut fam: BTreeMap<usize, usize> = BTreeMap::new();
    for (k, &o) in order.iter().enumerate() {
        if let Some(i) = g.out_names.get(o).and_then(|n| key(n)) {
            fam.insert(i, k);
        }
    }
    if fam.len() < 2 {
        return out;
    }
    let n = g.fanin.len();
    let words = n.div_ceil(64);
    let mut seen = vec![0u32; n];
    let mut pi_seen = vec![0u32; g.pis];
    let mut sets: Vec<(usize, Vec<u64>, Vec<u32>)> = Vec::new();
    let mut buf = Vec::new();
    for (stamp, (&i, &k)) in (1u32..).zip(fam.iter()) {
        let o = order[k];
        let _ = cone_of(g, g.outputs[o], stamp, &mut seen, &mut pi_seen, &mut buf);
        let mut bits = vec![0u64; words];
        for &l in &buf {
            bits[l as usize / 64] |= 1 << (l % 64);
        }
        let pis: Vec<u32> = (0..g.pis)
            .filter(|&p| pi_seen[p] == stamp)
            .map(|p| u32::try_from(p).unwrap_or(0))
            .collect();
        sets.push((i, bits, pis));
    }
    let _ = writeln!(
        out,
        "  family `{prefix}[k]`: {} outputs, k = {} to {}",
        sets.len(),
        sets[0].0,
        sets[sets.len() - 1].0
    );
    let _ = writeln!(
        out,
        "  {:>4} {:>6} {:>7} {:>6} {:>6}  (LUTs new and lost against the previous output follow)",
        "k", "cone", "shared", "new", "lost"
    );
    let count = |b: &[u64]| -> usize { b.iter().map(|w| w.count_ones() as usize).sum() };
    let mut level = vec![0u32; n];
    for (i, f) in g.fanin.iter().enumerate() {
        level[i] = 1 + f
            .iter()
            .map(|s| {
                if let Src::Lut(x) = s {
                    level[*x as usize]
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
    }
    let (mut sum_new, mut sum_shared, mut steps) = (0usize, 0usize, 0usize);
    let shown = [0usize, 1, 2, 3, 4, 5, 8, 16, 32, 64, 100, 126, 127];
    for w in 1..sets.len() {
        let (i, cur, _) = &sets[w];
        let (_, prev, _) = &sets[w - 1];
        let both: usize = cur
            .iter()
            .zip(prev)
            .map(|(a, b)| (a & b).count_ones() as usize)
            .sum();
        let new = count(cur) - both;
        let lost = count(prev) - both;
        sum_new += new;
        sum_shared += both;
        steps += 1;
        if shown.contains(i) {
            let _ = writeln!(
                out,
                "  {i:>4} {:>6} {both:>7} {new:>6} {lost:>6}",
                count(cur)
            );
            for (tag, a, b) in [("new ", cur, prev), ("lost", prev, cur)] {
                for l in 0..n {
                    if a[l / 64] >> (l % 64) & 1 == 1 && b[l / 64] >> (l % 64) & 1 == 0 {
                        let _ = writeln!(out, "         {tag} {}", describe(g, &level, l));
                    }
                }
            }
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a printed mean")]
    let (mn, ms) = (
        sum_new as f64 / steps as f64,
        sum_shared as f64 / steps as f64,
    );
    let _ = writeln!(
        out,
        "  over {steps} steps: {mn:.2} LUTs new and {ms:.2} shared with the previous output on average"
    );
    // The reach sets of the shared LUTs, by their position in the family.
    let fam_pos: Vec<usize> = fam.keys().copied().collect();
    let mut interval = 0usize;
    let (mut prefix_n, mut suffix_n, mut shared) = (0usize, 0usize, 0usize);
    let mut spine: Vec<(u32, usize, usize, usize)> = Vec::new();
    for l in 0..n {
        let members: Vec<usize> = (0..sets.len())
            .filter(|&w| sets[w].1[l / 64] >> (l % 64) & 1 == 1)
            .collect();
        if members.len() < 2 {
            continue;
        }
        shared += 1;
        let (a, b) = (members[0], members[members.len() - 1]);
        if b - a + 1 == members.len() {
            interval += 1;
        }
        if a == 0 && b - a + 1 == members.len() {
            prefix_n += 1;
        }
        if b == sets.len() - 1 && b - a + 1 == members.len() {
            suffix_n += 1;
        }
        spine.push((
            u32::try_from(l).unwrap_or(0),
            members.len(),
            fam_pos[a],
            fam_pos[b],
        ));
    }
    let _ = writeln!(
        out,
        "  {shared} LUTs are reached by two outputs or more; for {interval} of them the outputs form a run of consecutive k ({prefix_n} start at the lowest k, {suffix_n} end at the highest)"
    );
    spine.sort_by_key(|&(l, reach, ..)| (std::cmp::Reverse(reach), l));
    let _ = writeln!(
        out,
        "  the widest shared LUTs (index, outputs reaching it, first and last k, level, function over its inputs):"
    );
    for &(l, reach, a, b) in spine.iter().take(8) {
        let _ = writeln!(
            out,
            "    reached by {reach}, k {a}..{b}: {}",
            describe(g, &level, l as usize)
        );
    }
    let _ = s;
    out
}

// ---------------------------------------------------------------------------------------
// The circuit

/// The inputs of the report of one circuit.
pub(crate) struct Inputs<'a> {
    pub id: &'a str,
    pub top: &'a str,
    /// The run folder of the original circuit, before its cleanup.
    pub work: &'a Path,
    /// The run folder of the flow on the published netlist, before its cleanup, or why there
    /// is none.
    pub flow: Result<&'a Path, String>,
}

/// The report of one circuit. Read the published netlist, check it, and measure the networks.
///
/// # Errors
/// A missing netlist or checkpoint, a reader error, a cover that fails its check.
#[allow(clippy::too_many_lines, reason = "one report of six networks")]
pub(crate) fn report(i: &Inputs<'_>) -> Result<String> {
    let path = best_file(i.id)?;
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    let (blif, notes) = sc_blif::read(&bytes, name)
        .map_err(|ds| anyhow::anyhow!("{name}: {} {}", ds[0].code().as_str(), ds[0].message))?;
    let model = blif.model;
    let mut out = String::new();
    let _ = writeln!(out, "\nBest netlist of {} ({name})", i.id);
    let mut folded: BTreeMap<String, u64> = BTreeMap::new();
    for n in &notes {
        *folded.entry(n.message.clone()).or_insert(0) += 1;
    }
    for (m, c) in folded {
        let _ = writeln!(
            out,
            "  note: {m}{}",
            if c > 1 {
                format!(" (x{c})")
            } else {
                String::new()
            }
        );
    }
    let nets = model.nodes.len();
    let g = graph_of_model(&model)?;
    // 1. The check against the original.
    let blif_aig = sc_blif::to_aig(&model).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let (orig_aig, orig_graph, sweep_graph) = (
        with_stage(i.work, "lower", i.top, aig_of_ir)?,
        with_stage(i.work, "opt", i.top, size_graph)?,
        with_stage(i.work, "sweep", i.top, size_graph)?,
    );
    let verdict =
        align(&blif_aig, &orig_aig).and_then(|(a, how)| Ok((prove_sc(&orig_aig, &a)?, how)));
    let _ = writeln!(
        out,
        "  {} .names nodes, {} inputs, {} outputs, AIG of the netlist {} ANDs; check against the circuit after the stage `lower` \
         (256 random patterns, then the SAT sweep of sc-check, 1000 conflicts a pair): {}",
        nets,
        model.inputs.len(),
        model.outputs.len(),
        blif_aig.ands.len(),
        match &verdict {
            Ok((p, how)) => format!("{} (ports paired {how})", proved_word(p)),
            Err(e) => format!("not checked: {e:#}"),
        }
    );
    // 4. Our cover of the published netlist, direct.
    let direct = {
        let mut ir = BitIr::new();
        let (m, _) = aig_to_module(&blif_aig, &mut ir, "top")
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        size_graph(&ir, m)?
    };
    let flow = match &i.flow {
        Ok(w) => Some((
            with_stage(w, "sweep", i.top, size_graph),
            with_stage(w, "opt", i.top, size_graph),
        )),
        Err(_) => None,
    };
    // The table.
    let _ = writeln!(
        out,
        "{:<44} {:>6} {:>5} {:>17} {:>13} {:>7} {:>7}",
        "network", "LUTs", "lev", "cone min/med/max", "supp min/med/max", "shared", "sumcone/LUT"
    );
    let ord_blif = natural_order(&g.out_names);
    let st_blif = analyse(&g, &ord_blif);
    let ident = |g: &Graph| -> Vec<usize> { (0..g.outputs.len()).collect() };
    let _ = write!(out, "{}", row("published best size", &st_blif));
    let mut rows: Vec<(&str, Result<Graph>)> = vec![
        ("ours, original, before logic_opt", Ok(sweep_graph)),
        ("ours, original, after logic_opt", Ok(orig_graph)),
        ("ours, published netlist as AIG, direct", Ok(direct)),
    ];
    if let Some((a, b)) = flow {
        rows.push(("flow on published netlist, before logic_opt", a));
        rows.push(("flow on published netlist, after logic_opt", b));
    }
    let mut stats_of: Vec<(&str, Stats)> = Vec::new();
    for (label, g2) in rows {
        match g2 {
            Ok(g2) => {
                let st = analyse(&g2, &ident(&g2));
                let _ = write!(out, "{}", row(label, &st));
                stats_of.push((label, st));
            }
            Err(e) => {
                let _ = writeln!(out, "{label:<44} failed: {e:#}");
            }
        }
    }
    if let Err(why) = &i.flow {
        let _ = writeln!(out, "  flow on published netlist: not run: {why}");
    }
    // The sharing histograms.
    let mut hist = |label: &str, s: &Stats| {
        let h: Vec<String> = buckets(&s.reach)
            .iter()
            .map(|(b, c)| format!("{b}:{c}"))
            .collect();
        let _ = writeln!(out, "  outputs reaching a LUT, {label}: {}", h.join("  "));
    };
    hist("published", &st_blif);
    for (label, s) in &stats_of {
        if label.starts_with("ours, original, after") || label.contains("after logic_opt") {
            hist(label, s);
        }
    }
    // The arbiter chain.
    let c = chain(&g, &st_blif, &ord_blif, "grant");
    if !c.is_empty() {
        let _ = writeln!(
            out,
            "Shared structure of the published netlist, grants:\n{c}"
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(t: &str) -> Model {
        sc_blif::read(t.as_bytes(), "t").unwrap().0.model
    }

    #[test]
    fn wires_and_inverters_are_not_luts_and_the_levels_count_luts() {
        let m = model(
            ".inputs a b c\n.outputs x y\n.names a b t\n11 1\n.names t u\n0 1\n.names u c x\n11 1\n\
             .names t y\n1 1\n",
        );
        let g = graph_of_model(&m).unwrap();
        assert_eq!(g.fanin.len(), 2);
        let s = analyse(&g, &natural_order(&g.out_names));
        assert_eq!((s.luts, s.levels), (2, 2));
        // y is the wire to LUT 0: its cone is one LUT; x reads both.
        assert_eq!(s.cone, [2, 1]);
        assert_eq!(s.reach, [2, 1]);
    }

    #[test]
    fn verilog_of_a_model_has_one_assign_per_node_and_escaped_ports() {
        let m = model(
            ".inputs a[0] b\n.outputs y[0]\n.names a[0] b n\n1- 1\n-0 1\n.names n y[0]\n0 0\n",
        );
        let v = to_verilog(&m, "top").unwrap();
        assert!(v.contains("input \\a[0] ;"), "{v}");
        assert!(v.contains("wire s3;"), "{v}");
        assert!(v.contains("assign \\y[0]  = ~((~s3))"), "{v}");
        assert!(v.contains("(\\a[0] ) | (~\\b )"), "{v}");
        assert_eq!(v.matches("assign").count(), 2);
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "the AIGs and inputs of a small test"
    )]
    fn align_orders_the_ports_of_the_netlist_like_the_circuit() {
        // y = a & ~b over the inputs in the order (b, a) in the netlist, (a, b) in the circuit.
        let m = model(".inputs b a\n.outputs y\n.names a b y\n10 1\n");
        let b = sc_blif::to_aig(&m).unwrap();
        let r = sc_blif::to_aig(&model(".inputs a b\n.outputs y\n.names a b y\n10 1\n")).unwrap();
        let (a, how) = align(&b, &r).unwrap();
        assert_eq!(how, "by name");
        let eval = |g: &Aig, ins: [bool; 2]| -> bool {
            let mut v = vec![false; g.max_var as usize + 1];
            for (k, &l) in g.inputs.iter().enumerate() {
                v[(l >> 1) as usize] = ins[k];
            }
            let get = |v: &[bool], l: u32| v[(l >> 1) as usize] ^ (l & 1 == 1);
            for x in &g.ands {
                v[(x.lhs >> 1) as usize] = get(&v, x.rhs0) && get(&v, x.rhs1);
            }
            get(&v, g.outputs[0])
        };
        for (x, y) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(eval(&a, [x, y]), eval(&r, [x, y]), "{x} {y}");
            assert_eq!(eval(&a, [x, y]), x && !y);
        }
        // The names of the Bit IR: a one-bit port gets `[0]`, an escaped name keeps its
        // backslashes.
        assert_eq!(blif_name("anyGrant[0]"), "anyGrant");
        assert_eq!(blif_name("priority\\[5\\][0]"), "priority[5]");
        assert_eq!(blif_name("bus[3]"), "bus[3]");
        // A name the circuit lacks is an error that names it.
        let lacks =
            sc_blif::to_aig(&model(".inputs a z\n.outputs y\n.names a z y\n10 1\n")).unwrap();
        let (_, how) = align(&lacks, &r).unwrap();
        assert_eq!(how, "by position");
        // Another number of ports is an error that names the side.
        let wider =
            sc_blif::to_aig(&model(".inputs a b c\n.outputs y\n.names a b c y\n111 1\n")).unwrap();
        let e = align(&wider, &r).unwrap_err().to_string();
        assert!(
            e.contains("input: the circuit has 2, the published netlist 3"),
            "{e}"
        );
    }

    #[test]
    fn natural_order_sorts_by_index_not_by_text() {
        let names: Vec<String> = ["g[10]", "g[2]", "a", "g[1]"].map(str::to_owned).to_vec();
        let o = natural_order(&names);
        let sorted: Vec<&str> = o.iter().map(|&i| names[i].as_str()).collect();
        assert_eq!(sorted, ["a", "g[1]", "g[2]", "g[10]"]);
    }

    #[test]
    fn the_chain_of_a_prefix_or_is_seen() {
        // g[k] = r[0] | ... | r[k] built as a chain: each output adds one LUT to the previous.
        let m = model(
            ".inputs r[0] r[1] r[2] r[3]\n.outputs g[0] g[1] g[2] g[3]\n\
             .names r[0] r[1] p1\n1- 1\n-1 1\n.names p1 r[2] p2\n1- 1\n-1 1\n.names p2 r[3] p3\n1- 1\n-1 1\n\
             .names r[0] g[0]\n1 1\n.names p1 g[1]\n1 1\n.names p2 g[2]\n1 1\n.names p3 g[3]\n1 1\n",
        );
        let g = graph_of_model(&m).unwrap();
        let o = natural_order(&g.out_names);
        let s = analyse(&g, &o);
        assert_eq!(s.cone, [0, 1, 2, 3]);
        let text = chain(&g, &s, &o, "g");
        assert!(
            text.contains("2 LUTs are reached by two outputs or more"),
            "{text}"
        );
        assert!(text.contains("1.00 LUTs new"), "{text}");
        assert!(
            text.contains("(0 start at the lowest k, 2 end at the highest)"),
            "{text}"
        );
    }
}
