//! `cargo xtask sweep-probe <dir> --limits a,b,c`: solves the pairs that the sweeps of an
//! induction left open again, at other conflict limits.
//!
//! The folder is the one of `equiv.sweep_log` (`sweep-<loop>-<round>[-reset].bin`). For each
//! dump, in the order of the names, each pair whose real call ran out of conflicts is solved on
//! the final swept graph in a solver of its own at each limit (`sc_equiv_search::induct::probe`),
//! so the answer is exact for the merges the real sweep made but does not carry the learned
//! clauses of the calls before it. The rows go to `probe.tsv` in the folder, in the order of the
//! dumps, pairs and limits (the same at any thread count), and a summary per limit is printed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_equiv_search::induct::{
    LEAVES_HEADER, PROBE_HEADER, ProbeRow, SupportRow, cone_latches, export_pairs, pair_leaves,
    parse_dump, probe, probe_lits, support_rows,
};

/// `cargo xtask sweep-probe` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// The folder of `equiv.sweep_log`.
    dir: PathBuf,
    /// The conflict limits to solve each open pair at, comma separated.
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "N",
        required_unless_present_any = ["export", "leaves", "support", "consts"]
    )]
    limits: Vec<u64>,
    /// Instead of solving, write each pair of `--pairs` as `<node>-<head>.aag` (a miter) and
    /// `<node>-<head>.txt` (the shape of its cones) in this folder.
    #[arg(long, value_name = "DIR", requires = "pairs")]
    export: Option<PathBuf>,
    /// The pairs to export: a tab separated file, header `node\thead`, one pair a line.
    #[arg(long, value_name = "FILE")]
    pairs: Option<PathBuf>,
    /// Instead of solving, write the leaf set of every open pair of every dump to this TSV
    /// (`file`, `node`, `head`, `leaves`, `inputs`, `latches` as runs of latch indices).
    #[arg(long, value_name = "FILE", conflicts_with = "export")]
    leaves: Option<PathBuf>,
    /// Instead of solving, write the closed nodes of every dump to this TSV: the nodes whose
    /// cone reads only latches of the words of `--words` (`latches.tsv` of the folder names
    /// them), with their words, cone, the calls of `sweep-calls.tsv` that name them and a
    /// signature of random simulation. Next to it, `<FILE>.equal.tsv` lists the nodes with the
    /// same latches and signature (same function when the solver agrees) with the outcome of a
    /// fresh solver at each of `--limits` (none: not solved) and whether the real run asked
    /// the pair.
    #[arg(long, value_name = "FILE", requires = "words")]
    support: Option<PathBuf>,
    /// The latch names (a regular expression, unanchored, on the names of `latches.tsv`) that
    /// are the words of `--support`; a word is a name without its last index.
    #[arg(long, value_name = "REGEX")]
    words: Option<String>,
    /// `--support`: list nodes that read inputs too (the inputs count as leaves).
    #[arg(long)]
    inputs: bool,
    /// `--support`: the most words a node may read to be listed.
    #[arg(long, default_value_t = 3)]
    max_words: usize,
    /// `--support`: the fewest AND nodes a listed cone has.
    #[arg(long, default_value_t = 20)]
    min_ands: u32,
    /// Instead of solving, count the exhausted calls against the constant of `sweep-calls.tsv`
    /// by the registers (names without any index) their node reads, and write the counts to this
    /// TSV.
    #[arg(long, value_name = "FILE")]
    consts: Option<PathBuf>,
    /// The threads; 0 is the available parallelism.
    #[arg(long, default_value_t = 0)]
    threads: usize,
}

/// What a limit gave over all the pairs.
#[derive(Default)]
struct Sum {
    pairs: u64,
    unsat: u64,
    sat: u64,
    exhausted: u64,
    stopped: u64,
    conflicts: u64,
}

/// The summary of the rows by limit, one line each, in the order of the limits.
fn summary(rows: &[(String, ProbeRow)], limits: &[u64]) -> String {
    let mut by: BTreeMap<u64, Sum> = limits.iter().map(|&l| (l, Sum::default())).collect();
    for (_, r) in rows {
        let s = by.entry(r.limit).or_default();
        s.pairs += 1;
        s.conflicts += r.conflicts;
        match r.outcome {
            "unsat" => s.unsat += 1,
            "sat" => s.sat += 1,
            "exhausted" => s.exhausted += 1,
            _ => s.stopped += 1,
        }
    }
    let mut out = String::new();
    for l in limits {
        let Some(s) = by.get(l) else { continue };
        let _ = writeln!(
            out,
            "limit {l}: {} pairs, {} unsat, {} sat, {} exhausted, {} stopped, {} conflicts",
            s.pairs, s.unsat, s.sat, s.exhausted, s.stopped, s.conflicts
        );
    }
    out
}

/// Reads a pairs file: a header line `node\thead`, then `node\thead` lines.
fn read_pairs(text: &str) -> Result<Vec<(u32, u32)>> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("node\thead") {
        bail!("the pairs file must start with the header `node<TAB>head`");
    }
    let mut out = Vec::new();
    for (i, l) in lines.enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let mut f = l.split('\t');
        let (Some(n), Some(h)) = (f.next(), f.next()) else {
            bail!("pairs line {}: need `node<TAB>head`", i + 2);
        };
        let n = n
            .trim()
            .parse()
            .with_context(|| format!("pairs line {}", i + 2))?;
        let h = h
            .trim()
            .parse()
            .with_context(|| format!("pairs line {}", i + 2))?;
        out.push((n, h));
    }
    Ok(out)
}

/// Writes the miters and reports of the listed pairs, each found in the first dump (in the
/// order of the names) that holds it.
fn export(o: &Options, out: &std::path::Path) -> Result<()> {
    let list = o.pairs.as_ref().context("--export needs --pairs")?;
    let wanted = read_pairs(
        &std::fs::read_to_string(list).with_context(|| format!("reading {}", list.display()))?,
    )?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let mut left: Vec<(u32, u32)> = wanted;
    for f in &files {
        let bytes = std::fs::read(f).with_context(|| format!("reading {}", f.display()))?;
        let dump =
            parse_dump(&bytes).with_context(|| format!("{} is not a sweep dump", f.display()))?;
        let got = sc_kernel::run_at(o.threads, || export_pairs(&dump, &left))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        let mut rest = Vec::new();
        for (w, g) in left.iter().zip(got) {
            let Some(g) = g else {
                rest.push(*w);
                continue;
            };
            let base = out.join(format!("{}-{}", g.node, g.head));
            std::fs::write(base.with_extension("aag"), g.aag)
                .with_context(|| format!("writing {}", base.display()))?;
            std::fs::write(base.with_extension("txt"), g.report)
                .with_context(|| format!("writing {}", base.display()))?;
        }
        left = rest;
    }
    if !left.is_empty() {
        bail!("pairs not in any dump of {}: {left:?}", o.dir.display());
    }
    Ok(())
}

/// `latches.tsv`: latch index to name.
fn read_latches(dir: &std::path::Path) -> Result<BTreeMap<u32, String>> {
    let p = dir.join("latches.tsv");
    let text = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let mut out = BTreeMap::new();
    for (i, l) in text.lines().enumerate().skip(1) {
        let mut f = l.split('\t');
        let (Some(k), Some(_side), Some(name)) = (f.next(), f.next(), f.next()) else {
            bail!(
                "{}: line {}: need `latch<TAB>side<TAB>name`",
                p.display(),
                i + 1
            );
        };
        out.insert(
            k.parse()
                .with_context(|| format!("{} line {}", p.display(), i + 1))?,
            name.to_owned(),
        );
    }
    Ok(out)
}

/// One row of `sweep-calls.tsv`, the columns the diagnosis reads.
struct Call {
    loop_no: u32,
    round: u32,
    reset: bool,
    outcome: String,
    sides: String,
}

fn read_calls(dir: &std::path::Path) -> Result<Vec<Call>> {
    let p = dir.join("sweep-calls.tsv");
    let text = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate().skip(1) {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() < 12 {
            bail!("{}: line {}: too few columns", p.display(), i + 1);
        }
        let n = |k: usize| -> Result<u64> {
            f[k].parse()
                .with_context(|| format!("{} line {}", p.display(), i + 1))
        };
        out.push(Call {
            loop_no: u32::try_from(n(0)?)?,
            round: u32::try_from(n(1)?)?,
            reset: n(2)? != 0,
            outcome: f[6].to_owned(),
            sides: f[11].to_owned(),
        });
    }
    Ok(out)
}

/// The name without its last `[..]`.
fn strip_last(name: &str) -> &str {
    match (name.ends_with(']'), name.rfind('[')) {
        (true, Some(i)) => &name[..i],
        _ => name,
    }
}

/// The name without any trailing `[..]`.
fn strip_all(name: &str) -> &str {
    let mut n = name;
    while n.ends_with(']') {
        match n.rfind('[') {
            Some(i) => n = &n[..i],
            None => break,
        }
    }
    n
}

fn dump_files(dir: &std::path::Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no sweep-*.bin in {}", dir.display());
    }
    Ok(files)
}

/// The exhausted pairs of a dump by the nodes they name (`x` and `y` of the pair).
fn exhausted_by_node(dump: &sc_equiv_search::induct::Dump) -> BTreeMap<u32, Vec<usize>> {
    let mut m: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, p) in dump.pairs.iter().enumerate() {
        m.entry(p.x >> 1).or_default().push(i);
        if p.y >> 1 != p.x >> 1 {
            m.entry(p.y >> 1).or_default().push(i);
        }
    }
    m
}

/// The closed nodes of the words, and the pairs of them that are the same function.
///
/// The `node` and `head` of a call row are nodes of the region graph before the sweep, the dump
/// holds the swept graph, so a node of the dump is tied to the calls only through its exhausted
/// pairs (their literals `x`, `y` are in the swept graph). A pair of equal nodes of the swept
/// graph that the sweep did ask can only have run out of conflicts (a proof would have merged
/// them), so it is listed with the exhausted pairs or it was not asked.
/// The nodes that share latches, inputs and signature.
type SigKey = (Vec<u32>, Vec<u32>, [u64; sc_equiv_search::induct::SIM]);

/// The words of the registers whose names match `--words` (numbered in name order) and the word
/// of each of their latches.
fn word_tables(o: &Options) -> Result<(Vec<String>, BTreeMap<u32, u32>)> {
    let re = regex::Regex::new(o.words.as_deref().context("--support needs --words")?)
        .context("--words")?;
    let names = read_latches(&o.dir)?;
    // The words: the names that match, without their last index, numbered in name order.
    let mut word_names: Vec<String> = names
        .values()
        .filter(|n| re.is_match(n))
        .map(|n| strip_last(n).to_owned())
        .collect();
    word_names.sort();
    word_names.dedup();
    let word_of: BTreeMap<&str, u32> = word_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    let latch_word: BTreeMap<u32, u32> = names
        .iter()
        .filter(|(_, n)| re.is_match(n))
        .filter_map(|(k, n)| word_of.get(strip_last(n)).map(|w| (*k, *w)))
        .collect();
    Ok((word_names, latch_word))
}

/// One dump file with its exhausted pairs and the names of the words, for the rows of the
/// support report.
struct FileView<'a> {
    name: &'a str,
    dump: &'a sc_equiv_search::induct::Dump,
    exh: &'a BTreeMap<u32, Vec<usize>>,
    word_names: &'a [String],
}

impl FileView<'_> {
    fn wlist(&self, r: &SupportRow) -> String {
        r.words
            .iter()
            .map(|&w| self.word_names[w as usize].as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn n_exh(&self, n: u32) -> usize {
        self.exh.get(&n).map_or(0, Vec::len)
    }

    /// `c` exhausted pairs against the constant and `o` against another node.
    fn exh_desc(&self, n: u32) -> String {
        let exh_list = self.exh.get(&n).map_or(&[][..], Vec::as_slice);
        let c = exh_list
            .iter()
            .filter(|&&i| self.dump.pairs[i].x >> 1 == 0 || self.dump.pairs[i].y >> 1 == 0)
            .count();
        format!("c{c}o{}", exh_list.len() - c)
    }

    /// The line of the node report for `r`.
    fn row_text(&self, r: &SupportRow) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:016x}{:016x}\t{}\n",
            self.name,
            r.node,
            self.wlist(r),
            r.latches.len() + r.inputs.len(),
            r.ands,
            r.depth,
            r.fanout,
            r.sig[0],
            r.sig[1],
            self.n_exh(r.node)
        )
    }

    /// The line of the pair report for the pair `(a, b)` solved at `limits` with the results
    /// `res`.
    fn equal_row(
        &self,
        a: &SupportRow,
        b: &SupportRow,
        limits: &[u64],
        res: &[(&'static str, u64)],
        equal: bool,
    ) -> String {
        let outcome = limits
            .iter()
            .zip(res)
            .map(|(l, (out, c))| format!("{l}={out}/{c}"))
            .collect::<Vec<_>>()
            .join(" ");
        let both: Vec<String> = self
            .exh
            .get(&a.node)
            .into_iter()
            .flatten()
            .map(|&i| &self.dump.pairs[i])
            .filter(|p| (p.x >> 1 == b.node) || (p.y >> 1 == b.node))
            .map(|p| format!("{}-{}:{}/{}", p.node, p.head, p.conflicts, p.limit))
            .collect();
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.name,
            self.wlist(a),
            a.node,
            b.node,
            u8::from(a.inv != b.inv),
            a.ands,
            b.ands,
            a.fanout,
            b.fanout,
            a.latches.len() + a.inputs.len(),
            if outcome.is_empty() {
                "-".into()
            } else {
                outcome
            },
            if res.is_empty() {
                "?"
            } else if equal {
                "yes"
            } else {
                "open"
            },
            if both.is_empty() {
                "no".into()
            } else {
                both.join(";")
            },
            self.exh_desc(a.node),
            self.exh_desc(b.node),
        )
    }
}

fn support(o: &Options, out: &std::path::Path) -> Result<()> {
    let (word_names, latch_word) = word_tables(o)?;
    println!(
        "words: {}, latches in them: {}",
        word_names.len(),
        latch_word.len()
    );
    let mut text =
        String::from("file\tnode\twords\tleaves\tands\tdepth\tfanout\tsig\texhausted_pairs\n");
    let mut eq = String::from(
        "file\twords\ta\tb\tinv\tands_a\tands_b\tfanout_a\tfanout_b\tleaves\tsolver\tequal\texhausted_ab\texh_a\texh_b\n",
    );
    let mut tot = (0usize, 0usize, 0usize, 0usize);
    let last = o.limits.last().copied();
    for f in dump_files(&o.dir)? {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let dump = parse_dump(&std::fs::read(&f).with_context(|| format!("reading {name}"))?)
            .with_context(|| format!("{name} is not a sweep dump"))?;
        let exh = exhausted_by_node(&dump);
        let rows = sc_kernel::run_at(o.threads, || {
            support_rows(
                &dump,
                &latch_word,
                word_names.len(),
                o.max_words,
                o.min_ands,
                o.inputs,
            )
        })
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        let view = FileView {
            name: &name,
            dump: &dump,
            exh: &exh,
            word_names: &word_names,
        };
        for r in &rows {
            text.push_str(&view.row_text(r));
        }
        // Groups: same leaves and signature. Each round compares the first of every group
        // with the others at all limits; the nodes the last limit does not prove equal to it
        // make the next group.
        let mut by_sig: BTreeMap<SigKey, Vec<&SupportRow>> = BTreeMap::new();
        for r in &rows {
            by_sig
                .entry((r.latches.clone(), r.inputs.clone(), r.sig))
                .or_default()
                .push(r);
        }
        let mut groups: Vec<Vec<&SupportRow>> =
            by_sig.into_values().filter(|g| g.len() > 1).collect();
        tot.0 += rows.len();
        tot.1 += groups.len();
        while !groups.is_empty() {
            let pairs: Vec<(&SupportRow, &SupportRow)> = groups
                .iter()
                .flat_map(|g| g[1..].iter().map(|m| (g[0], *m)))
                .collect();
            let lits: Vec<(u32, u32)> = pairs
                .iter()
                .map(|(a, b)| (a.node * 2, b.node * 2 + u32::from(a.inv != b.inv)))
                .collect();
            let solved = if o.limits.is_empty() {
                vec![Vec::new(); lits.len()]
            } else {
                sc_kernel::run_at(o.threads, || probe_lits(&dump, &lits, &o.limits))
                    .map_err(|d| anyhow::anyhow!("{}", d.message))?
            };
            let mut next: Vec<Vec<&SupportRow>> = Vec::new();
            let mut at = 0;
            for g in &groups {
                let mut rest = Vec::new();
                for m in &g[1..] {
                    let (a, b) = pairs[at];
                    let res = &solved[at];
                    at += 1;
                    tot.2 += 1;
                    let equal = res.last().is_some_and(|r| r.0 == "unsat");
                    if !equal {
                        rest.push(*m);
                    }
                    if res.last().is_some_and(|r| r.0 == "sat") {
                        continue;
                    }
                    tot.3 += usize::from(equal);
                    eq.push_str(&view.equal_row(a, b, &o.limits, res, equal));
                }
                if rest.len() > 1 {
                    next.push(rest);
                }
            }
            groups = if last.is_some() { next } else { Vec::new() };
        }
    }
    write_support(out, &text, &eq, tot)?;
    Ok(())
}

/// Writes the node report to `out` and the pair report next to it, and prints the totals
/// `(nodes, groups, pairs solved, pairs proved equal)`.
fn write_support(
    out: &std::path::Path,
    text: &str,
    eq: &str,
    tot: (usize, usize, usize, usize),
) -> Result<()> {
    std::fs::write(out, text).with_context(|| format!("writing {}", out.display()))?;
    let eqp = PathBuf::from(format!("{}.equal.tsv", out.display()));
    std::fs::write(&eqp, eq).with_context(|| format!("writing {}", eqp.display()))?;
    println!(
        "{} closed nodes, {} groups of equal signature, {} pairs solved, {} proved equal at the last limit",
        tot.0, tot.1, tot.2, tot.3
    );
    println!("rows: {} and {}", out.display(), eqp.display());
    Ok(())
}

/// The exhausted calls against the constant, by the registers their node reads.
fn consts(o: &Options, out: &std::path::Path) -> Result<()> {
    let names = read_latches(&o.dir)?;
    let calls = read_calls(&o.dir)?;
    let mut hist: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut total = 0u32;
    for f in dump_files(&o.dir)? {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let dump = parse_dump(&std::fs::read(&f).with_context(|| format!("reading {name}"))?)
            .with_context(|| format!("{name} is not a sweep dump"))?;
        // The exhausted calls against the constant: the pair is the node of the swept graph
        // against node 0 (the sweep log has the node of the region graph, not of this one).
        let nodes: Vec<u32> = dump
            .pairs
            .iter()
            .filter_map(|p| match (p.x >> 1, p.y >> 1) {
                (0, n) | (n, 0) if n != 0 => Some(n),
                _ => None,
            })
            .collect();
        let logged = calls
            .iter()
            .filter(|c| (c.loop_no, c.round, c.reset) == (dump.loop_no, dump.round, dump.reset))
            .filter(|c| c.sides == "const" && c.outcome == "exhausted")
            .count();
        println!(
            "{name}: {} exhausted pairs against the constant ({logged} exhausted const calls logged)",
            nodes.len()
        );
        let sigs = sc_kernel::run_at(o.threads, || {
            sc_kernel::try_map_costed(&nodes, |_| 1, |_, &n| Ok(cone_latches(&dump, n)))
                .unwrap_or_default()
        })
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        for ls in sigs {
            total += 1;
            let mut regs: Vec<&str> = ls
                .iter()
                .map(|k| names.get(k).map_or("?", |n| strip_all(n)))
                .collect();
            regs.sort_unstable();
            regs.dedup();
            let leafless = regs.is_empty();
            let key = if leafless {
                "(no latch)".to_owned()
            } else {
                regs.join(",")
            };
            let e = hist.entry(key).or_default();
            e.0 += 1;
            e.1 += u32::try_from(ls.len()).unwrap_or(u32::MAX);
        }
    }
    let mut v: Vec<(&String, &(u32, u32))> = hist.iter().collect();
    v.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    let mut text = String::from("nodes\tlatches_total\tregisters\n");
    for (k, (n, l)) in &v {
        let _ = writeln!(text, "{n}\t{l}\t{k}");
    }
    std::fs::write(out, text).with_context(|| format!("writing {}", out.display()))?;
    println!(
        "{total} exhausted const nodes, {} register sets, written to {}",
        v.len(),
        out.display()
    );
    for (k, (n, _)) in v.iter().take(15) {
        let k: String = k.chars().take(150).collect();
        println!("{n}\t{k}");
    }
    Ok(())
}

/// Writes the leaf sets of all the open pairs of all the dumps.
fn leaves(o: &Options, out: &std::path::Path) -> Result<()> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no sweep-*.bin in {}", o.dir.display());
    }
    let mut text = format!("file\t{LEAVES_HEADER}");
    for f in &files {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let bytes = std::fs::read(f).with_context(|| format!("reading {name}"))?;
        let dump = parse_dump(&bytes).with_context(|| format!("{name} is not a sweep dump"))?;
        let got = sc_kernel::run_at(o.threads, || pair_leaves(&dump))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        for r in got {
            text.push_str(&name);
            text.push('\t');
            text.push_str(&r.tsv_line());
        }
    }
    std::fs::write(out, text).with_context(|| format!("writing {}", out.display()))?;
    Ok(())
}

/// Runs the probe.
///
/// # Errors
///
/// A folder without dumps, a dump that does not read, or a file that cannot be written.
pub fn run(o: &Options) -> Result<()> {
    if let Some(out) = &o.export {
        return export(o, out);
    }
    if let Some(out) = &o.leaves {
        return leaves(o, out);
    }
    if let Some(out) = &o.support {
        return support(o, out);
    }
    if let Some(out) = &o.consts {
        return consts(o, out);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.dir)
        .with_context(|| format!("reading {}", o.dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "bin"))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no sweep-*.bin in {}", o.dir.display());
    }
    let mut rows: Vec<(String, ProbeRow)> = Vec::new();
    for f in &files {
        let name = f
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let bytes = std::fs::read(f).with_context(|| format!("reading {name}"))?;
        let dump = parse_dump(&bytes).with_context(|| format!("{name} is not a sweep dump"))?;
        let got = sc_kernel::run_at(o.threads, || probe(&dump, &o.limits))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        println!(
            "{name}: {} nodes, {} open pairs, limit {}",
            dump.node_count(),
            dump.pairs.len(),
            dump.limit
        );
        rows.extend(got.into_iter().map(|r| (name.clone(), r)));
    }
    let mut text = format!("file\t{PROBE_HEADER}");
    for (name, r) in &rows {
        text.push_str(name);
        text.push('\t');
        text.push_str(&r.tsv_line());
    }
    let out = o.dir.join("probe.tsv");
    std::fs::write(&out, text).with_context(|| format!("writing {}", out.display()))?;
    print!("{}", summary(&rows, &o.limits));
    println!("rows: {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(limit: u64, outcome: &'static str, conflicts: u64) -> ProbeRow {
        ProbeRow {
            pair: 0,
            node: 1,
            head: 2,
            kind: "class",
            real_conflicts: 100,
            real_limit: 100,
            limit,
            outcome,
            conflicts,
        }
    }

    #[test]
    fn the_summary_counts_each_outcome_per_limit() {
        let rows = vec![
            ("a.bin".to_owned(), row(10, "exhausted", 10)),
            ("a.bin".to_owned(), row(100, "unsat", 40)),
            ("b.bin".to_owned(), row(10, "sat", 3)),
            ("b.bin".to_owned(), row(100, "exhausted", 100)),
        ];
        assert_eq!(
            summary(&rows, &[10, 100]),
            "limit 10: 2 pairs, 0 unsat, 1 sat, 1 exhausted, 0 stopped, 13 conflicts\n\
             limit 100: 2 pairs, 1 unsat, 0 sat, 1 exhausted, 0 stopped, 140 conflicts\n"
        );
    }

    #[test]
    fn a_folder_without_dumps_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let o = Options {
            dir: d.path().to_owned(),
            limits: vec![1],
            export: None,
            pairs: None,
            leaves: None,
            support: None,
            words: None,
            max_words: 3,
            inputs: false,
            min_ands: 20,
            consts: None,
            threads: 1,
        };
        assert!(run(&o).unwrap_err().to_string().contains("no sweep-*.bin"));
    }

    #[test]
    fn a_corrupt_dump_is_an_error_not_a_panic() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("sweep-1-1.bin"), b"SCSWEEP\0 cut").unwrap();
        let o = Options {
            dir: d.path().to_owned(),
            limits: vec![1],
            export: None,
            pairs: None,
            leaves: None,
            support: None,
            words: None,
            max_words: 3,
            inputs: false,
            min_ands: 20,
            consts: None,
            threads: 1,
        };
        let e = format!("{:#}", run(&o).unwrap_err());
        assert!(e.contains("not a sweep dump"), "{e}");
    }

    #[test]
    fn a_word_is_a_name_without_its_last_index() {
        assert_eq!(strip_last("u.pmpaddr_q[3][17]"), "u.pmpaddr_q[3]");
        assert_eq!(strip_all("u.pmpaddr_q[3][17]"), "u.pmpaddr_q");
        assert_eq!(strip_last("u.x"), "u.x");
        assert_eq!(strip_all("u.x"), "u.x");
        assert_eq!(strip_all("u.x[2]y"), "u.x[2]y");
    }

    #[test]
    fn a_folder_without_latch_names_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let e = read_latches(d.path()).unwrap_err();
        assert!(format!("{e:#}").contains("latches.tsv"), "{e:#}");
        std::fs::write(d.path().join("latches.tsv"), "latch\tside\tname\n7\tgold\n").unwrap();
        assert!(
            read_latches(d.path())
                .unwrap_err()
                .to_string()
                .contains("need")
        );
        std::fs::write(
            d.path().join("latches.tsv"),
            "latch\tside\tname\n7\tgold\tr[0]\n",
        )
        .unwrap();
        assert_eq!(read_latches(d.path()).unwrap()[&7], "r[0]");
    }

    #[test]
    fn a_pairs_file_needs_its_header_and_numbers() {
        assert_eq!(
            read_pairs("node\thead\n3\t4\n\n5\t0\n").unwrap(),
            vec![(3, 4), (5, 0)]
        );
        assert!(read_pairs("3\t4\n").is_err());
        assert!(read_pairs("node\thead\nx\t4\n").is_err());
        assert!(read_pairs("node\thead\n7\n").is_err());
    }
}
