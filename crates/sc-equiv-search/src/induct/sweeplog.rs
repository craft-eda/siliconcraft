//! The log of the sweep calls, the dump of a swept graph and the probe that re-solves the
//! pairs the sweep left open (diagnostics only: nothing here changes what a sweep does).
//!
//! A sink of [`super::Progress`] gets one [`SweepCall`] per solver call of the sweep, as the
//! call ends, and one [`SweepEnd`] when a sweep ends, with the swept graph and the pairs whose
//! call ran out of conflicts. The sink does the file work; this module only makes the rows
//! ([`SweepCall::tsv_line`]) and the dump ([`write_dump`], [`parse_dump`]). Without a sink the
//! sweep makes none of it. With one, the memory is the exhausted pairs of one sweep (40 bytes
//! each) and the node masks of its region; a row is written and dropped.
//!
//! The probe ([`probe`]) takes a parsed dump and solves each exhausted pair again on the final
//! graph, once per limit, each in a solver of its own (so the answer does not depend on the
//! calls before it, which the real call did). The pairs run in parallel, the one with the most
//! solver variables at its real call first, and each worker thread keeps one table of the size of
//! the graph for all its pairs, so the memory is the threads times that table plus one solver.
//! The rows are in the order of the pairs and the limits, at any thread count.

use std::collections::HashMap;
use std::io::{self, Write};

use sc_core::hier_name::{Form, HierPath};

use super::step::{GNode, Leaf, NONE, probe_pair};

/// The nodes of a cone counted for a row: the count stops here.
pub const CONE_CAP: u32 = 1 << 14;

/// Whether a call was of the class of the node or of the guarded search.
pub const KIND_NAMES: [&str; 2] = ["class", "guarded"];

/// The names of the outcomes of a call.
pub const OUTCOME_NAMES: [&str; 3] = ["unsat", "sat", "exhausted"];

/// One solver call of the sweep.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SweepCall {
    /// The loop, as in `RoundProgress::loop_no`.
    pub loop_no: u32,
    /// The round of the loop from 1.
    pub round: u32,
    /// Whether the sweep is of the reset step of round 1.
    pub reset: bool,
    /// The node of the region that the call is for (the later node of the pair).
    pub node: u32,
    /// The node of the region it was compared with (the head of its class, or the earlier
    /// node of the guarded pair).
    pub head: u32,
    /// `class` or `guarded`.
    pub kind: &'static str,
    /// `unsat`, `sat` or `exhausted`.
    pub outcome: &'static str,
    /// The conflicts the call used.
    pub conflicts: u64,
    /// The variables of the solver at the call.
    pub vars: u32,
    /// The AND nodes of the cone of the node in the swept graph, at most [`CONE_CAP`].
    pub cone_own: u32,
    /// The same for the node it was compared with.
    pub cone_target: u32,
    /// The sides of the two nodes (see [`sides_label`]): `const` (the head is the constant),
    /// `leaf` (the head is a leaf), `gold-gold`, `impl-impl`, `gold-impl` or `mixed`.
    pub sides: &'static str,
    /// How many of the two fanins of the node were merged into another node (0, 1 or 2).
    pub fanins_merged: u8,
    /// The calls since the solver was made again.
    pub since_recycle: u64,
    /// The scopes the two cones read their registers from (see [`ScopeTable::label`]): the longest
    /// top scopes per side with their leaf counts, `-` for a side without.
    pub region: String,
}

/// The header line of the rows of [`SweepCall::tsv_line`].
pub const TSV_HEADER: &str = "loop\tround\treset\tnode\thead\tkind\toutcome\tconflicts\tvars\tcone_own\tcone_target\tsides\tfanins_merged\tsince_recycle\tregion\n";

impl SweepCall {
    /// The row as a line of tab separated values, with the newline.
    #[must_use]
    pub fn tsv_line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.loop_no,
            self.round,
            u8::from(self.reset),
            self.node,
            self.head,
            self.kind,
            self.outcome,
            self.conflicts,
            self.vars,
            self.cone_own,
            self.cone_target,
            self.sides,
            self.fanins_merged,
            self.since_recycle,
            self.region
        )
    }
}

/// The label of the sides of a pair, from the side masks of the cones of its two nodes (bit 0:
/// the cone reads a gold latch, bit 1: an impl latch; a leaf of a merged latch class has the
/// sides of all its members, so a merged gold and impl pair is both).
///
/// - `const`: the head is the constant 0 (a class of constants).
/// - `leaf`: the head is a leaf.
/// - `gold-gold` and `impl-impl`: both cones read that side only.
/// - `gold-impl`: any other pair of cones that read a latch each: a cone of one side and a cone
///   of the other, or a cone that reads a merged class (so both sides) against any. After the
///   merge of the latch classes a pair that a call asks about is a cross pair when both cones
///   read merged leaves, which is the usual case.
/// - `mixed`: a cone that reads no latch (inputs only).
#[must_use]
pub fn sides_label(head_const: bool, head_leaf: bool, own: u8, head: u8) -> &'static str {
    if head_const {
        "const"
    } else if head_leaf {
        "leaf"
    } else {
        match (own, head) {
            (1, 1) => "gold-gold",
            (2, 2) => "impl-impl",
            (0, _) | (_, 0) => "mixed",
            _ => "gold-impl",
        }
    }
}

/// No scope: a latch without a name, or no latch read.
pub const NO_SCOPE: u32 = u32::MAX;

/// The instance paths of the register names of the latches of the search AIG, as one tree of
/// segments: the scope of a name is its path less its last segment (the register), read with
/// [`HierPath`] and the separator `.`. A scope is a node of the tree (0 is the top), so the
/// common prefix of two scopes is their lowest common ancestor and a call counts a leaf in
/// `O(depth)`. Built once per run with the log on, in the order of the latches.
#[derive(Default, Debug)]
pub struct ScopeTable {
    parent: Vec<u32>,
    depth: Vec<u32>,
    seg: Vec<Box<str>>,
    latch: Vec<u32>,
}

impl ScopeTable {
    /// The table of the names of the latches, by latch index (an empty name has no scope).
    #[must_use]
    pub fn new(names: &[String]) -> ScopeTable {
        let mut t = ScopeTable {
            parent: vec![0],
            depth: vec![0],
            seg: vec![Box::from("")],
            latch: Vec::with_capacity(names.len()),
        };
        let mut child: HashMap<(u32, String), u32> = HashMap::new();
        for name in names {
            let at = if name.is_empty() {
                NO_SCOPE
            } else {
                let path =
                    HierPath::parse(Form::Sdc('.'), name).unwrap_or_else(|_| HierPath::root());
                let segs: Vec<&str> = path.segments().collect();
                let mut at = 0u32;
                for s in segs.iter().take(segs.len().saturating_sub(1)) {
                    at = *child.entry((at, (*s).to_owned())).or_insert_with(|| {
                        let id = u32::try_from(t.parent.len()).unwrap_or(u32::MAX);
                        t.parent.push(at);
                        t.depth.push(t.depth[at as usize] + 1);
                        t.seg.push(Box::from(*s));
                        id
                    });
                }
                at
            };
            t.latch.push(at);
        }
        t
    }

    /// The scope of latch `i`, [`NO_SCOPE`] when it has no name.
    #[must_use]
    pub fn latch(&self, i: u32) -> u32 {
        self.latch.get(i as usize).copied().unwrap_or(NO_SCOPE)
    }

    /// The longest common prefix of two scopes ([`NO_SCOPE`] is the identity).
    #[must_use]
    pub fn common(&self, mut a: u32, mut b: u32) -> u32 {
        if a == NO_SCOPE {
            return b;
        }
        if b == NO_SCOPE {
            return a;
        }
        while a != b {
            if self.depth[a as usize] >= self.depth[b as usize] {
                a = self.parent[a as usize];
            } else {
                b = self.parent[b as usize];
            }
        }
        a
    }

    /// The segments of a scope joined with `.`; `<top>` for the top of the design.
    fn render(&self, mut at: u32) -> String {
        if at == 0 {
            return "<top>".to_owned();
        }
        let mut rev = Vec::new();
        while at != 0 {
            rev.push(&*self.seg[at as usize]);
            at = self.parent[at as usize];
        }
        rev.reverse();
        rev.join(".")
    }

    /// The number of scopes (the size of a per-scope count array).
    #[must_use]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Whether the table has only the top scope.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.len() <= 1
    }

    /// The ancestor of scope `s` at depth `d` (`s` itself when it is not deeper).
    #[must_use]
    pub fn at_depth(&self, mut s: u32, d: u32) -> u32 {
        while self.depth[s as usize] > d {
            s = self.parent[s as usize];
        }
        s
    }

    /// The `region` column: per side the scopes (to depth [`REGION_DEPTH`]) that hold most
    /// of the register leaves the two cones read, as `gold:<scope>=<n>,..;n=<total>|impl:..`.
    /// `counts` is per side the `(scope, leaves)` pairs; the top [`REGION_TOP`] by count, ties
    /// by scope name, are written and `n` is the leaves of the side (`-` for a side without).
    #[must_use]
    pub fn label(&self, counts: [&[(u32, u32)]; 2]) -> String {
        let side = |name: &str, c: &[(u32, u32)]| {
            if c.is_empty() {
                return format!("{name}:-");
            }
            let total: u64 = c.iter().map(|&(_, n)| u64::from(n)).sum();
            let mut v: Vec<(u32, String)> = c.iter().map(|&(s, n)| (n, self.render(s))).collect();
            v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let top: Vec<String> = v
                .iter()
                .take(REGION_TOP)
                .map(|(n, r)| format!("{r}={n}"))
                .collect();
            format!("{name}:{};n={total}", top.join(","))
        };
        format!("{}|{}", side("gold", counts[0]), side("impl", counts[1]))
    }
}

/// The depth of the scopes the `region` column counts leaves by.
pub const REGION_DEPTH: u32 = 2;

/// The scopes per side the `region` column lists.
pub const REGION_TOP: usize = 3;

/// A pair whose call ran out of conflicts: literals of the swept graph.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExhaustedPair {
    /// The two literals compared.
    pub x: u32,
    /// See `x`.
    pub y: u32,
    /// The guard (the call is under guard 0), `u32::MAX` for none.
    pub e: u32,
    /// The node of the region and the one it was compared with.
    pub node: u32,
    /// See `node`.
    pub head: u32,
    /// 0 for a class call, 1 for a guarded one.
    pub kind: u8,
    /// The variables of the solver at the call.
    pub vars: u32,
    /// The conflicts the call used.
    pub conflicts: u64,
    /// The conflict limit of the call (a class call, a guarded call under the x rail of its own
    /// gold node and one under a rail from its fanout have different limits). 0 in a dump of
    /// format 1, which did not record it.
    pub limit: u64,
}

/// A sweep ended: its swept graph and its open pairs.
pub struct SweepEnd<'e> {
    /// The loop, as in `RoundProgress::loop_no`.
    pub loop_no: u32,
    /// The round of the loop from 1.
    pub round: u32,
    /// Whether the sweep is of the reset step of round 1.
    pub reset: bool,
    /// Whether the sweep ran to its end (else a stop cut it).
    pub complete: bool,
    /// The conflicts of a class call.
    pub limit: u64,
    /// The conflicts of a call of a pair under its own x rail.
    pub item_conflicts: u64,
    pub(super) nodes: &'e [GNode],
    /// The pairs whose call ran out of conflicts, in the order of the calls.
    pub pairs: &'e [ExhaustedPair],
}

/// What a sink of the sweep log gets.
pub enum SweepEvent<'e> {
    /// A call ended.
    Call(&'e SweepCall),
    /// A sweep ended.
    End(&'e SweepEnd<'e>),
}

const MAGIC: &[u8; 8] = b"SCSWEEP\0";
/// The format of the dumps written. Format 1 (no limit per pair, 33 bytes a pair) is still read.
const VERSION: u32 = 2;
/// The bytes of a node and of a pair in a dump (a pair of format 1: 33).
const NODE_BYTES: u64 = 9;
const PAIR_BYTES: u64 = 41;
const PAIR_BYTES_V1: u64 = 33;
/// The name that a dump gives its maker. The build does not stamp a commit.
const PRODUCER: &str = concat!("sc-equiv-search ", env!("CARGO_PKG_VERSION"));

/// Writes the dump of a sweep: the header (format version, the limits that decide the sweep,
/// the maker), the graph as raw nodes (a tag, then two words: 0 zero, 1 latch leaf, 2 frame-0
/// input leaf, 3 frame-1 input leaf with the index in the first word, 4 and with the two
/// literals) and the open pairs.
///
/// # Errors
///
/// The error of the writer.
pub fn write_dump(end: &SweepEnd<'_>, w: &mut impl Write) -> io::Result<()> {
    write_dump_version(end, w, VERSION)
}

/// [`write_dump`] in format `version` (1 or 2; the tests write 1).
fn write_dump_version(end: &SweepEnd<'_>, w: &mut impl Write, version: u32) -> io::Result<()> {
    w.write_all(MAGIC)?;
    w.write_all(&version.to_le_bytes())?;
    w.write_all(&end.loop_no.to_le_bytes())?;
    w.write_all(&end.round.to_le_bytes())?;
    let flags = u32::from(end.reset) | u32::from(end.complete) << 1;
    w.write_all(&flags.to_le_bytes())?;
    w.write_all(&end.limit.to_le_bytes())?;
    w.write_all(&end.item_conflicts.to_le_bytes())?;
    let p = PRODUCER.as_bytes();
    w.write_all(&u16::try_from(p.len()).unwrap_or(0).to_le_bytes())?;
    w.write_all(p)?;
    w.write_all(&(end.nodes.len() as u64).to_le_bytes())?;
    for n in end.nodes {
        let (tag, a, b) = match *n {
            GNode::Zero => (0u8, 0, 0),
            GNode::Leaf(Leaf::Latch(i)) => (1, i, 0),
            GNode::Leaf(Leaf::In0(i)) => (2, i, 0),
            GNode::Leaf(Leaf::In1(i)) => (3, i, 0),
            GNode::And(a, b) => (4, a, b),
        };
        w.write_all(&[tag])?;
        w.write_all(&a.to_le_bytes())?;
        w.write_all(&b.to_le_bytes())?;
    }
    w.write_all(&(end.pairs.len() as u64).to_le_bytes())?;
    for p in end.pairs {
        for v in [p.x, p.y, p.e, p.node, p.head] {
            w.write_all(&v.to_le_bytes())?;
        }
        w.write_all(&[p.kind])?;
        w.write_all(&p.vars.to_le_bytes())?;
        w.write_all(&p.conflicts.to_le_bytes())?;
        if version >= 2 {
            w.write_all(&p.limit.to_le_bytes())?;
        }
    }
    Ok(())
}

/// Why a dump is refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DumpError {
    /// The file ends inside a field.
    Truncated,
    /// It does not start with the magic bytes.
    BadMagic,
    /// A format version this reader does not know (1 and 2 are read).
    BadVersion(u32),
    /// A count that is larger than the rest of the file can hold.
    Count,
    /// The text of the maker is not UTF-8.
    Text,
    /// A node that is not a node of the format (its index).
    BadNode(u64),
    /// A pair that names a node outside the graph, or a kind that is not 0 or 1 (its index).
    BadPair(u64),
    /// Bytes after the last pair.
    Trailing,
}

impl std::fmt::Display for DumpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DumpError::Truncated => f.write_str("the dump ends inside a field"),
            DumpError::BadMagic => f.write_str("not a sweep dump (wrong magic bytes)"),
            DumpError::BadVersion(v) => {
                write!(f, "dump format version {v} is not 1 or {VERSION}")
            }
            DumpError::Count => f.write_str("a count is larger than the rest of the dump"),
            DumpError::Text => f.write_str("the maker text of the dump is not UTF-8"),
            DumpError::BadNode(i) => write!(f, "node {i} of the dump is not valid"),
            DumpError::BadPair(i) => write!(f, "pair {i} of the dump is not valid"),
            DumpError::Trailing => f.write_str("bytes after the last pair of the dump"),
        }
    }
}

impl std::error::Error for DumpError {}

/// A parsed dump.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Dump {
    /// The loop of the sweep.
    pub loop_no: u32,
    /// The round of the sweep.
    pub round: u32,
    /// Whether it was the reset step of round 1.
    pub reset: bool,
    /// Whether the sweep ran to its end.
    pub complete: bool,
    /// The conflicts of a class call.
    pub limit: u64,
    /// The conflicts of a pair under its own x rail.
    pub item_conflicts: u64,
    /// The maker.
    pub producer: String,
    pub(super) nodes: Vec<GNode>,
    /// The open pairs.
    pub pairs: Vec<ExhaustedPair>,
}

impl Dump {
    /// The nodes of the swept graph.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

/// The memory of a parsed dump against its bytes: a node takes 9 bytes in the file and 12 in
/// memory, a pair 41 (33 in format 1) and 48, so the reader allocates at most 12/9 (about 1.33)
/// times the size of the file, whatever the counts of the file say.
struct Cur<'a> {
    b: &'a [u8],
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DumpError> {
        if self.b.len() < n {
            return Err(DumpError::Truncated);
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Ok(h)
    }

    fn u8(&mut self) -> Result<u8, DumpError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, DumpError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, DumpError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, DumpError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    /// A count of records of `size` bytes: at most what the rest holds, so no allocation
    /// is larger than the file.
    fn count(&mut self, size: u64) -> Result<usize, DumpError> {
        let n = self.u64()?;
        match n.checked_mul(size) {
            Some(bytes) if bytes <= self.b.len() as u64 => {
                usize::try_from(n).map_err(|_| DumpError::Count)
            }
            _ => Err(DumpError::Count),
        }
    }
}

/// Reads a dump. It never panics and never allocates by a count of the file beyond the size
/// of the file.
///
/// # Errors
///
/// A [`DumpError`] for a file that is not a dump of this version, is cut off, or whose nodes
/// and pairs do not make a graph.
#[allow(
    clippy::many_single_char_names,
    reason = "the fields of a record and the literals of a pair"
)]
pub fn parse_dump(bytes: &[u8]) -> Result<Dump, DumpError> {
    let mut c = Cur { b: bytes };
    if c.take(8)? != MAGIC {
        return Err(DumpError::BadMagic);
    }
    let v = c.u32()?;
    if v != 1 && v != VERSION {
        return Err(DumpError::BadVersion(v));
    }
    let pair_bytes = if v == 1 { PAIR_BYTES_V1 } else { PAIR_BYTES };
    let loop_no = c.u32()?;
    let round = c.u32()?;
    let flags = c.u32()?;
    let limit = c.u64()?;
    let item_conflicts = c.u64()?;
    let plen = usize::from(c.u16()?);
    let producer = std::str::from_utf8(c.take(plen)?)
        .map_err(|_| DumpError::Text)?
        .to_owned();
    let n = c.count(NODE_BYTES)?;
    let mut nodes = Vec::with_capacity(n);
    for k in 0..n {
        let tag = c.u8()?;
        let (a, b) = (c.u32()?, c.u32()?);
        let bad = || DumpError::BadNode(k as u64);
        let below = |l: u32| ((l >> 1) as usize) < k;
        nodes.push(match tag {
            0 if k == 0 && a == 0 && b == 0 => GNode::Zero,
            1 if b == 0 => GNode::Leaf(Leaf::Latch(a)),
            2 if b == 0 => GNode::Leaf(Leaf::In0(a)),
            3 if b == 0 => GNode::Leaf(Leaf::In1(a)),
            4 if below(a) && below(b) => GNode::And(a, b),
            _ => return Err(bad()),
        });
    }
    if !matches!(nodes.first(), Some(GNode::Zero)) {
        return Err(DumpError::BadNode(0));
    }
    let m = c.count(pair_bytes)?;
    let mut pairs = Vec::with_capacity(m);
    for i in 0..m {
        let (x, y, e) = (c.u32()?, c.u32()?, c.u32()?);
        let (node, head) = (c.u32()?, c.u32()?);
        let kind = c.u8()?;
        let vars = c.u32()?;
        let conflicts = c.u64()?;
        let limit = if v == 1 { 0 } else { c.u64()? };
        let inside = |l: u32| ((l >> 1) as usize) < n;
        if !inside(x) || !inside(y) || (e != NONE && !inside(e)) || kind > 1 {
            return Err(DumpError::BadPair(i as u64));
        }
        pairs.push(ExhaustedPair {
            x,
            y,
            e,
            node,
            head,
            kind,
            vars,
            conflicts,
            limit,
        });
    }
    if !c.b.is_empty() {
        return Err(DumpError::Trailing);
    }
    Ok(Dump {
        loop_no,
        round,
        reset: flags & 1 == 1,
        complete: flags & 2 == 2,
        limit,
        item_conflicts,
        producer,
        nodes,
        pairs,
    })
}

/// One answer of the probe: a pair solved again at a limit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProbeRow {
    /// The index of the pair in the dump.
    pub pair: u32,
    /// The node of the region and the one it was compared with.
    pub node: u32,
    /// See `node`.
    pub head: u32,
    /// `class` or `guarded`.
    pub kind: &'static str,
    /// The conflicts of the real call (it ran out of them).
    pub real_conflicts: u64,
    /// The conflict limit of the real call (0: not recorded).
    pub real_limit: u64,
    /// The limit of this answer.
    pub limit: u64,
    /// `unsat`, `sat`, `exhausted` or `stopped`.
    pub outcome: &'static str,
    /// The conflicts the call used.
    pub conflicts: u64,
}

/// The header line of [`ProbeRow::tsv_line`].
pub const PROBE_HEADER: &str =
    "pair\tnode\thead\tkind\treal_conflicts\treal_limit\tlimit\toutcome\tconflicts\n";

impl ProbeRow {
    /// The row as a line of tab separated values, with the newline.
    #[must_use]
    pub fn tsv_line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.pair,
            self.node,
            self.head,
            self.kind,
            self.real_conflicts,
            self.real_limit,
            self.limit,
            self.outcome,
            self.conflicts
        )
    }
}

/// Solves each open pair of `dump` again at each of `limits`, in a fresh solver per pair and
/// limit. The rows are in the order of the pairs, then of the limits. The pairs run in
/// parallel in the pool of the caller, the one with the most variables at its real call first
/// (the cost of a pair is the size of its cones, which the variables of its call measure);
/// each worker thread reuses one table of the nodes of the graph for its pairs. The rows are
/// the same at any thread count. Memory: per thread one table of the nodes of the graph and
/// one solver.
#[must_use]
pub fn probe(dump: &Dump, limits: &[u64]) -> Vec<ProbeRow> {
    let ids: Vec<usize> = (0..dump.pairs.len()).collect();
    let done = sc_kernel::try_map_costed(
        &ids,
        |&i| u64::from(dump.pairs[i].vars),
        |_, &i| {
            let p = &dump.pairs[i];
            let rows: Vec<ProbeRow> = limits
                .iter()
                .map(|&limit| {
                    let (outcome, conflicts) = probe_pair(&dump.nodes, p.x, p.y, p.e, limit);
                    ProbeRow {
                        pair: u32::try_from(i).unwrap_or(u32::MAX),
                        node: p.node,
                        head: p.head,
                        kind: KIND_NAMES[usize::from(p.kind)],
                        real_conflicts: p.conflicts,
                        real_limit: p.limit,
                        limit,
                        outcome,
                        conflicts,
                    }
                })
                .collect();
            Ok(rows)
        },
    );
    // The closure never fails.
    done.unwrap_or_default().into_iter().flatten().collect()
}

/// Solves each literal pair `(x, y)` of `pairs` (literals of the graph of `dump`: `2 * node`,
/// plus 1 for the complement) at each of `limits`, each in a solver of its own, for the
/// outcome and the conflicts. The result is in the order of the pairs, then of the limits, the
/// same at any thread count. Memory: as [`probe`].
#[must_use]
pub fn probe_lits(
    dump: &Dump,
    pairs: &[(u32, u32)],
    limits: &[u64],
) -> Vec<Vec<(&'static str, u64)>> {
    let done = sc_kernel::try_map_costed(
        pairs,
        |_| 1,
        |_, &(x, y)| {
            Ok(limits
                .iter()
                .map(|&l| probe_pair(&dump.nodes, x, y, NONE, l))
                .collect::<Vec<_>>())
        },
    );
    done.unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn tiny() -> (Vec<GNode>, Vec<ExhaustedPair>) {
        let nodes = vec![
            GNode::Zero,
            GNode::Leaf(Leaf::Latch(0)),
            GNode::Leaf(Leaf::In0(1)),
            GNode::Leaf(Leaf::In1(2)),
            GNode::And(2, 4),
            GNode::And(4, 6),
            GNode::And(8, 6),
            GNode::And(2, 10),
        ];
        let pairs = vec![
            ExhaustedPair {
                x: 12,
                y: 14,
                e: NONE,
                node: 6,
                head: 7,
                kind: 0,
                vars: 9,
                conflicts: 100,
                limit: 100,
            },
            ExhaustedPair {
                x: 12,
                y: 15,
                e: 2,
                node: 7,
                head: 6,
                kind: 1,
                vars: 11,
                conflicts: 3,
                limit: 1000,
            },
        ];
        (nodes, pairs)
    }

    fn encoded() -> Vec<u8> {
        let (nodes, pairs) = tiny();
        let end = SweepEnd {
            loop_no: 2,
            round: 3,
            reset: true,
            complete: false,
            limit: 100,
            item_conflicts: 1000,
            nodes: &nodes,
            pairs: &pairs,
        };
        let mut v = Vec::new();
        write_dump(&end, &mut v).unwrap();
        v
    }

    #[test]
    fn a_dump_reads_back_what_was_written() {
        let d = parse_dump(&encoded()).unwrap();
        let (nodes, pairs) = tiny();
        assert_eq!(
            (d.loop_no, d.round, d.reset, d.complete),
            (2, 3, true, false)
        );
        assert_eq!((d.limit, d.item_conflicts), (100, 1000));
        assert!(d.producer.starts_with("sc-equiv-search "), "{}", d.producer);
        assert_eq!(d.nodes, nodes);
        assert_eq!(d.pairs, pairs);
    }

    #[test]
    fn every_cut_of_a_dump_is_an_error() {
        let b = encoded();
        for n in 0..b.len() {
            assert!(parse_dump(&b[..n]).is_err(), "cut at {n}");
        }
        let mut more = b.clone();
        more.push(0);
        assert_eq!(parse_dump(&more), Err(DumpError::Trailing));
    }

    #[test]
    fn a_flipped_bit_never_panics_and_a_bad_count_does_not_allocate() {
        let b = encoded();
        let mut errors = 0;
        for i in 0..b.len() {
            for bit in 0..8 {
                let mut c = b.clone();
                c[i] ^= 1 << bit;
                if parse_dump(&c).is_err() {
                    errors += 1;
                }
            }
        }
        // The magic, the version, the structure and the counts are all checked.
        assert!(errors > 100, "{errors}");
        // A count of 2^60 nodes in a file of 100 bytes: refused before any allocation.
        let mut c = b.clone();
        let at = 8 + 4 * 4 + 8 + 8 + 2 + PRODUCER.len();
        c[at..at + 8].copy_from_slice(&(1u64 << 60).to_le_bytes());
        assert_eq!(parse_dump(&c), Err(DumpError::Count));
        let mut c = b;
        c[0] ^= 0xff;
        assert_eq!(parse_dump(&c), Err(DumpError::BadMagic));
    }

    #[test]
    fn a_node_that_reads_a_later_node_is_refused() {
        let mut b = encoded();
        let at = 8 + 4 * 4 + 8 + 8 + 2 + PRODUCER.len() + 8;
        // The fourth node (an and) reads node 7.
        let k4 = at + 4 * 9;
        b[k4 + 1..k4 + 5].copy_from_slice(&14u32.to_le_bytes());
        assert_eq!(parse_dump(&b), Err(DumpError::BadNode(4)));
    }

    #[test]
    fn a_row_is_a_line_of_its_header() {
        let c = SweepCall {
            loop_no: 1,
            round: 2,
            reset: false,
            node: 3,
            head: 4,
            kind: "class",
            outcome: "unsat",
            conflicts: 5,
            vars: 6,
            cone_own: 7,
            cone_target: 8,
            sides: "gold-impl",
            fanins_merged: 1,
            since_recycle: 9,
            region: "u.core".into(),
        };
        let line = c.tsv_line();
        assert_eq!(line.matches('\t').count(), TSV_HEADER.matches('\t').count());
        assert_eq!(
            line,
            "1\t2\t0\t3\t4\tclass\tunsat\t5\t6\t7\t8\tgold-impl\t1\t9\tu.core\n"
        );
    }

    #[test]
    fn a_dump_of_format_1_is_read_without_the_limits() {
        let (nodes, pairs) = tiny();
        let end = SweepEnd {
            loop_no: 1,
            round: 1,
            reset: false,
            complete: true,
            limit: 100,
            item_conflicts: 1000,
            nodes: &nodes,
            pairs: &pairs,
        };
        let mut v = Vec::new();
        write_dump_version(&end, &mut v, 1).unwrap();
        let d = parse_dump(&v).unwrap();
        assert_eq!(d.pairs.len(), 2);
        assert!(d.pairs.iter().all(|p| p.limit == 0));
        assert_eq!(d.pairs[1].conflicts, 3);
        // Format 3 does not exist.
        let mut bad = encoded();
        bad[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_dump(&bad), Err(DumpError::BadVersion(3)));
    }

    #[test]
    fn the_sizes_that_the_reader_bound_states_are_the_real_ones() {
        // A node is 9 bytes in the file and 12 in memory, a pair 41 and 48: the memory of a
        // parsed dump is at most 12/9 of its bytes (the search page says "about 1.33").
        assert_eq!(std::mem::size_of::<GNode>(), 12);
        assert_eq!(std::mem::size_of::<ExhaustedPair>(), 48);
        assert_eq!((NODE_BYTES, PAIR_BYTES), (9, 41));
    }

    #[test]
    fn the_label_of_the_sides_follows_the_masks() {
        // Head is the constant or a leaf: those labels come first.
        assert_eq!(sides_label(true, true, 1, 2), "const");
        assert_eq!(sides_label(false, true, 1, 2), "leaf");
        assert_eq!(sides_label(false, false, 1, 1), "gold-gold");
        assert_eq!(sides_label(false, false, 2, 2), "impl-impl");
        assert_eq!(sides_label(false, false, 1, 2), "gold-impl");
        assert_eq!(sides_label(false, false, 2, 1), "gold-impl");
        // One cone reads a merged class (both sides), the other one side only.
        assert_eq!(sides_label(false, false, 1, 3), "gold-impl");
        assert_eq!(sides_label(false, false, 3, 2), "gold-impl");
        // Both cones read a merged class: a cross pair through the merged registers.
        assert_eq!(sides_label(false, false, 3, 3), "gold-impl");
        // A cone that reads no latch.
        assert_eq!(sides_label(false, false, 0, 1), "mixed");
        assert_eq!(sides_label(false, false, 3, 0), "mixed");
    }
}
