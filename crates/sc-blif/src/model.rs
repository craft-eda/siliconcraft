//! The BLIF model: what a file holds, before it is a Bit IR module.

/// The kind of a latch: the `<type>` word of `.latch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatchKind {
    /// No type given.
    Unspecified,
    /// `fe`: falling edge.
    FallingEdge,
    /// `re`: rising edge.
    RisingEdge,
    /// `ah`: active high.
    ActiveHigh,
    /// `al`: active low.
    ActiveLow,
    /// `as`: asynchronous.
    Asynchronous,
}

/// A `.latch`: data input, output, type, control and initial value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latch {
    /// The data input signal.
    pub input: u32,
    /// The output signal.
    pub output: u32,
    /// The type.
    pub kind: LatchKind,
    /// The control signal, or `None` for no word or the word `NIL`.
    pub control: Option<u32>,
    /// The initial value: 0, 1, 2 (don't care) or 3 (unknown, the default).
    pub init: u8,
}

/// A `.names` node: a single-output cover over its inputs.
///
/// The cover is a flat table of `rows` rows of `ins.len()` entries, each 0, 1 or 2 (the `-`
/// of the input plane). The function is the OR of the rows (each the AND of its non-2
/// entries), complemented when `off_set` is set (the rows have the output `0`). No rows is the
/// constant 0, and one row without an input entry is the constant 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// The input signals, in the order of the `.names` line.
    pub ins: Vec<u32>,
    /// The output signal.
    pub out: u32,
    /// The number of cover rows.
    pub rows: usize,
    /// The input planes of the rows, `rows * ins.len()` entries.
    pub cover: Vec<u8>,
    /// The rows give the off-set.
    pub off_set: bool,
}

impl Node {
    /// The input plane of row `r`.
    #[must_use]
    pub fn row(&self, r: usize) -> &[u8] {
        let n = self.ins.len();
        &self.cover[r * n..(r + 1) * n]
    }

    /// The truth table over the inputs as 64 bits, input `i` being bit `i` of a row index, when
    /// the node has at most six inputs.
    #[must_use]
    pub fn truth_table(&self) -> Option<u64> {
        let n = self.ins.len();
        if n > 6 {
            return None;
        }
        let mut tt = 0u64;
        for idx in 0..(1u64 << n) {
            let hit = (0..self.rows).any(|r| {
                self.row(r)
                    .iter()
                    .enumerate()
                    .all(|(i, &v)| v == 2 || u64::from(v) == (idx >> i) & 1)
            });
            if hit != self.off_set {
                tt |= 1 << idx;
            }
        }
        Some(tt)
    }
}

/// One model of a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    /// The model name; the empty string when the file has none.
    pub name: String,
    /// The signal names, by signal number, in order of first mention.
    pub signals: Vec<String>,
    /// The primary inputs, in order.
    pub inputs: Vec<u32>,
    /// The primary outputs, in order.
    pub outputs: Vec<u32>,
    /// The clocks, in order.
    pub clocks: Vec<u32>,
    /// The `.names` nodes, in file order.
    pub nodes: Vec<Node>,
    /// The `.latch` elements, in file order.
    pub latches: Vec<Latch>,
}

/// A BLIF file: its first model and the notes of the reader.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Blif {
    /// The first model, which the reference returns.
    pub model: Model,
}
