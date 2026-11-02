//! The miter of the sign-off check: the ports of the two sides, the Verilog wrapper with one
//! assertion per output bit, the script templates, and the maps of the AIGER model.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};

/// The direction of a module port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    In,
    Out,
}

/// A port of a module in an RTLIL file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub dir: Dir,
    pub name: String,
    pub width: usize,
}

/// The ports of `module` in an RTLIL text, in port order. An `inout` port is an error.
///
/// # Errors
/// An `inout` port, or a port line that cannot be read.
pub fn rtlil_ports(text: &str, module: &str) -> Result<Vec<Port>> {
    let mut ports: Vec<(usize, Port)> = Vec::new();
    let mut current = "";
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            current = rest.trim().trim_start_matches('\\');
            continue;
        }
        if current != module || !t.starts_with("wire ") {
            continue;
        }
        let mut width = 1;
        let mut dir = None;
        let mut index = 0;
        let mut name = None;
        let mut tokens = t.split_whitespace().skip(1);
        while let Some(tok) = tokens.next() {
            match tok {
                "width" | "offset" => {
                    let v = tokens.next().context("a wire option without a value")?;
                    if tok == "width" {
                        width = v.parse().with_context(|| format!("bad width `{v}`"))?;
                    }
                }
                "upto" | "signed" => {}
                "input" | "output" | "inout" => {
                    dir = Some(tok);
                    let v = tokens.next().context("a port without an index")?;
                    index = v.parse().with_context(|| format!("bad port index `{v}`"))?;
                }
                n => name = Some(n.trim_start_matches('\\')),
            }
        }
        let (Some(d), Some(n)) = (dir, name) else {
            continue;
        };
        let dir = match d {
            "input" => Dir::In,
            "output" => Dir::Out,
            _ => bail!("module {module}: port {n} is an inout, which the check does not model"),
        };
        ports.push((
            index,
            Port {
                dir,
                name: n.to_owned(),
                width,
            },
        ));
    }
    ports.sort_by_key(|(i, _)| *i);
    Ok(ports.into_iter().map(|(_, p)| p).collect())
}

/// The declared range of every public wire of `module` in an RTLIL text: the index of its lowest
/// bit (`offset`) and whether the range is ascending (`upto`). `wire [7:4] x` has offset 4,
/// `wire [0:7] x` is `upto`.
#[must_use]
pub fn wire_ranges(text: &str, module: &str) -> BTreeMap<String, (i64, bool)> {
    let mut ranges = BTreeMap::new();
    let mut current = "";
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            current = rest.trim().trim_start_matches('\\');
            continue;
        }
        if current != module || !t.starts_with("wire ") {
            continue;
        }
        let words: Vec<&str> = t.split_whitespace().skip(1).collect();
        let Some(name) = words.last().filter(|n| n.starts_with('\\')) else {
            continue;
        };
        let offset = words
            .windows(2)
            .find(|w| w[0] == "offset")
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(0);
        ranges.insert(
            name.trim_start_matches('\\').to_owned(),
            (offset, words.contains(&"upto")),
        );
    }
    ranges
}

/// The declared shape of a public wire in an RTLIL text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireShape {
    pub width: usize,
    /// The index of the lowest bit.
    pub offset: i64,
    /// The range is ascending.
    pub upto: bool,
    /// The wire is a port of its module.
    pub port: bool,
}

impl WireShape {
    /// The same width, lowest index and direction of the range.
    fn same_range(&self, other: &WireShape) -> bool {
        (self.width, self.offset, self.upto) == (other.width, other.offset, other.upto)
    }
}

/// The shape of every public wire of `module` in an RTLIL text.
#[must_use]
pub fn wire_shapes(text: &str, module: &str) -> BTreeMap<String, WireShape> {
    let mut shapes = BTreeMap::new();
    let mut current = "";
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("module ") {
            current = rest.trim().trim_start_matches('\\');
            continue;
        }
        if current != module || !t.starts_with("wire ") {
            continue;
        }
        let words: Vec<&str> = t.split_whitespace().skip(1).collect();
        let Some(name) = words.last().filter(|n| n.starts_with('\\')) else {
            continue;
        };
        let num = |key: &str| {
            words
                .windows(2)
                .find(|w| w[0] == key)
                .and_then(|w| w[1].parse::<i64>().ok())
        };
        shapes.insert(
            name.trim_start_matches('\\').to_owned(),
            WireShape {
                width: num("width")
                    .and_then(|w| usize::try_from(w).ok())
                    .unwrap_or(1),
                offset: num("offset").unwrap_or(0),
                upto: words.contains(&"upto"),
                port: words
                    .iter()
                    .any(|w| ["input", "output", "inout"].contains(w)),
            },
        );
    }
    shapes
}

/// The root of the class of `n` in a union-find over wire names.
fn alias_root(parent: &mut BTreeMap<String, String>, n: &str) -> String {
    let mut root = n.to_owned();
    while let Some(p) = parent.get(&root) {
        if *p == root {
            break;
        }
        root = p.clone();
    }
    parent.entry(root.clone()).or_insert_with(|| root.clone());
    root
}

/// The part of a flat wire name after its last `.`: the name of a pin inside a cell instance.
fn last_part(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The wires of `module` that are the same net as a port of the module: the wires that a
/// module level `connect` joins, directly or through other wires, to a port. Making such a wire
/// an output gives the net a second driver.
fn port_aliased(
    text: &str,
    module: &str,
    shapes: &BTreeMap<String, WireShape>,
) -> BTreeSet<String> {
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    let mut current = "";
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("module ") {
            current = rest.trim().trim_start_matches('\\');
            continue;
        }
        if current != module {
            continue;
        }
        let Some(rest) = line.strip_prefix("  connect ") else {
            continue;
        };
        let names: Vec<&str> = rest
            .split_whitespace()
            .filter_map(|t| t.strip_prefix('\\'))
            .collect();
        if let Some((first, others)) = names.split_first() {
            let a = alias_root(&mut parent, first);
            for o in others {
                let b = alias_root(&mut parent, o);
                if a != b {
                    parent.insert(b, a.clone());
                }
            }
        }
    }
    let port_roots: BTreeSet<String> = shapes
        .iter()
        .filter(|(_, sh)| sh.port)
        .map(|(n, _)| alias_root(&mut parent, n))
        .collect();
    let names: Vec<String> = parent.keys().cloned().collect();
    names
        .into_iter()
        .filter(|n| {
            let r = alias_root(&mut parent, n);
            port_roots.contains(&r)
        })
        .collect()
}

/// The flops of a flat netlist that the synthesis named after a register bit: the register name
/// (with its path), the indices of the bit (none for one bit; the array index first, then the
/// bit) and the wire of the Q net, and the number of Q wires that name a register bit that cannot
/// be read (more than two indices).
fn flop_bits(have: &BTreeMap<String, WireShape>) -> (Vec<(String, Vec<i64>, String)>, usize) {
    let mut bits = Vec::new();
    let mut unpaired = 0;
    'flops: for q in have.keys().filter(|n| last_part(n) == "Q") {
        let mut stem = &q[..q.len() - 2];
        let mut idx: Vec<i64> = Vec::new();
        while let Some((rest, i)) = stem.strip_suffix(']').and_then(|b| b.rsplit_once('[')) {
            let Ok(i) = i.parse::<i64>() else {
                if stem.contains("_reg") {
                    unpaired += 1;
                }
                continue 'flops;
            };
            idx.insert(0, i);
            stem = rest;
        }
        // Not a register flop (a cell of a library module, a clock gate).
        let Some(elem) = stem.strip_suffix("_reg") else {
            continue;
        };
        if idx.len() > 2 {
            unpaired += 1;
            continue;
        }
        bits.push((elem.to_owned(), idx, q.clone()));
    }
    (bits, unpaired)
}

/// The registers of the RTL that the flops of a flat netlist hold, named by the synthesis after
/// the register bit: the Q net of the flop `<register>_reg[<bit>]` (or `<register>_reg` for one
/// bit) is the wire `<register>_reg[<bit>].Q` of the flat netlist `flat`. A register whose name is
/// a public wire of the RTL side (`gold`, shapes from `wire_shapes`) with a range that holds the
/// bit gets a wire of its name, range and bit order in the gate (`rtlil` is the text to add to
/// the module). A register of the netlist that the RTL does not have under that name, a bit
/// outside the range, a name with more than one index and a name that the netlist already
/// uses are not paired, and a bit of the RTL register that no flop holds stays undriven.
///
/// The name of a clash ends in `_`: when the RTL has no register of the name, the name without
/// that `_` is tried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegisterWires {
    /// The names of the added wires, sorted.
    pub names: Vec<String>,
    pub rtlil: String,
    /// The flop bits that are wired to a register bit.
    pub bits: usize,
    /// Wires that both sides have under the same name and range, and that are no port: cut
    /// points between the two designs (sorted).
    pub shared: Vec<String>,
    /// The flop Q wires that name a register the RTL does not have, or cannot be read.
    pub unpaired: usize,
}

#[must_use]
pub fn register_wires(
    flat: &str,
    module: &str,
    gold: &BTreeMap<String, WireShape>,
) -> RegisterWires {
    let have = wire_shapes(flat, module);
    let aliased = port_aliased(flat, module, &have);
    let (bits, mut unpaired) = flop_bits(&have);
    // register name -> (declared bit, q wire)
    let mut regs: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    // register name -> (array index, bit, q wire), for a register of an unpacked array
    let mut arrays: BTreeMap<String, Vec<(i64, i64, String)>> = BTreeMap::new();
    for (elem, idx, q) in bits {
        let by_name = |n: &str| gold.get(n).map(|_| n.to_owned());
        let name = by_name(&elem).or_else(|| elem.strip_suffix('_').and_then(by_name));
        match (name, idx.as_slice()) {
            (Some(n), []) if !have.contains_key(&n) => {
                let decl = gold[&n].offset;
                regs.entry(n).or_default().push((decl, q));
            }
            (Some(n), [bit]) if !have.contains_key(&n) => {
                regs.entry(n).or_default().push((*bit, q));
            }
            (Some(n), [e, bit]) if !have.contains_key(&n) => {
                arrays.entry(n).or_default().push((*e, *bit, q));
            }
            _ => unpaired += 1,
        }
    }
    // An unpacked array is one wire of the RTL side with element `e` in the bits from
    // `e * element_width` on, `element_width` being the width divided by the number of elements
    // (the greatest index, plus one). A guess: a wrong guess is a pair that does not hold, which
    // the command finds and drops.
    for (name, flops) in arrays {
        let width = gold[&name].width;
        let n_elems =
            usize::try_from(flops.iter().map(|f| f.0).max().unwrap_or(0) + 1).unwrap_or(1);
        if flops.iter().any(|f| f.0 < 0) || !width.is_multiple_of(n_elems) {
            unpaired += flops.len();
            continue;
        }
        let elem_w = i64::try_from(width / n_elems).unwrap_or(1);
        for (e, bit, q) in flops {
            if bit < 0 || bit >= elem_w {
                unpaired += 1;
                continue;
            }
            regs.entry(name.clone())
                .or_default()
                .push((gold[&name].offset + e * elem_w + bit, q));
        }
    }
    let mut out = RegisterWires {
        unpaired,
        ..RegisterWires::default()
    };
    for (name, bits) in regs {
        let shape = gold[&name];
        let mut conns = String::new();
        // The bit of the register that each flop holds. Two flops on one bit (`foo_reg` and
        // `foo__reg`, a scalar `foo_reg[1]` and an array element `foo_reg[0][1]`) would be two
        // drivers of one wire bit: such a bit is not paired, and neither flop is.
        let mut placed: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
        for (decl, q) in &bits {
            let pos = if shape.upto {
                shape.offset + i64::try_from(shape.width).unwrap_or(0) - 1 - decl
            } else {
                decl - shape.offset
            };
            match usize::try_from(pos) {
                Ok(pos) if pos < shape.width => placed.entry(pos).or_default().push(q),
                _ => out.unpaired += 1,
            }
        }
        for (pos, qs) in placed {
            if let [q] = qs.as_slice() {
                let _ = writeln!(conns, "  connect \\{name} [{pos}] \\{q}");
                out.bits += 1;
            } else {
                out.unpaired += qs.len();
            }
        }
        if conns.is_empty() {
            continue;
        }
        let _ = writeln!(
            out.rtlil,
            "  wire width {}{}{} \\{name}",
            shape.width,
            if shape.offset == 0 {
                String::new()
            } else {
                format!(" offset {}", shape.offset)
            },
            if shape.upto { " upto" } else { "" },
        );
        out.rtlil.push_str(&conns);
        out.names.push(name);
    }
    // Wires that carry the same name on both sides (the ports of the modules that the netlist
    // keeps, nets that the synthesis did not rename): candidates for the same equality, which
    // cut the proof at the module boundaries.
    out.shared = have
        .iter()
        .filter(|(n, shape)| {
            !shape.port
                && !aliased.contains(*n)
                && !n.contains('$')
                && !["Q", "D", "IQ"].contains(&last_part(n))
                && gold.get(*n).is_some_and(|g| !g.port && g.same_range(shape))
        })
        .map(|(n, _)| n.clone())
        .collect();
    out
}

/// `text` with `add` written inside `module`, before its closing `end`.
#[must_use]
pub fn insert_in_module(text: &str, module: &str, add: &str) -> String {
    let mut out = String::with_capacity(text.len() + add.len());
    let mut current = "";
    let mut done = false;
    for line in text.split_inclusive('\n') {
        let t = line.trim_end();
        if let Some(rest) = t.strip_prefix("module ") {
            current = rest.trim().trim_start_matches('\\');
        } else if t == "end" && current == module && !done {
            out.push_str(add);
            done = true;
        }
        out.push_str(line);
    }
    out
}

/// The wires that both texts declare with a different range. A state pair compares bit `i` of
/// the vectors of the two sides, so it means the same register bit only when the declared index
/// of bit `i` is the same on both sides; a wire in this list is not paired.
#[must_use]
pub fn range_mismatch(
    (gold, gold_module): (&str, &str),
    (gate, gate_module): (&str, &str),
) -> BTreeSet<String> {
    let a = wire_ranges(gold, gold_module);
    let b = wire_ranges(gate, gate_module);
    a.iter()
        .filter(|(n, r)| b.get(*n).is_some_and(|q| q != *r))
        .map(|(n, _)| n.clone())
        .collect()
}

/// A reset of the design: the port and the level that is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reset {
    pub port: String,
    pub active_high: bool,
}

/// Reads the reset ports `port=level` of `bench/reference/synth.toml`.
///
/// # Errors
/// An entry that is not `port=0` or `port=1`.
pub fn parse_resets(resets: &[String]) -> Result<Vec<Reset>> {
    resets
        .iter()
        .map(|r| match r.split_once('=') {
            Some((p, "0")) if !p.is_empty() => Ok(Reset {
                port: p.to_owned(),
                active_high: false,
            }),
            Some((p, "1")) if !p.is_empty() => Ok(Reset {
                port: p.to_owned(),
                active_high: true,
            }),
            _ => bail!("reset `{r}` is not `port=0` or `port=1`"),
        })
        .collect()
}

/// A Verilog identifier for `name`: escaped when it is not a plain identifier.
#[must_use]
pub fn verilog_id(name: &str) -> String {
    let plain = name.chars().enumerate().all(|(i, c)| {
        c == '_' || c.is_ascii_alphabetic() || (i > 0 && (c.is_ascii_digit() || c == '$'))
    });
    if plain && !name.is_empty() {
        name.to_owned()
    } else {
        format!("\\{name} ")
    }
}

/// An output bit of the design: one assertion of the miter.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutputBit {
    pub port: String,
    pub bit: usize,
}

/// The wrapper (top module `sec_top`) and its assertions in label order: assertion `o<N>`
/// belongs to `bits[N]`. Three groups follow each other:
///
/// - the first `n_outputs` bits are the output bits of the design: the assertion is that the
///   netlist equals the RTL wherever the RTL is defined;
/// - up to `n_proof` the state pairs (candidate invariants), one bit each;
/// - then one bit per output bit, in the order of the first group: the assertion is that the
///   RTL output is defined (`gold_x` is 0) at a step after the first. rIC3 *violating* it shows
///   that the output is defined in some reachable state; it is checked on a model of its own
///   and is never part of a proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrapper {
    pub text: String,
    pub bits: Vec<OutputBit>,
    pub n_outputs: usize,
    pub n_proof: usize,
}

fn find<'a>(ports: &'a [Port], name: &str, dir: Dir) -> Option<&'a Port> {
    ports.iter().find(|p| p.name == name && p.dir == dir)
}

/// Checks that the two sides have the same inputs and outputs and that every reset and clock
/// is a 1 bit input.
fn check_ports(
    gold: &[Port],
    gate: &[Port],
    real: &[String],
    gold_real: &[String],
    resets: &[Reset],
    clocks: &[String],
) -> Result<()> {
    let ins: Vec<&Port> = gate.iter().filter(|p| p.dir == Dir::In).collect();
    let outs: Vec<&Port> = gate
        .iter()
        .filter(|p| p.dir == Dir::Out && real.contains(&p.name))
        .collect();
    for p in &ins {
        match find(gold, &p.name, Dir::In) {
            Some(g) if g.width == p.width => {}
            Some(g) => bail!(
                "input {} is {} bits in the RTL and {} bits in the netlist",
                p.name,
                g.width,
                p.width
            ),
            None => bail!(
                "the netlist has an input `{}` that the RTL does not have",
                p.name
            ),
        }
    }
    for g in gold.iter().filter(|p| p.dir == Dir::In) {
        if find(gate, &g.name, Dir::In).is_none() {
            bail!(
                "the RTL has an input `{}` that the netlist does not have",
                g.name
            );
        }
    }
    // Every output of the RTL (the list before the state probes are made outputs) is an output
    // of the netlist: a register of the netlist that has the name of an RTL output would
    // otherwise be taken for a state probe and the output would not be compared.
    for g in gold_real {
        if !real.contains(g) {
            bail!("the RTL has an output `{g}` that the netlist does not have");
        }
    }
    // And every output of the netlist is an output of the RTL.
    for r in real {
        if !gold_real.contains(r) {
            bail!("the netlist has an output `{r}` that the RTL does not have");
        }
    }
    for p in &outs {
        for suffix in ["d", "x"] {
            let n = format!("{}_{suffix}", p.name);
            match find(gold, &n, Dir::Out) {
                Some(g) if g.width == p.width => {}
                Some(g) => bail!(
                    "output {} is {} bits in the RTL and {} bits in the netlist",
                    p.name,
                    g.width,
                    p.width
                ),
                None => bail!(
                    "the netlist has an output `{}` that the RTL does not have",
                    p.name
                ),
            }
        }
    }
    // Every output of the RTL side, except the state probes, is an output of the netlist.
    for g in gold.iter().filter(|p| p.dir == Dir::Out) {
        let base = g
            .name
            .strip_suffix("_d")
            .or_else(|| g.name.strip_suffix("_x"));
        if base.is_none_or(|b| find(gate, b, Dir::Out).is_none()) {
            bail!(
                "the RTL has an output `{}` that the netlist does not have",
                g.name
            );
        }
    }
    for r in resets {
        if !ins.iter().any(|p| p.name == r.port && p.width == 1) {
            bail!("reset port `{}` is not a 1 bit input of the design", r.port);
        }
    }
    for c in clocks {
        if !ins.iter().any(|p| &p.name == c && p.width == 1) {
            bail!("clock port `{c}` is not a 1 bit input of the design");
        }
    }
    Ok(())
}

/// The wrapper of the miter. `gold` is the module `gold` after x-propagation (outputs
/// `<port>_d` and `<port>_x`), `gate` the module `gate`; `real` and `gold_real` are the outputs
/// of the netlist and of the RTL before the state probes were added. Inputs and outputs must
/// agree, and each reset and clock port must be an input of both. Every clock is a free input.
///
/// The reset is active in the initial state and free afterwards (one clock: the first step; more
/// than one clock: until every clock has had a rising and a falling edge, so that a synchronous
/// reset of each clock takes effect, see `bench/reference/sec-clock-multi.ys`). The assertion of an output bit is
/// `gold_x || gold_d == gate`: a bit of gold that is x matches anything.
///
/// # Errors
/// A port that exists on one side only or with another width, a reset or clock that is not an
/// input, a design without outputs.
#[allow(clippy::too_many_lines, reason = "one straight text generator")]
pub fn wrapper(
    gold: &[Port],
    gate: &[Port],
    real: &[String],
    gold_real: &[String],
    resets: &[Reset],
    clocks: &[String],
) -> Result<Wrapper> {
    check_ports(gold, gate, real, gold_real, resets, clocks)?;
    let ins: Vec<&Port> = gate.iter().filter(|p| p.dir == Dir::In).collect();
    let outs: Vec<&Port> = gate
        .iter()
        .filter(|p| p.dir == Dir::Out && real.contains(&p.name))
        .collect();
    // The state pairs: outputs that only exist because the probe names asked for them, with a
    // value and an x mask on the RTL side and the same width.
    let probes: Vec<&Port> = gate
        .iter()
        .filter(|p| p.dir == Dir::Out && !real.contains(&p.name))
        .filter(|p| {
            ["d", "x"].iter().all(|s| {
                find(gold, &format!("{}_{s}", p.name), Dir::Out).is_some_and(|g| g.width == p.width)
            })
        })
        .collect();
    let n_outputs: usize = outs.iter().map(|p| p.width).sum();
    if n_outputs == 0 {
        bail!("the design has no output");
    }
    let mut t = String::from("module sec_top(\n");
    t.push_str(
        &ins.iter()
            .map(|p| format!("  input [{}:0] {}", p.width - 1, verilog_id(&p.name)))
            .collect::<Vec<_>>()
            .join(",\n"),
    );
    t.push_str("\n);\n");
    let conn = |p: &Port| -> String {
        if resets.iter().any(|r| r.port == p.name) {
            format!("{}__r", p.name)
        } else {
            p.name.clone()
        }
    };
    if clocks.len() > 1 {
        t.push_str(&hold_logic(clocks));
    }
    for r in resets {
        let level = if r.active_high { "1'b1" } else { "1'b0" };
        let id = verilog_id(&r.port);
        if clocks.len() > 1 {
            let _ = writeln!(t, "  wire {id}__r = sc_done ? {id} : {level};");
        } else {
            let _ = writeln!(t, "  wire {id}__r = $initstate ? {level} : {id};");
        }
    }
    let all: Vec<&Port> = outs.iter().chain(&probes).copied().collect();
    for (k, p) in all.iter().enumerate() {
        let _ = writeln!(
            t,
            "  wire [{w}:0] gold_d_{k}, gold_x_{k}, gate_{k};",
            w = p.width - 1
        );
    }
    let mut gold_conn: Vec<String> = ins
        .iter()
        .map(|p| format!(".{}({})", verilog_id(&p.name), verilog_id(&conn(p))))
        .collect();
    let mut gate_conn = gold_conn.clone();
    for (k, p) in all.iter().enumerate() {
        gold_conn.push(format!(
            ".{}(gold_d_{k})",
            verilog_id(&format!("{}_d", p.name))
        ));
        gold_conn.push(format!(
            ".{}(gold_x_{k})",
            verilog_id(&format!("{}_x", p.name))
        ));
        gate_conn.push(format!(".{}(gate_{k})", verilog_id(&p.name)));
    }
    let _ = writeln!(
        t,
        "  gold g ({});\n  gate t ({});",
        gold_conn.join(", "),
        gate_conn.join(", ")
    );
    let mut bits = Vec::new();
    for (k, p) in all.iter().enumerate() {
        for bit in 0..p.width {
            let n = bits.len();
            let _ = writeln!(
                t,
                "  always @* o{n}: assert (gold_x_{k}[{bit}] || gold_d_{k}[{bit}] == gate_{k}[{bit}]);"
            );
            bits.push(OutputBit {
                port: p.name.clone(),
                bit,
            });
        }
    }
    let n_proof = bits.len();
    // The definedness of each output bit in a state after reset: not in the first step, not
    // while a reset is at its active level, and (several clocks) not before every clock has
    // ticked.
    let mut escape = String::from("$initstate");
    for r in resets {
        let level = if r.active_high { "1'b1" } else { "1'b0" };
        let _ = write!(escape, " || {} == {level}", verilog_id(&r.port));
    }
    if clocks.len() > 1 {
        escape.push_str(" || !sc_done");
    }
    for (k, p) in outs.iter().enumerate() {
        for bit in 0..p.width {
            let n = bits.len();
            let _ = writeln!(
                t,
                "  always @* o{n}: assert (gold_x_{k}[{bit}] || {escape});"
            );
            bits.push(OutputBit {
                port: p.name.clone(),
                bit,
            });
        }
    }
    t.push_str("endmodule\n");
    Ok(Wrapper {
        text: t,
        bits,
        n_outputs,
        n_proof,
    })
}

/// The logic that holds the resets of a design with more than one clock active until every
/// clock has had a rising and a falling edge (`sc_done`). `clk2fflogic` gives a flop its next
/// value only at a clock edge, so a synchronous reset takes effect only if the clock ticks while
/// the reset is active; a reset that is active in the first step only would miss the flops of a
/// clock that ticks later and leave them at x. The state is clocked by the global clock (`$global_clock`).
fn hold_logic(clocks: &[String]) -> String {
    let n = clocks.len();
    let list = clocks
        .iter()
        .rev()
        .map(|c| verilog_id(c))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "  reg sc_first = 1'b1;\n  reg sc_done = 1'b0;\n  reg [{m}:0] sc_prev = {n}'b0, sc_rise = {n}'b0, sc_fall = {n}'b0;\n  \
         wire [{m}:0] sc_clks = {{{list}}};\n  \
         wire [{m}:0] sc_rise_n = sc_rise | (sc_clks & ~sc_prev & {{{n}{{~sc_first}}}});\n  \
         wire [{m}:0] sc_fall_n = sc_fall | (~sc_clks & sc_prev & {{{n}{{~sc_first}}}});\n  \
         always @($global_clock) begin\n    sc_first <= 1'b0;\n    sc_prev <= sc_clks;\n    sc_rise <= sc_rise_n;\n    sc_fall <= sc_fall_n;\n    \
         sc_done <= (&sc_rise_n) & (&sc_fall_n);\n  end\n",
        m = n - 1
    )
}

/// The names of the wires that drive the `Q` pin of a flop or latch cell in a netlist of
/// sky130 cells, without the bit select, sorted. They are the candidates of the state pairing:
/// the netlist keeps the names of the RTL registers on these nets. Names of the form `_12_`
/// are made by the synthesis and have no counterpart.
#[must_use]
pub fn probe_names(netlist: &str) -> Vec<String> {
    let mut names = BTreeSet::new();
    let mut sequential = false;
    for line in netlist.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("sky130_fd_sc_hd__") {
            let cell = rest.split_whitespace().next().unwrap_or("");
            sequential = !cell.starts_with("dlclkp")
                && ["df", "edf", "sdf", "dl", "sdl", "dfbb"]
                    .iter()
                    .any(|p| cell.starts_with(p));
            continue;
        }
        if !sequential {
            continue;
        }
        let Some(net) = t
            .strip_prefix(".Q(")
            .and_then(|r| r.strip_suffix("),").or_else(|| r.strip_suffix(')')))
        else {
            continue;
        };
        let net = net.trim();
        let name = if let Some(esc) = net.strip_prefix('\\') {
            esc.split_whitespace().next().unwrap_or("")
        } else {
            net.split('[').next().unwrap_or("").trim()
        };
        let anonymous = name.starts_with('_') && name.ends_with('_');
        if !name.is_empty() && !anonymous && !name.contains('$') {
            names.insert(name.to_owned());
        }
    }
    names.into_iter().collect()
}

/// The arguments of a Yosys `select` for the wires `<name><suffix>` of `names`. The selection
/// reads `[` and `]` as a character class, so a name with brackets (the elements of a register
/// array) is written with `?` in their place; that may select a wire too many, which only adds
/// a candidate. A name with another character that the selection reads is left out. Never
/// empty (a selection without an argument is an error): a wire that does not exist stands in.
#[must_use]
pub fn select_args(names: &[String], suffixes: &[&str]) -> String {
    let plain = |n: &&String| {
        n.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.[]".contains(c))
    };
    let mut v: Vec<String> = names
        .iter()
        .filter(plain)
        .flat_map(|n| {
            let pat = n.replace(['[', ']'], "?");
            suffixes.iter().map(move |s| format!("w:{pat}{s}"))
        })
        .collect();
    if v.is_empty() {
        v.push("w:sc_no_such_wire".to_owned());
    }
    v.join(" ")
}

/// The text of `template` with every `{field}` replaced. A field that is left over is an
/// error. Lines that start with `#` are comments and are dropped.
///
/// # Errors
/// A field that has no value.
pub fn fill(template: &str, fields: &[(&str, String)]) -> Result<String> {
    let mut text = String::new();
    for line in template.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut l = line.to_owned();
        for (name, value) in fields {
            l = l.replace(&format!("{{{name}}}"), value);
        }
        if let Some(i) = l.find('{') {
            bail!("unfilled field in the script near `{}`", &l[i..]);
        }
        text.push_str(&l);
        text.push('\n');
    }
    Ok(text)
}

/// The number of bad-state properties and of constraints in the header of an AIGER 1.9 file
/// (`aig M I L O A B C J F`).
#[must_use]
pub fn aiger_counts(file: &[u8]) -> Option<(usize, usize)> {
    let end = file.iter().position(|&b| b == b'\n')?;
    let header = std::str::from_utf8(&file[..end]).ok()?;
    let mut f = header.split_whitespace();
    let magic = f.next()?;
    if magic != "aig" && magic != "aag" {
        return None;
    }
    let nums: Vec<usize> = f.map(str::parse).collect::<Result<_, _>>().ok()?;
    // M I L O A, then B and C (C is 0 when the header ends after B).
    Some((nums.get(5).copied()?, nums.get(6).copied().unwrap_or(0)))
}

/// The assertion labels `o<N>` of the witness map written by `write_aiger -ywmap`, in the
/// order of the bad-state properties; the numbers are the `N`.
///
/// # Errors
/// A map that is not the expected JSON, or a label that is not `o<N>`.
pub fn ywa_asserts(json: &str) -> Result<Vec<usize>> {
    let v: serde_json::Value = serde_json::from_str(json).context("the witness map is not JSON")?;
    let paths = v
        .get("asserts")
        .and_then(|a| a.as_array())
        .context("the witness map has no `asserts`")?;
    paths
        .iter()
        .map(|path| {
            let last = path
                .as_array()
                .and_then(|p| p.last())
                .and_then(|l| l.as_str())
                .context("an assertion without a path")?;
            last.trim_start_matches('\\')
                .strip_prefix('o')
                .and_then(|n| n.parse().ok())
                .with_context(|| format!("assertion `{last}` is not a label of the miter"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATE: &str = "\
module \\gate
  attribute \\src \"x.v:1.1-2.2\"
  wire input 1 \\clk
  wire input 2 \\rst_n
  wire width 8 input 3 \\d
  wire width 8 output 4 \\q
  wire output 5 \\v
  wire \\internal
end
module \\other
  wire input 1 \\skip
end
";
    const GOLD: &str = "\
module \\gold
  wire input 1 \\clk
  wire input 2 \\rst_n
  wire width 8 input 3 \\d
  wire width 8 output 4 \\q_d
  wire width 8 output 5 \\q_x
  wire output 6 \\v_d
  wire output 7 \\v_x
end
";

    #[test]
    fn ports_are_read_in_order_for_the_named_module() {
        let p = rtlil_ports(GATE, "gate").unwrap();
        let names: Vec<_> = p
            .iter()
            .map(|p| (p.name.as_str(), p.dir, p.width))
            .collect();
        assert_eq!(
            names,
            [
                ("clk", Dir::In, 1),
                ("rst_n", Dir::In, 1),
                ("d", Dir::In, 8),
                ("q", Dir::Out, 8),
                ("v", Dir::Out, 1)
            ]
        );
        let e = rtlil_ports("module \\m\n  wire inout 1 \\z\nend\n", "m").unwrap_err();
        assert!(e.to_string().contains("inout"), "{e}");
    }

    #[test]
    fn declared_ranges_are_read_and_a_different_range_is_not_paired() {
        let text_a = "module \\m\n  wire width 4 offset 4 \\foo\n  wire width 8 upto \\bar\n  wire width 4 \\same\n  wire $x\nend\n";
        let r = wire_ranges(text_a, "m");
        assert_eq!(r["foo"], (4, false));
        assert_eq!(r["bar"], (0, true));
        assert_eq!(r["same"], (0, false));
        assert!(!r.contains_key("$x"));
        let text_b = "module \\gate\n  wire width 4 \\foo\n  wire width 8 \\bar\n  wire width 4 \\same\n  wire width 2 \\only_gate\nend\n";
        let m = range_mismatch((text_a, "m"), (text_b, "gate"));
        assert_eq!(m.into_iter().collect::<Vec<_>>(), ["bar", "foo"]);
        let text_c = text_a.replace("module \\m", "module \\gate");
        assert!(range_mismatch((text_a, "m"), (&text_c, "gate")).is_empty());
    }

    #[test]
    fn resets_have_a_level() {
        let r = parse_resets(&["rst_n=0".to_owned(), "go=1".to_owned()]).unwrap();
        assert_eq!(
            r[0],
            Reset {
                port: "rst_n".to_owned(),
                active_high: false
            }
        );
        assert!(r[1].active_high);
        assert!(parse_resets(&["rst_n".to_owned()]).is_err());
        assert!(parse_resets(&["rst_n=2".to_owned()]).is_err());
    }

    fn real() -> Vec<String> {
        vec!["q".to_owned(), "v".to_owned()]
    }

    fn miter() -> Wrapper {
        let gold = rtlil_ports(GOLD, "gold").unwrap();
        let gate = rtlil_ports(GATE, "gate").unwrap();
        let resets = parse_resets(&["rst_n=0".to_owned()]).unwrap();
        wrapper(&gold, &gate, &real(), &real(), &resets, &["clk".to_owned()]).unwrap()
    }

    #[test]
    fn the_wrapper_asserts_every_output_bit_and_resets_in_the_initial_state() {
        let w = miter();
        // 9 output bits, no state pairs, and the definedness assertion of each output bit.
        assert_eq!((w.bits.len(), w.n_outputs, w.n_proof), (18, 9, 9));
        assert_eq!(w.bits[9], w.bits[0]);
        assert!(
            w.text
                .contains("o9: assert (gold_x_0[0] || $initstate || rst_n == 1'b0);"),
            "{}",
            w.text
        );
        assert!(
            w.text
                .contains("o17: assert (gold_x_1[0] || $initstate || rst_n == 1'b0);"),
            "{}",
            w.text
        );
        assert_eq!(
            w.bits[0],
            OutputBit {
                port: "q".to_owned(),
                bit: 0
            }
        );
        assert_eq!(
            w.bits[8],
            OutputBit {
                port: "v".to_owned(),
                bit: 0
            }
        );
        assert!(
            w.text
                .contains("wire rst_n__r = $initstate ? 1'b0 : rst_n;"),
            "{}",
            w.text
        );
        assert!(
            w.text
                .contains("o8: assert (gold_x_1[0] || gold_d_1[0] == gate_1[0]);"),
            "{}",
            w.text
        );
        assert!(
            w.text
                .contains("gold g (.clk(clk), .rst_n(rst_n__r), .d(d), .q_d(gold_d_0)"),
            "{}",
            w.text
        );
        assert!(
            w.text
                .contains("gate t (.clk(clk), .rst_n(rst_n__r), .d(d), .q(gate_0)"),
            "{}",
            w.text
        );
        // The clock is a free input: it is not tied or reset.
        assert!(!w.text.contains("clk__r"));
    }

    #[test]
    fn an_active_high_reset_is_held_high_in_the_initial_state() {
        let gold = rtlil_ports(GOLD, "gold").unwrap();
        let gate = rtlil_ports(GATE, "gate").unwrap();
        let resets = parse_resets(&["rst_n=1".to_owned()]).unwrap();
        let w = wrapper(&gold, &gate, &real(), &real(), &resets, &[]).unwrap();
        assert!(
            w.text
                .contains("wire rst_n__r = $initstate ? 1'b1 : rst_n;"),
            "{}",
            w.text
        );
    }

    #[test]
    fn a_port_mismatch_is_an_error_with_the_port_named() {
        let gold = rtlil_ports(GOLD, "gold").unwrap();
        let gate = rtlil_ports(GATE, "gate").unwrap();
        let r = parse_resets(&["rst_n=0".to_owned()]).unwrap();
        let err = |g: &[Port], t: &[Port], r: &[Reset], c: &[&str]| {
            let c: Vec<String> = c.iter().map(|s| (*s).to_owned()).collect();
            wrapper(g, t, &real(), &real(), r, &c)
                .unwrap_err()
                .to_string()
        };
        let mut narrow = gate.clone();
        narrow[2].width = 4;
        assert!(
            err(&gold, &narrow, &r, &["clk"]).contains("input d is 8 bits in the RTL and 4 bits")
        );
        let mut extra = gate.clone();
        extra.push(Port {
            dir: Dir::In,
            name: "z".to_owned(),
            width: 1,
        });
        assert!(err(&gold, &extra, &r, &["clk"]).contains("input `z`"));
        assert!(err(&gold, &gate, &r, &["nope"]).contains("clock port `nope`"));
        let bad = parse_resets(&["d=0".to_owned()]).unwrap();
        assert!(err(&gold, &gate, &bad, &["clk"]).contains("reset port `d`"));
        let mut lost = gold.clone();
        lost.retain(|p| p.name != "v_x");
        assert!(err(&lost, &gate, &r, &["clk"]).contains("output `v`"));
    }

    #[test]
    fn an_output_of_the_rtl_that_the_netlist_only_has_as_a_register_is_an_error() {
        // The RTL has the output `q`; the netlist has no output `q` but a register named `q`
        // that the state probes expose. The probe must not stand in for the output.
        let gold = rtlil_ports(GOLD, "gold").unwrap();
        let mut gate = rtlil_ports(GATE, "gate").unwrap();
        gate.retain(|p| p.name != "v");
        let r = parse_resets(&["rst_n=0".to_owned()]).unwrap();
        let real = vec!["q".to_owned()];
        let gold_real = vec!["q".to_owned(), "v".to_owned()];
        let e = wrapper(&gold, &gate, &real, &gold_real, &r, &["clk".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("output `v`"), "{e}");
        // And the other way: an output of the netlist that the RTL does not list.
        let gate = rtlil_ports(GATE, "gate").unwrap();
        let e = wrapper(
            &gold,
            &gate,
            &gold_real,
            &real[..1],
            &r,
            &["clk".to_owned()],
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("netlist has an output `v`"), "{e}");
    }

    #[test]
    fn several_clocks_hold_the_reset_until_every_clock_has_ticked() {
        let gold = rtlil_ports(GOLD, "gold").unwrap();
        let mut gate = rtlil_ports(GATE, "gate").unwrap();
        let mut gold = gold;
        for ports in [&mut gold, &mut gate] {
            ports.push(Port {
                dir: Dir::In,
                name: "clk2".to_owned(),
                width: 1,
            });
        }
        let r = parse_resets(&["rst_n=0".to_owned()]).unwrap();
        let clocks = ["clk".to_owned(), "clk2".to_owned()];
        let w = wrapper(&gold, &gate, &real(), &real(), &r, &clocks).unwrap();
        assert!(
            w.text.contains("wire rst_n__r = sc_done ? rst_n : 1'b0;"),
            "{}",
            w.text
        );
        assert!(
            w.text.contains("wire [1:0] sc_clks = {clk2, clk};"),
            "{}",
            w.text
        );
        assert!(w.text.contains("always @($global_clock)"), "{}", w.text);
        assert!(!w.text.contains("$initstate ? "), "{}", w.text);
        // One clock: the reset is active in the first step only.
        assert!(
            w.text.contains("|| rst_n == 1'b0 || !sc_done);"),
            "{}",
            w.text
        );
        let one = wrapper(&gold, &gate, &real(), &real(), &r, &clocks[..1]).unwrap();
        assert!(!one.text.contains("sc_done"));
    }

    #[test]
    fn state_pair_names_are_the_q_nets_of_flops_and_latches() {
        let netlist = "module m();\n\
  sky130_fd_sc_hd__dfrtp_1 _1_ (\n    .CLK(clk),\n    .D(_2_),\n    .Q(\\u_core.csr_q [8]),\n    .RESET_B(rst)\n  );\n\
  sky130_fd_sc_hd__dfxtp_1 _3_ (\n    .CLK(clk),\n    .D(_4_),\n    .Q(state_q[1]),\n    .RESET_B(rst)\n  );\n\
  sky130_fd_sc_hd__dfxtp_1 _5_ (\n    .CLK(clk),\n    .D(_4_),\n    .Q(_6_)\n  );\n\
  sky130_fd_sc_hd__dlclkp_1 u_icg (\n    .CLK(clk),\n    .GATE(en),\n    .GCLK(gclk)\n  );\n\
  sky130_fd_sc_hd__nand2_1 _7_ (\n    .A(a),\n    .B(b),\n    .Y(q_not_a_flop)\n  );\n\
  sky130_fd_sc_hd__dfxtp_1 _8_ (\n    .CLK(clk),\n    .D(_4_),\n    .Q(state_q[0])\n  );\n\
endmodule\n";
        assert_eq!(probe_names(netlist), ["state_q", "u_core.csr_q"]);
    }

    #[test]
    fn select_arguments_skip_names_the_selection_would_read_and_are_never_empty() {
        let names = vec![
            "a.b_q".to_owned(),
            "r[3]".to_owned(),
            "x*y".to_owned(),
            "c".to_owned(),
        ];
        assert_eq!(
            select_args(&names, &["_d", "_x"]),
            "w:a.b_q_d w:a.b_q_x w:r?3?_d w:r?3?_x w:c_d w:c_x"
        );
        assert_eq!(select_args(&names, &[""]), "w:a.b_q w:r?3? w:c");
        assert_eq!(select_args(&[], &["_d"]), "w:sc_no_such_wire");
    }

    #[test]
    fn registers_are_wired_from_the_names_of_their_flops() {
        let flat = "module \\top\n  wire \\a.q_reg[1].Q\n  wire \\a.q_reg[3].Q\n  wire \\a.r_reg.Q\n  \
                    wire \\a.m_reg[0][1].Q\n  wire \\a.s__reg[5].Q\n  wire \\a.gone_reg[0].Q\n  \
                    wire \\a.taken_reg[0].Q\n  wire \\a.taken\n  wire \\a.c_reg.IQ\nend\n";
        let gold = wire_shapes(
            "module \\top\n  wire width 4 \\a.q\n  wire \\a.r\n  wire width 2 offset 4 \\a.s\n  \
             wire width 2 \\a.m\n  wire \\a.taken\nend\n",
            "top",
        );
        let w = register_wires(flat, "top", &gold);
        assert_eq!(w.names, ["a.m", "a.q", "a.r", "a.s"]);
        assert_eq!(w.bits, 5);
        // `gone` is not in the RTL, `taken` is a wire of the netlist already.
        assert_eq!(w.unpaired, 2);
        assert!(
            w.rtlil
                .contains("wire width 4 \\a.q\n  connect \\a.q [1] \\a.q_reg[1].Q\n")
        );
        assert!(w.rtlil.contains("connect \\a.q [3] \\a.q_reg[3].Q"));
        assert!(
            w.rtlil
                .contains("wire width 2 offset 4 \\a.s\n  connect \\a.s [1] \\a.s__reg[5].Q")
        );
        assert!(
            w.rtlil
                .contains("wire width 1 \\a.r\n  connect \\a.r [0] \\a.r_reg.Q")
        );
        let text = insert_in_module(flat, "top", &w.rtlil);
        assert!(text.trim_end().ends_with("end"));
        assert!(text.find("connect \\a.q [1]").unwrap() > text.find("a.c_reg.IQ").unwrap());
    }

    #[test]
    fn wires_with_the_same_name_and_range_on_both_sides_are_cut_points_except_ports() {
        let flat = "module \\top\n  wire width 3 \\u.same\n  wire width 3 \\u.range\n  \
                    wire width 2 \\u.only_gate\n  wire input 1 \\clk\n  wire output 2 \\q\n  \
                    wire width 2 \\u.f_reg.Q\n  wire \\$auto$1\nend\n";
        let gold = wire_shapes(
            "module \\top\n  wire width 3 \\u.same\n  wire width 4 \\u.range\n  \
             wire input 1 \\clk\n  wire output 2 \\q\n  wire width 2 \\u.f_reg.Q\nend\n",
            "top",
        );
        let w = register_wires(flat, "top", &gold);
        assert_eq!(w.shared, ["u.same"]);
    }

    #[test]
    fn a_wire_that_is_the_net_of_a_port_is_not_a_cut_point() {
        let flat = "module \\top\n  wire width 3 \\u.ok\n  wire width 3 \\u.in_alias\n  \
                    wire width 3 \\u.in_alias2\n  wire width 3 input 1 \\in\n  \
                    connect \\u.in_alias \\in\n  connect \\u.in_alias2 \\u.in_alias\nend\n";
        let gold = wire_shapes(
            "module \\top\n  wire width 3 \\u.ok\n  wire width 3 \\u.in_alias\n  \
             wire width 3 \\u.in_alias2\nend\n",
            "top",
        );
        let w = register_wires(flat, "top", &gold);
        assert_eq!(w.shared, ["u.ok"]);
    }

    #[test]
    fn two_flops_on_one_bit_of_a_register_are_not_paired() {
        // `foo_reg[0]` and `foo__reg[0]` name the bit 0 of `a.foo`; the scalar `m_reg[1]` and the
        // array element `m_reg[0][1]` both name the bit 1 of `a.m`. `ok_reg[0]` is alone.
        let flat = "module \\top\n  wire \\a.foo_reg[0].Q\n  wire \\a.foo__reg[0].Q\n  \
                    wire \\a.foo_reg[1].Q\n  wire \\a.m_reg[1].Q\n  wire \\a.m_reg[0][1].Q\n  \
                    wire \\a.ok_reg[0].Q\nend\n";
        let gold = wire_shapes(
            "module \\top\n  wire width 2 \\a.foo\n  wire width 2 \\a.m\n  wire width 1 \\a.ok\nend\n",
            "top",
        );
        let w = register_wires(flat, "top", &gold);
        // Only the lone flops are wired: bit 1 of foo and the bit of ok.
        assert_eq!(w.bits, 2, "{}", w.rtlil);
        assert!(w.rtlil.contains("connect \\a.foo [1] \\a.foo_reg[1].Q"));
        assert!(!w.rtlil.contains("foo__reg"));
        assert!(!w.rtlil.contains("m_reg"));
        assert!(w.rtlil.contains("connect \\a.ok [0] \\a.ok_reg[0].Q"));
        // No bit of a wire has two connects.
        let connects: Vec<&str> = w.rtlil.lines().filter(|l| l.contains("connect")).collect();
        let targets: BTreeSet<&str> = connects
            .iter()
            .map(|l| l.split(" \\").nth(1).unwrap_or(""))
            .collect();
        let bits: BTreeSet<String> = connects
            .iter()
            .map(|l| l.split(" \\").take(2).collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(bits.len(), connects.len());
        assert!(!targets.is_empty());
        assert_eq!(w.unpaired, 4);
    }

    #[test]
    fn a_descending_bit_of_an_ascending_register_is_placed_from_the_top() {
        let flat = "module \\top\n  wire \\q_reg[0].Q\nend\n";
        let gold = wire_shapes("module \\top\n  wire upto width 4 \\q\nend\n", "top");
        let w = register_wires(flat, "top", &gold);
        assert!(w.rtlil.contains("upto \\q"));
        assert!(w.rtlil.contains("connect \\q [3] \\q_reg[0].Q"));
    }

    #[test]
    fn identifiers_are_escaped_when_needed() {
        assert_eq!(verilog_id("a_b$1"), "a_b$1");
        assert_eq!(verilog_id("a.b"), "\\a.b ");
        assert_eq!(verilog_id("1a"), "\\1a ");
    }

    #[test]
    fn fields_are_filled_and_a_missing_one_is_named() {
        let t = "# {ignored}\nread {a}\nwrite {b}\n";
        let s = fill(t, &[("a", "x".to_owned()), ("b", "y".to_owned())]).unwrap();
        assert_eq!(s, "read x\nwrite y\n");
        let e = fill(t, &[("a", "x".to_owned())]).unwrap_err();
        assert!(e.to_string().contains("{b}"), "{e}");
    }

    #[test]
    fn the_aiger_header_gives_the_bad_and_constraint_counts() {
        assert_eq!(aiger_counts(b"aig 10 3 2 0 5 7\nrest"), Some((7, 0)));
        assert_eq!(aiger_counts(b"aig 10 3 2 0 5 7 2\nrest"), Some((7, 2)));
        assert_eq!(aiger_counts(b"aig 10 3 2 0 5\n"), None);
        assert_eq!(aiger_counts(b"xyz 1 1 1 1 1 1\n"), None);
    }

    #[test]
    fn assertion_labels_are_read_from_the_witness_map() {
        let j = r#"{"asserts": [["\\o12"], ["\\o3"]], "assumes": []}"#;
        assert_eq!(ywa_asserts(j).unwrap(), [12, 3]);
        assert!(ywa_asserts(r#"{"asserts": [["\\other"]]}"#).is_err());
        assert!(ywa_asserts("{}").is_err());
    }
}
