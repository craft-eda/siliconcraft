//! Differential oracles: compare our readers with the reference parsers.

use std::io::BufRead;
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sc_bookshelf::{self as bookshelf, Bookshelf, BsOrient, Fixed, NodeKind, PinDir};

use crate::cmd;

/// The ISPD 2005 benchmarks.
const BENCHMARKS: [&str; 8] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3", "bigblue4",
];

/// How many differences are printed per benchmark.
const SHOWN: usize = 10;

#[derive(Subcommand)]
pub enum Format {
    /// Compare the Bookshelf reader with the Limbo parser on the ISPD 2005 benchmarks.
    /// Needs `SC_ISPD2005` (run inside `nix develop .#bench`). Limbo stores node sizes and
    /// row fields as int, so a fractional value in a file shows as a difference.
    Bookshelf {
        /// Only this benchmark, for example `adaptec1`.
        #[arg(long)]
        bench: Option<String>,
    },
    /// Run one logic pass of ABC and mockturtle on the AIGs of `bench/reference/logic/inputs.toml`
    /// and print AND count, levels, mapped delay and area, and whether each answer is equal to
    /// its input (decided by the SAT sweep of sc-check and by ABC `&cec`). Stores nothing in the
    /// repository: the rows go to the screen and to `target/oracle/logic/`. Needs
    /// `nix develop .#ref`.
    Logic {
        /// balance, sop-balance or recipe (the stages of the first pass of the stage `logic_opt`).
        /// choices, delay-map, adders and mig-depth are refused.
        #[arg(long)]
        pass: String,
        /// An input of the list, by name; repeatable. Default: all.
        #[arg(long = "input")]
        inputs: Vec<String>,
    },
    /// Grade the native script of `craft-logic` (`RECIPE_A` and the `&fraig -x` sweep of the
    /// worker of the stage `logic_opt`) against ABC on AIG files: isomorphism, AND count, depth, wall
    /// time and peak memory of both sides, `&dc2` as the remaining gap of ABC alone, and the
    /// first command where a job diverges. Stores nothing in the repository: the rows go to the
    /// screen and to `target/oracle/logic-script/rows.tsv`. Needs `nix develop .#ref`.
    LogicScript {
        /// A folder of job files (`*.aig`); repeatable.
        #[arg(long = "dir")]
        dirs: Vec<std::path::PathBuf>,
        /// Also the AIGER files of the EPFL suite (`SC_EPFL`).
        #[arg(long)]
        epfl: bool,
        /// Leave out inputs of more ANDs than this.
        #[arg(long)]
        max_ands: Option<u32>,
        /// Run the berkeley-abc of `SC_ABC` (`nix/abc.nix`) instead of the `yosys-abc` that is
        /// the worker.
        #[arg(long)]
        pin: bool,
    },
    /// The child of `logic-script`: our script on one file.
    #[command(hide = true)]
    LogicScriptOne {
        #[arg(long)]
        input: std::path::PathBuf,
        #[arg(long)]
        output: std::path::PathBuf,
        #[arg(long)]
        sweep: bool,
        #[arg(long)]
        renumber: bool,
        /// Run `&dc2` after the sweep.
        #[arg(long)]
        dc2: bool,
        #[arg(long, default_value_t = 3000)]
        conflicts: u64,
    },
}

/// One node as printed by the dumper or derived from our model.
#[derive(Debug, Clone, PartialEq)]
struct DumpNode {
    name: String,
    size: (f64, f64),
    kind: String,
}

/// One `.pl` entry.
#[derive(Debug, Clone, PartialEq)]
struct DumpPl {
    name: String,
    at: (f64, f64),
    orient: String,
    fixed: String,
}

/// One net with its degree.
#[derive(Debug, Clone, PartialEq)]
struct DumpNet {
    name: String,
    degree: usize,
}

/// One pin of a net.
#[derive(Debug, Clone, PartialEq)]
struct DumpPin {
    net: String,
    node: String,
    dir: char,
    offset: (f64, f64),
}

/// One row: y, height, site width, site spacing, x, number of sites.
#[derive(Debug, Clone, PartialEq)]
struct DumpRow {
    values: [f64; 6],
}

/// What a parser reports for a design, in file order.
#[derive(Debug, Default, Clone, PartialEq)]
struct Dump {
    nodes: Vec<DumpNode>,
    places: Vec<DumpPl>,
    nets: Vec<DumpNet>,
    pins: Vec<DumpPin>,
    rows: Vec<DumpRow>,
}

fn num(field: &str, line: &str) -> Result<f64> {
    field
        .parse()
        .with_context(|| format!("bad number `{field}` in dump line `{line}`"))
}

/// Adds one dumper line to `d`.
fn parse_line(d: &mut Dump, line: &str) -> Result<()> {
    if line.is_empty() {
        return Ok(());
    }
    let f: Vec<&str> = line.split('\t').collect();
    match f.as_slice() {
        ["node", name, width, height, kind] => d.nodes.push(DumpNode {
            name: (*name).to_owned(),
            size: (num(width, line)?, num(height, line)?),
            kind: (*kind).to_owned(),
        }),
        ["pl", name, px, py, orient, fixed] => d.places.push(DumpPl {
            name: (*name).to_owned(),
            at: (num(px, line)?, num(py, line)?),
            orient: (*orient).to_owned(),
            fixed: (*fixed).to_owned(),
        }),
        ["net", name, degree] => d.nets.push(DumpNet {
            name: (*name).to_owned(),
            degree: degree
                .parse()
                .with_context(|| format!("bad degree in dump line `{line}`"))?,
        }),
        ["pin", net, node, dir, ox, oy] => d.pins.push(DumpPin {
            net: (*net).to_owned(),
            node: (*node).to_owned(),
            dir: {
                let mut chars = dir.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => c,
                    _ => bail!("bad direction in dump line `{line}`"),
                }
            },
            offset: (num(ox, line)?, num(oy, line)?),
        }),
        ["row", row_y, height, width_of_site, pitch, row_x, sites] => d.rows.push(DumpRow {
            values: [
                num(row_y, line)?,
                num(height, line)?,
                num(width_of_site, line)?,
                num(pitch, line)?,
                num(row_x, line)?,
                num(sites, line)?,
            ],
        }),
        _ => bail!("unknown dump line `{line}`"),
    }
    Ok(())
}

/// Parses a whole dump held in memory (the run streams instead).
#[cfg(test)]
fn parse_dump(text: &str) -> Result<Dump> {
    let mut d = Dump::default();
    for line in text.lines() {
        parse_line(&mut d, line)?;
    }
    Ok(d)
}

fn orient_name(o: BsOrient) -> &'static str {
    match o {
        BsOrient::N => "N",
        BsOrient::S => "S",
        BsOrient::E => "E",
        BsOrient::W => "W",
        BsOrient::FN => "FN",
        BsOrient::FS => "FS",
        BsOrient::FE => "FE",
        BsOrient::FW => "FW",
    }
}

/// Our model in the dumper's terms. A pin line without an offset is at the node centre.
fn from_model(design: &Bookshelf) -> Dump {
    let mut d = Dump::default();
    for n in &design.nodes {
        d.nodes.push(DumpNode {
            name: n.name.value.clone(),
            size: n.size,
            kind: match n.kind {
                NodeKind::Movable => "movable",
                NodeKind::Terminal => "terminal",
                NodeKind::TerminalNi => "terminal_NI",
            }
            .to_owned(),
        });
    }
    for p in &design.places {
        d.places.push(DumpPl {
            name: p.node.value.clone(),
            at: p.at,
            orient: orient_name(p.orient).to_owned(),
            fixed: match p.fixed {
                Fixed::No => "",
                Fixed::Fixed => "FIXED",
                Fixed::FixedNi => "FIXED_NI",
            }
            .to_owned(),
        });
    }
    for n in &design.nets {
        d.nets.push(DumpNet {
            name: n.name.value.clone(),
            degree: n.pins.len(),
        });
        for p in &n.pins {
            d.pins.push(DumpPin {
                net: n.name.value.clone(),
                node: p.node.value.clone(),
                dir: match p.dir {
                    PinDir::In => 'I',
                    PinDir::Out => 'O',
                    PinDir::Both => 'B',
                },
                offset: p.offset.unwrap_or((0.0, 0.0)),
            });
        }
    }
    for r in &design.rows {
        d.rows.push(DumpRow {
            values: [
                r.y,
                r.height,
                r.site_width,
                r.site_spacing,
                r.x,
                f64::from(r.sites),
            ],
        });
    }
    d
}

/// Compares two lists by position and reports a count mismatch and each differing item.
fn compare_list<T: PartialEq + std::fmt::Debug>(
    what: &str,
    ours: &[T],
    theirs: &[T],
    label: impl Fn(&T) -> String,
    out: &mut Vec<String>,
) {
    if ours.len() != theirs.len() {
        out.push(format!(
            "{what} count: ours {}, limbo {}",
            ours.len(),
            theirs.len()
        ));
    }
    for (i, (a, b)) in ours.iter().zip(theirs).enumerate() {
        if a != b {
            out.push(format!("{what} #{i} {}: ours {a:?}, limbo {b:?}", label(a)));
        }
    }
}

/// Every difference between `ours` and the reference `theirs`, in a stable order.
fn compare(ours: &Dump, theirs: &Dump) -> Vec<String> {
    let mut out = Vec::new();
    compare_list(
        "node",
        &ours.nodes,
        &theirs.nodes,
        |n| n.name.clone(),
        &mut out,
    );
    compare_list(
        "pl",
        &ours.places,
        &theirs.places,
        |p| p.name.clone(),
        &mut out,
    );
    compare_list(
        "net",
        &ours.nets,
        &theirs.nets,
        |n| n.name.clone(),
        &mut out,
    );
    compare_list(
        "pin",
        &ours.pins,
        &theirs.pins,
        |p| format!("{}/{}", p.net, p.node),
        &mut out,
    );
    compare_list("row", &ours.rows, &theirs.rows, |_| String::new(), &mut out);
    out
}

pub fn run(root: &Path, format: &Format) -> Result<()> {
    match format {
        Format::Bookshelf { bench } => run_bookshelf(root, bench.as_deref()),
        Format::Logic { pass, inputs } => crate::oracle_logic::run(root, pass, inputs),
        Format::LogicScript {
            dirs,
            epfl,
            max_ands,
            pin,
        } => crate::oracle_script::run(root, dirs, *epfl, *max_ands, *pin),
        Format::LogicScriptOne {
            input,
            output,
            sweep,
            renumber,
            dc2,
            conflicts,
        } => crate::oracle_script::one(input, output, *sweep, *conflicts, *renumber, *dc2),
    }
}

/// Our model of the benchmark `name` in `dir`.
pub fn read_ours(dir: &Path, name: &str) -> Result<Bookshelf> {
    let load = |ext: &str| -> Result<(Vec<u8>, String)> {
        let path = dir.join(format!("{name}.{ext}"));
        let bytes =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        Ok((bytes, path.display().to_string()))
    };
    let (nodes, nodes_name) = load("nodes")?;
    let (nets, nets_name) = load("nets")?;
    let (pl, pl_name) = load("pl")?;
    let (scl, scl_name) = load("scl")?;
    let (wts, wts_name) = load("wts")?;
    let result = bookshelf::read(bookshelf::Files {
        nodes: (&nodes, &nodes_name),
        nets: (&nets, &nets_name),
        pl: (&pl, &pl_name),
        scl: (&scl, &scl_name),
        wts: Some((&wts, &wts_name)),
    });
    match result {
        Ok((design, _notes)) => Ok(design),
        Err(diags) => {
            let first = diags
                .first()
                .map_or("unknown error", |d| d.message.as_str());
            bail!(
                "{name}: our reader failed ({} diagnostics): {first}",
                diags.len()
            )
        }
    }
}

/// Runs the dumper on `aux` and parses its output line by line as it arrives.
fn run_dumper(dumper: &str, aux: &str) -> Result<Dump> {
    let mut child = std::process::Command::new(dumper)
        .arg(aux)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start `{dumper}`"))?;
    let stdout = child.stdout.take().context("no dumper output")?;
    let mut d = Dump::default();
    let mut parsed = Ok(());
    for line in std::io::BufReader::new(stdout).lines() {
        parsed = line
            .context("cannot read the dumper output")
            .and_then(|l| parse_line(&mut d, &l));
        if parsed.is_err() {
            break;
        }
    }
    if parsed.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().context("cannot wait for the dumper")?;
    parsed?;
    if !status.success() {
        bail!("`{dumper} {aux}` failed with {status}");
    }
    Ok(d)
}

fn run_bookshelf(root: &Path, bench: Option<&str>) -> Result<()> {
    let names: Vec<&str> = match bench {
        Some(b) if BENCHMARKS.contains(&b) => vec![b],
        Some(b) => bail!(
            "unknown benchmark `{b}`; expected one of {}",
            BENCHMARKS.join(", ")
        ),
        None => BENCHMARKS.to_vec(),
    };
    let data = std::env::var_os("SC_ISPD2005")
        .context("SC_ISPD2005 is not set (run inside `nix develop .#bench`)")?;
    let data = Path::new(&data);
    let flake = format!("{}#limbo-bookshelf-dump", root.display());
    let built = cmd::output("nix", &["build", &flake, "--no-link", "--print-out-paths"])?;
    let dumper = Path::new(built.trim()).join("bin/limbo-bookshelf-dump");
    let dumper = dumper.to_string_lossy().into_owned();

    let mut failed = Vec::new();
    for name in names {
        let dir = data.join(name);
        let aux = dir
            .join(format!("{name}.aux"))
            .to_string_lossy()
            .into_owned();
        let theirs = run_dumper(&dumper, &aux).with_context(|| format!("{name}: dumper failed"))?;
        let ours = from_model(&read_ours(&dir, name)?);
        let diffs = compare(&ours, &theirs);
        println!(
            "{name}: nodes {}/{} nets {}/{} pins {}/{} rows {}/{} (ours/limbo): {} differences",
            ours.nodes.len(),
            theirs.nodes.len(),
            ours.nets.len(),
            theirs.nets.len(),
            ours.pins.len(),
            theirs.pins.len(),
            ours.rows.len(),
            theirs.rows.len(),
            diffs.len()
        );
        for d in diffs.iter().take(SHOWN) {
            println!("  {d}");
        }
        if !diffs.is_empty() {
            failed.push(name);
        }
    }
    if !failed.is_empty() {
        bail!("differences in {}", failed.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "node\ta\t4\t12\tmovable\n\
node\tp\t1\t1\tterminal_NI\n\
pl\ta\t0\t0\tN\t\n\
pl\tp\t5\t7.5\tE\tFIXED_NI\n\
net\tn0\t2\n\
pin\tn0\ta\tI\t-0.5\t-6\n\
pin\tn0\tp\tO\t0\t0\n\
row\t459\t12\t1\t1\t459\t10692\n";

    #[test]
    fn parses_dump_lines() {
        let d = parse_dump(DUMP).unwrap();
        assert_eq!(d.nodes.len(), 2);
        assert_eq!(d.nodes[1].kind, "terminal_NI");
        assert_eq!(d.places[1].at, (5.0, 7.5));
        assert_eq!(d.places[1].fixed, "FIXED_NI");
        assert_eq!(d.places[0].fixed, "");
        assert_eq!(d.nets[0].degree, 2);
        assert_eq!(d.pins[0].offset, (-0.5, -6.0));
        assert_eq!(d.pins[1].dir, 'O');
        assert_eq!(d.rows[0].values, [459.0, 12.0, 1.0, 1.0, 459.0, 10692.0]);
        assert!(parse_dump("bogus\tx\n").is_err());
        assert!(parse_dump("node\ta\t1\n").is_err());
    }

    #[test]
    fn compare_reports_differences() {
        let theirs = parse_dump(DUMP).unwrap();
        assert_eq!(compare(&theirs, &theirs), Vec::<String>::new());
        let mut ours = theirs.clone();
        ours.places[1].at = (5.0, 8.0);
        let diffs = compare(&ours, &theirs);
        assert_eq!(diffs.len(), 1);
        assert_eq!(
            diffs[0],
            "pl #1 p: ours DumpPl { name: \"p\", at: (5.0, 8.0), orient: \"E\", fixed: \"FIXED_NI\" }, \
             limbo DumpPl { name: \"p\", at: (5.0, 7.5), orient: \"E\", fixed: \"FIXED_NI\" }"
        );
        let mut ours = theirs.clone();
        ours.pins.pop();
        assert_eq!(
            compare(&ours, &theirs),
            vec!["pin count: ours 1, limbo 2".to_owned()]
        );
    }

    #[test]
    fn parse_errors_are_reported() {
        let bad_number = parse_dump("node\ta\tx\t12\tmovable\n").unwrap_err();
        assert!(bad_number.to_string().contains("bad number `x`"));
        let unknown = parse_dump("wire\ta\n").unwrap_err();
        assert!(unknown.to_string().contains("unknown dump line"));
        let bad_dir = parse_dump("pin\tn\ta\tIO\t0\t0\n").unwrap_err();
        assert!(bad_dir.to_string().contains("bad direction"));
    }

    fn span<T>(value: T) -> craft_format::Spanned<T> {
        craft_format::Spanned {
            value,
            span: craft_format::Span::from_range(0, 0),
        }
    }

    #[test]
    fn model_maps_to_dump_words() {
        use sc_bookshelf::{Net, NetPin, Node, Place};
        let orients = [
            (BsOrient::N, "N"),
            (BsOrient::S, "S"),
            (BsOrient::E, "E"),
            (BsOrient::W, "W"),
            (BsOrient::FN, "FN"),
            (BsOrient::FS, "FS"),
            (BsOrient::FE, "FE"),
            (BsOrient::FW, "FW"),
        ];
        let fixed = [
            (Fixed::No, ""),
            (Fixed::Fixed, "FIXED"),
            (Fixed::FixedNi, "FIXED_NI"),
        ];
        let kinds = [
            (NodeKind::Movable, "movable"),
            (NodeKind::Terminal, "terminal"),
            (NodeKind::TerminalNi, "terminal_NI"),
        ];
        let dirs = [(PinDir::In, 'I'), (PinDir::Out, 'O'), (PinDir::Both, 'B')];
        let design = Bookshelf {
            nodes: kinds
                .iter()
                .map(|(kind, _)| Node {
                    name: span("n".to_owned()),
                    size: (1.0, 2.0),
                    kind: *kind,
                })
                .collect(),
            nets: vec![Net {
                name: span("net".to_owned()),
                pins: dirs
                    .iter()
                    .map(|(dir, _)| NetPin {
                        node: span("n".to_owned()),
                        dir: *dir,
                        offset: None,
                    })
                    .collect(),
            }],
            places: orients
                .iter()
                .zip(fixed.iter().cycle())
                .map(|((orient, _), (fix, _))| Place {
                    node: span("n".to_owned()),
                    at: (0.0, 0.0),
                    orient: *orient,
                    fixed: *fix,
                })
                .collect(),
            rows: Vec::new(),
        };
        let d = from_model(&design);
        for (node, (_, word)) in d.nodes.iter().zip(&kinds) {
            assert_eq!(node.kind, *word);
        }
        for (pin, (_, ch)) in d.pins.iter().zip(&dirs) {
            assert_eq!(pin.dir, *ch);
            assert_eq!(pin.offset, (0.0, 0.0));
        }
        for ((pl, (_, word)), (_, fix)) in d.places.iter().zip(&orients).zip(fixed.iter().cycle()) {
            assert_eq!(pl.orient, *word);
            assert_eq!(pl.fixed, *fix);
        }
    }
}
