//! The pairing of the flops and ports of a netlist with the bits of a trace.
//!
//! One copy of the rule: the replay (`power.replay`) and the RTL trace step of the bench
//! (`bench timing-correlate --rtl-trace`) both call [`map_names`]. Flops are paired by the
//! register name rule (`sc_core::reg_name`: `<element>_reg[bit]` against the name of the RTL
//! register) and, for an array register that the trace holds as one packed vector, by the layout
//! of a packed array of IEEE 1800: element `e`, bit `b` of elements of `W` bits is bit
//! `e * W + b`, the outer range descending (`[E-1:0]`). The netlist alone does not say that the
//! range of the RTL array descended; the pairing by the layout is counted in [`Mapping::packed`]
//! and a note names that assumption ([`Mapping::diagnostics`]). Every flop, sequential cell,
//! trace bit and port bit ends in one class with a count and its first names; nothing is left
//! out. Each class has its own code.
//!
//! Assumptions of the name rule, stated on the design page: a flop holds the register's
//! polarity (a flop that synthesis inverted is replayed with the wrong value, and only the exact
//! check of the bench would see it); flops that share one register bit all take its value.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::reg_name::{self, Key};

use crate::codes::{
    RPL0001, RPL0025, RPL0026, RPL0027, RPL0028, RPL0029, RPL0030, RPL0031, RPL0032, RPL0033,
    RPL0034, RPL0035, RPL0036, RPL0037, RPL0038,
};

/// How many names a class keeps.
pub const FIRST: usize = 5;

/// A sequential cell that is none of the flops of the pairing: a latch, a clock gate, or a cell
/// with a clock and no next-state function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherSeq {
    /// The instance path of the netlist.
    pub name: String,
    /// What the library says it is (`latch`, `clock gate`, ...).
    pub kind: &'static str,
}

/// A bit of the trace below the design scope: its name without the scope, with the bit index
/// appended, and the variable it is a bit of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceBit {
    /// `i_ibex.i_ibex_top.u_ibex_core.id_stage_i.id_fsm_q[1]`.
    pub name: String,
    /// The width of the variable.
    pub width: u32,
    /// Whether the range of the variable is `[width-1:0]`, so a bit index is its position.
    pub zero_based: bool,
    /// The variable of the trace this bit belongs to (an index into `Wave::vars`).
    pub var: usize,
    /// The position of the bit in its variable, from the least significant bit.
    pub position: u32,
}

/// The classes of the pairing of the flops and ports of a netlist with the bits of a trace.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Mapping {
    /// The flops of the netlist.
    pub flops: usize,
    /// Flops paired by name with one trace bit.
    pub matched: usize,
    /// Flops of an array register (two indices) paired with a bit of the vector that the trace
    /// holds for it, by the packed-array layout of IEEE 1800: element `e`, bit `b` of elements of
    /// `W` bits is bit `e * W + b` (`rdata_q_reg[1][5]` is `rdata_q[37]` for `W` = 32).
    pub packed: Class,
    /// Every pair: the index of the flop and the index of the trace bit, flops in input order.
    pub pairs: Vec<(usize, usize)>,
    /// Flops whose register name more than one trace bit holds: no pair.
    pub ambiguous: Class,
    /// Flops that share a trace bit with another flop (a duplicated register): every one of them
    /// is paired and takes the value of the register. Counted in `matched` or `packed` too.
    pub duplicated: Class,
    /// Flops whose register is in the trace (another bit of the same stem is) but this bit is not.
    pub bit_absent: Class,
    /// Flops of an array register whose stem is in the trace as one vector, but the vector does
    /// not fit the layout: `E * W` differs from its width (an element or a bit of the register
    /// has no flop in any element), or its range is not `[width-1:0]`.
    pub array_unfit: Class,
    /// Flops whose register stem is not in the trace at all.
    pub register_absent: Class,
    /// Flops whose name is no register name (`<element>_reg` with integer indices).
    pub unreadable: Class,
    /// The sequential cells that are no flop of the library, by what the library says they are.
    pub other_seq: BTreeMap<&'static str, Class>,
    /// Bits of the trace below the design scope.
    pub trace_bits: usize,
    /// Trace bits paired with a flop (by name or by the layout).
    pub trace_matched: usize,
    /// Unpaired bits whose name more than one trace bit holds.
    pub trace_ambiguous: Class,
    /// Unpaired bits of a register that has other bits with a flop, constant in the window.
    pub bit_constant: Class,
    /// The same, with a toggle in the window.
    pub bit_toggles: Class,
    /// Unpaired bits of a register with flops, not yet split into constant and toggling by
    /// [`Mapping::split_unpaired`]: the indices into the trace bits.
    pub pending: Vec<usize>,
    /// Unpaired bits of a name ending in `_q` whose stem has no flop at all.
    pub register_named: Class,
    /// Every other unpaired trace bit: a wire, a port, a signal of a generate scope.
    pub not_register: Class,
    /// The ports of the top module of the netlist, as bits.
    pub ports: usize,
    /// Port bits with a bit of the same name in the scope of the design.
    pub ports_matched: usize,
    /// Every matched port bit: the index into `ports` and the index of the trace bit.
    pub port_pairs: Vec<(usize, usize)>,
    /// Port bits with no bit of that name in the scope.
    pub ports_unmatched: Class,
    /// Port bits whose name more than one bit directly in the scope holds: no pair.
    pub ports_ambiguous: Class,
}

/// A count and its first names.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Class {
    /// The members.
    pub n: usize,
    /// The first of them.
    pub first: Vec<String>,
}

impl Class {
    pub(crate) fn add(&mut self, name: &str) {
        self.n += 1;
        if self.first.len() < FIRST {
            self.first.push(name.to_owned());
        }
    }
}

/// The key of a flop instance path of the netlist (`/` between instances, the escape removed):
/// the dotted path and the indices, `None` when the last name is no `<register>_reg` with
/// integer indices (after the generate scopes inside it).
fn flop_key(inst: &str) -> Option<Key> {
    let inst = reg_name::unescape(inst);
    if !reg_name::is_flop_path(&inst) {
        return None;
    }
    reg_name::split(&sc_core::hier_name::respell(
        sc_core::hier_name::Form::Flat,
        sc_core::hier_name::Form::Sdc('.'),
        &inst,
    ))
}

/// What the trace holds for a stem with one index: the bits it has and the variable they are of.
#[derive(Default)]
struct Vector {
    bits: usize,
    width: u32,
    zero_based: bool,
    /// More than one variable (the widths differ).
    mixed: bool,
}

impl Vector {
    /// The vector is one variable `[width-1:0]` and every bit of it has one name.
    fn is_whole(&self) -> bool {
        !self.mixed && self.zero_based && self.bits == self.width as usize
    }
}

/// A flop of an array register that the trace holds as one vector, to be placed by the layout.
struct Pending {
    flop: usize,
    stem: String,
    element: i64,
    bit: i64,
}

/// The bit of the vector for the flop `(element, bit)` of an array register with `elements` and
/// `width` bits per element, when the vector has `total` bits: `None` when the numbers do not
/// fit.
fn layout_index(element: i64, bit: i64, elements: i64, width: i64, total: usize) -> Option<usize> {
    if element < 0 || bit < 0 || elements.checked_mul(width)? != i64::try_from(total).ok()? {
        return None;
    }
    usize::try_from(element * width + bit).ok()
}

/// Pairs the `flops` (instance paths of the netlist) and the port bits with the bits of the
/// trace by the register name rule and by the packed-array layout. `other` are the sequential
/// cells that are no flop.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the flops, the layout, the pairs and the classes of one pairing, in order"
)]
pub fn map_names(
    flops: &[String],
    other: &[OtherSeq],
    ports: &[String],
    bits: &[TraceBit],
) -> Mapping {
    let mut m = Mapping {
        flops: flops.len(),
        trace_bits: bits.len(),
        ports: ports.len(),
        ..Mapping::default()
    };
    for o in other {
        m.other_seq.entry(o.kind).or_default().add(&o.name);
    }
    // key -> the trace bits with it.
    let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
    let mut trace_key: Vec<Option<Key>> = Vec::with_capacity(bits.len());
    let mut vectors: HashMap<&str, Vector> = HashMap::new();
    for (i, b) in bits.iter().enumerate() {
        let k = reg_name::split(&b.name);
        if let Some(k) = &k {
            by_key.entry(k.clone()).or_default().push(i);
        }
        trace_key.push(k);
    }
    for (b, k) in bits.iter().zip(&trace_key) {
        let Some((stem, idx)) = k else { continue };
        if idx.len() == 1 {
            let v = vectors.entry(stem.as_str()).or_insert_with(|| Vector {
                width: b.width,
                zero_based: true,
                ..Vector::default()
            });
            v.bits += 1;
            v.mixed |= v.width != b.width;
            v.zero_based &= b.zero_based;
        }
    }
    let stems: HashSet<&str> = by_key.keys().map(|(s, _)| s.as_str()).collect();
    // The flops by the trace bit they pick, and the bit each flop picked.
    let mut claims: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut flop_stems: HashSet<String> = HashSet::new();
    let mut picked: Vec<Option<usize>> = vec![None; flops.len()];
    let mut by_layout: Vec<bool> = vec![false; flops.len()];
    let mut pending: Vec<Pending> = Vec::new();
    for (fi, inst) in flops.iter().enumerate() {
        let Some(key) = flop_key(inst) else {
            m.unreadable.add(inst);
            continue;
        };
        for k in reg_name::keys(&key) {
            flop_stems.insert(k.0);
        }
        let hit = reg_name::keys(&key).find_map(|k| by_key.get(&k).map(|v| (k, v)));
        match hit {
            Some((_, v)) if v.len() == 1 => {
                claims.entry(v[0]).or_default().push(fi);
                picked[fi] = Some(v[0]);
            }
            Some(_) => m.ambiguous.add(inst),
            None => {
                let vector = reg_name::keys(&key).find(|(s, _)| vectors.contains_key(s.as_str()));
                if let (2, Some((stem, _))) = (key.1.len(), vector) {
                    pending.push(Pending {
                        flop: fi,
                        stem,
                        element: key.1[0],
                        bit: key.1[1],
                    });
                } else if reg_name::keys(&key).any(|(s, _)| stems.contains(s.as_str())) {
                    m.bit_absent.add(inst);
                } else {
                    m.register_absent.add(inst);
                }
            }
        }
    }
    // The array registers: the elements and the bits per element are the largest indices of the
    // flops plus one.
    let mut dims: HashMap<&str, (i64, i64)> = HashMap::new();
    for p in &pending {
        let d = dims.entry(p.stem.as_str()).or_default();
        d.0 = d.0.max(p.element + 1);
        d.1 = d.1.max(p.bit + 1);
    }
    for p in &pending {
        let v = &vectors[p.stem.as_str()];
        let (elements, width) = dims[p.stem.as_str()];
        let hit = v
            .is_whole()
            .then(|| layout_index(p.element, p.bit, elements, width, v.bits))
            .flatten()
            .and_then(|pos| i64::try_from(pos).ok())
            .and_then(|pos| by_key.get(&(p.stem.clone(), vec![pos])));
        match hit {
            Some(t) if t.len() == 1 => {
                claims.entry(t[0]).or_default().push(p.flop);
                picked[p.flop] = Some(t[0]);
                by_layout[p.flop] = true;
            }
            Some(_) => m.ambiguous.add(&flops[p.flop]),
            None => m.array_unfit.add(&flops[p.flop]),
        }
    }
    let paired = pair_flops(&mut m, flops, &picked, &by_layout, &claims, bits.len());
    classify_trace(&mut m, bits, &trace_key, &by_key, &paired, &flop_stems);
    match_ports(&mut m, ports, bits);
    m
}

/// Pairs every flop with the trace bit it picked. Flops that picked one bit (a register that
/// synthesis duplicated) are all paired with it and counted in `duplicated`. Returns which trace
/// bits are paired.
fn pair_flops(
    m: &mut Mapping,
    flops: &[String],
    picked: &[Option<usize>],
    by_layout: &[bool],
    claims: &HashMap<usize, Vec<usize>>,
    n_bits: usize,
) -> Vec<bool> {
    let mut paired = vec![false; n_bits];
    for (fi, p) in picked.iter().enumerate() {
        let Some(ti) = *p else { continue };
        if by_layout[fi] {
            m.packed.add(&flops[fi]);
        } else {
            m.matched += 1;
        }
        if claims[&ti].len() > 1 {
            m.duplicated.add(&flops[fi]);
        }
        m.pairs.push((fi, ti));
        paired[ti] = true;
    }
    m.trace_matched = paired.iter().filter(|p| **p).count();
    paired
}

/// Puts every unpaired bit of the trace in one class. The bits of a register with flops wait in
/// `pending` for their toggles.
fn classify_trace(
    m: &mut Mapping,
    bits: &[TraceBit],
    trace_key: &[Option<Key>],
    by_key: &HashMap<Key, Vec<usize>>,
    paired: &[bool],
    flop_stems: &HashSet<String>,
) {
    for (i, b) in bits.iter().enumerate() {
        if paired[i] {
            continue;
        }
        let key = trace_key[i].as_ref();
        let stem = key.map(|(s, _)| s.as_str());
        let has_flop_stem = stem.is_some_and(|s| flop_stems.contains(s));
        let leaf_q = stem
            .and_then(|s| s.rsplit('.').next())
            .is_some_and(|l| l.ends_with("_q"));
        let shared = key.is_some_and(|k| by_key[k].len() > 1);
        if shared {
            m.trace_ambiguous.add(&b.name);
        } else if has_flop_stem {
            m.pending.push(i);
        } else if leaf_q {
            m.register_named.add(&b.name);
        } else {
            m.not_register.add(&b.name);
        }
    }
}

impl Mapping {
    /// Splits the bits in `pending` into constant and toggling, by their `toggles` (in the order
    /// of `pending`, from [`crate::trace::bit_toggles`]).
    pub fn split_unpaired(&mut self, bits: &[TraceBit], toggles: &[u64]) {
        debug_assert_eq!(
            self.pending.len(),
            toggles.len(),
            "one toggle count per pending bit"
        );
        for (&i, &t) in std::mem::take(&mut self.pending).iter().zip(toggles) {
            if t == 0 {
                self.bit_constant.add(&bits[i].name);
            } else {
                self.bit_toggles.add(&bits[i].name);
            }
        }
    }
}

/// Pairs the port bits with the bit of the same name directly in the scope of the design, and
/// counts the others with their first names. A name that more than one bit holds pairs none.
fn match_ports(m: &mut Mapping, ports: &[String], bits: &[TraceBit]) {
    let mut direct: HashMap<&str, Option<usize>> = HashMap::new();
    for (i, b) in bits.iter().enumerate() {
        if b.name.contains('.') {
            continue;
        }
        direct
            .entry(b.name.as_str())
            .and_modify(|e| *e = None)
            .or_insert(Some(i));
    }
    for (pi, p) in ports.iter().enumerate() {
        match direct.get(p.as_str()) {
            Some(Some(ti)) => {
                m.ports_matched += 1;
                m.port_pairs.push((pi, *ti));
            }
            Some(None) => m.ports_ambiguous.add(p),
            None => m.ports_unmatched.add(p),
        }
    }
}

/// A diagnostic of a class: the count and the first names, `None` for an empty class.
fn class_diag(code: sc_api::diag::Code, c: &Class, what: &str) -> Option<Diagnostic> {
    (c.n > 0).then(|| {
        Diagnostic::new(
            code,
            format!("{} {what}; the first: {}", c.n, c.first.join(", ")),
        )
    })
}

impl Mapping {
    /// The text of the report: every class with its count and first names.
    #[must_use]
    pub fn render(&self) -> String {
        let mut s = String::new();
        let class = |s: &mut String, what: &str, c: &Class| {
            let _ = writeln!(s, "  {what}: {}", c.n);
            if !c.first.is_empty() {
                let _ = writeln!(s, "    first: {}", c.first.join(", "));
            }
        };
        let _ = writeln!(s, "netlist flops: {}", self.flops);
        let _ = writeln!(s, "  matched by name to one trace bit: {}", self.matched);
        class(
            &mut s,
            "paired by the packed-array layout (element * width + bit)",
            &self.packed,
        );
        class(
            &mut s,
            "sharing a trace bit with another flop (all paired)",
            &self.duplicated,
        );
        class(&mut s, "ambiguous name (no pair)", &self.ambiguous);
        class(
            &mut s,
            "register in the trace, this bit not",
            &self.bit_absent,
        );
        class(
            &mut s,
            "array register in the trace as one vector that does not fit the layout",
            &self.array_unfit,
        );
        class(&mut s, "register not in the trace", &self.register_absent);
        class(&mut s, "name is no register name", &self.unreadable);
        let _ = writeln!(
            s,
            "other sequential cells (no flop): {}",
            self.other_seq.values().map(|c| c.n).sum::<usize>()
        );
        for (kind, c) in &self.other_seq {
            class(&mut s, kind, c);
        }
        let _ = writeln!(s, "trace bits below the design: {}", self.trace_bits);
        let _ = writeln!(s, "  matched to a flop: {}", self.trace_matched);
        class(
            &mut s,
            "name held by more than one bit (no pair)",
            &self.trace_ambiguous,
        );
        class(
            &mut s,
            "bit of a register with flops, no flop, constant in the window",
            &self.bit_constant,
        );
        class(
            &mut s,
            "bit of a register with flops, no flop, toggles in the window",
            &self.bit_toggles,
        );
        class(
            &mut s,
            "named `*_q`, no flop of that register",
            &self.register_named,
        );
        class(
            &mut s,
            "no register name (wires, ports, generate signals)",
            &self.not_register,
        );
        let _ = writeln!(s, "ports of the top module: {} bits", self.ports);
        let _ = writeln!(s, "  matched to a trace bit: {}", self.ports_matched);
        class(&mut s, "no bit of that name", &self.ports_unmatched);
        class(
            &mut s,
            "name held by more than one bit (no pair)",
            &self.ports_ambiguous,
        );
        s
    }

    /// The diagnostics of the pairing, one per non-empty class, in the order of the codes.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if self.packed.n > 0 {
            out.push(Diagnostic::new(
                RPL0001,
                format!(
                    "{} flops of array registers are paired with their trace vector by the \
                     packed-array layout (element * width + bit), which assumes that the outer \
                     range of the RTL array descends (`[E-1:0]`): the netlist does not keep the \
                     range, and no elaborated RTL is consulted (first: {})",
                    self.packed.n,
                    self.packed.first.join(", ")
                ),
            ));
        }
        out.extend(class_diag(
            RPL0025,
            &self.duplicated,
            "flops share a register bit with another flop and take its value",
        ));
        out.extend(class_diag(
            RPL0026,
            &self.ambiguous,
            "flops have a register name that more than one trace bit holds and get no pair",
        ));
        out.extend(class_diag(
            RPL0027,
            &self.bit_absent,
            "flops are of a register that is in the trace without this bit and get no pair",
        ));
        out.extend(class_diag(
            RPL0028,
            &self.array_unfit,
            "flops are of an array register whose trace vector does not fit the packed-array layout and get no pair",
        ));
        out.extend(class_diag(
            RPL0029,
            &self.register_absent,
            "flops are of a register that is not in the trace and get no pair",
        ));
        out.extend(class_diag(
            RPL0030,
            &self.unreadable,
            "flops have no register name and get no pair",
        ));
        let other: usize = self.other_seq.values().map(|c| c.n).sum();
        if other > 0 {
            let kinds: Vec<String> = self
                .other_seq
                .iter()
                .map(|(k, c)| format!("{} {k} ({})", c.n, c.first.join(", ")))
                .collect();
            out.push(Diagnostic::new(
                RPL0031,
                format!(
                    "{other} sequential cells are no flop and are not paired: {}",
                    kinds.join("; ")
                ),
            ));
        }
        out.extend(class_diag(
            RPL0032,
            &self.trace_ambiguous,
            "trace bits have a name that more than one bit holds and are paired with no flop",
        ));
        out.extend(class_diag(
            RPL0033,
            &self.bit_constant,
            "trace bits are of a register with flops, have no flop and do not change in the window",
        ));
        out.extend(class_diag(
            RPL0034,
            &self.bit_toggles,
            "trace bits are of a register with flops, have no flop and change in the window",
        ));
        out.extend(class_diag(
            RPL0035,
            &self.register_named,
            "trace bits are named `*_q` and have no flop of that register",
        ));
        out.extend(class_diag(
            RPL0036,
            &self.not_register,
            "trace bits are no register (wires, ports, generate signals)",
        ));
        out.extend(class_diag(
            RPL0037,
            &self.ports_unmatched,
            "port bits have no bit of that name in the scope of the trace",
        ));
        out.extend(class_diag(
            RPL0038,
            &self.ports_ambiguous,
            "port bits have a name that more than one bit of the trace holds and get no pair",
        ));
        out
    }
}
