//! The data of a test protocol: what the writer writes and the test parser reads back.
//!
//! Times are in picoseconds. Names are plain text; the writer quotes them. The writer sorts
//! signals, chains, blocks and the assignments of a vector by name, so [`Protocol::canonical`]
//! is what a parse of the written text gives.

/// The direction of a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    /// Driven by the tester.
    In,
    /// Driven by the design, compared by the tester.
    Out,
    /// Both.
    InOut,
}

/// A signal: a port bit of the design.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Signal {
    /// The name, `name` or `name[bit]`.
    pub name: String,
    /// The direction.
    pub dir: Dir,
}

/// The timing of the protocol: one waveform table.
///
/// In a vector the tester applies the inputs at time 0, compares the outputs at `strobe_ps`
/// (before the clock pulse) and each clock signal pulses from `rise_ps` to `fall_ps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    /// The name of the waveform table.
    pub table: String,
    /// The period of a vector.
    pub period_ps: u64,
    /// The time the outputs are compared.
    pub strobe_ps: u64,
    /// The time a clock signal rises in a pulse.
    pub rise_ps: u64,
    /// The time a clock signal falls in a pulse.
    pub fall_ps: u64,
    /// The signals that pulse (`P`), sorted by the writer.
    pub clocks: Vec<String>,
}

/// A cell of a scan chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanCell {
    /// The instance name (`path/name` below the top).
    pub name: String,
    /// The scan out of the cell is the complement of its state (a cell with an inverted output).
    /// The writer puts the `!` on the cell after it, see the module `write`. In the canonical
    /// form (`Protocol::canonical`, and what the test parser reads) it is the inversion between
    /// the state of this cell and the state of the next cell (for the last cell: the scan out).
    pub inverted: bool,
    /// The state of the cell is the complement of the value at its scan in (a cell that inverts
    /// in front of its state). The writer puts the `!` on the cell itself.
    pub input_inverted: bool,
}

/// A scan chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanChain {
    /// The name.
    pub name: String,
    /// The scan in signal.
    pub scan_in: String,
    /// The scan out signal.
    pub scan_out: String,
    /// The scan enable signal (high while the chain shifts).
    pub scan_enable: String,
    /// The clock signals of the chain.
    pub master_clocks: Vec<String>,
    /// The cells from the scan in to the scan out. The length of the chain is their number.
    pub cells: Vec<ScanCell>,
}

/// What a signal or group takes in a vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    /// Drive 0 (`0`).
    Zero,
    /// Drive 1 (`1`).
    One,
    /// Pulse the clock (`P`).
    Pulse,
    /// The scan data of the pattern (`#`).
    Scan,
}

/// A signal or group taking a value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Assign {
    /// A signal name or a group name (`_pi`, `_po`, `_si`, `_so`).
    pub target: String,
    /// The value.
    pub value: Value,
}

/// One vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vector {
    /// The vector is the body of a `Shift`, which repeats once per scan cell of the longest
    /// chain.
    pub shift: bool,
    /// The values.
    pub assigns: Vec<Assign>,
}

/// A macro or a procedure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The name.
    pub name: String,
    /// The values the block assumes on entry.
    pub condition: Vec<Assign>,
    /// The vectors in order.
    pub vectors: Vec<Vector>,
}

/// A test protocol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Protocol {
    /// The title of the header.
    pub title: String,
    /// The signals.
    pub signals: Vec<Signal>,
    /// The timing.
    pub timing: Timing,
    /// The scan chains.
    pub chains: Vec<ScanChain>,
    /// The macros (`MacroDefs`).
    pub macros: Vec<Block>,
    /// The procedures (`Procedures`).
    pub procedures: Vec<Block>,
}

fn sorted_assigns(v: &[Assign]) -> Vec<Assign> {
    let mut v = v.to_vec();
    v.sort();
    v
}

fn canonical_blocks(v: &[Block]) -> Vec<Block> {
    let mut v: Vec<Block> = v
        .iter()
        .map(|b| Block {
            name: b.name.clone(),
            condition: sorted_assigns(&b.condition),
            vectors: b
                .vectors
                .iter()
                .map(|x| Vector {
                    shift: x.shift,
                    assigns: sorted_assigns(&x.assigns),
                })
                .collect(),
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

impl Protocol {
    /// The protocol in the order the writer writes it: signals, clocks, chains, master clocks,
    /// blocks and assignments sorted by name; the cells of a chain and the vectors of a block
    /// keep their order. The inversion in front of the state of a cell other than the first
    /// moves behind the state of the cell before, where the written `!` says the same.
    #[must_use]
    pub fn canonical(&self) -> Protocol {
        let mut signals = self.signals.clone();
        signals.sort_by(|a, b| a.name.cmp(&b.name));
        let mut timing = self.timing.clone();
        timing.clocks.sort();
        let mut chains: Vec<ScanChain> = self
            .chains
            .iter()
            .map(|c| {
                let mut c = c.clone();
                c.master_clocks.sort();
                for k in 1..c.cells.len() {
                    if c.cells[k].input_inverted {
                        c.cells[k].input_inverted = false;
                        c.cells[k - 1].inverted ^= true;
                    }
                }
                c
            })
            .collect();
        chains.sort_by(|a, b| a.name.cmp(&b.name));
        Protocol {
            title: self.title.clone(),
            signals,
            timing,
            chains,
            macros: canonical_blocks(&self.macros),
            procedures: canonical_blocks(&self.procedures),
        }
    }
}
