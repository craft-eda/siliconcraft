//! Pinned codes of node kinds, port directions and cell kinds.
//!
//! The codes are stored in checkpoints; they are fixed by these tables and never by the
//! order of the enums.

/// Bit 0 of a sequential element's flags: the asynchronous control sets (else it resets).
pub const ASYNC_SETS: u8 = 1;
/// Bit 1 of a sequential element's flags: the synchronous control sets (else it resets).
pub const SYNC_SETS: u8 = 2;
/// Bit 2 of a sequential element's flags: the RTL declares the element with `(* keep *)`; passes
/// that remove unread state leave it and the logic it needs.
pub const SEQ_KEEP: u8 = 4;

/// What a node is.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum NodeKind {
    /// The constant 0. Only node 0 has this kind.
    Const0,
    /// A module input bit.
    Input,
    /// Two-input AND.
    And,
    /// Two-input XOR.
    Xor,
    /// The output of a `bit.dff`.
    Dff,
    /// The output of a `bit.latch`.
    Latch,
    /// The output of a `bit.clock_gate`.
    ClockGate,
    /// An output of a multi-output cell node.
    CellOut,
    /// An output of an instance.
    InstOut,
}

impl NodeKind {
    /// Every kind, in code order.
    pub const ALL: [NodeKind; 9] = [
        NodeKind::Const0,
        NodeKind::Input,
        NodeKind::And,
        NodeKind::Xor,
        NodeKind::Dff,
        NodeKind::Latch,
        NodeKind::ClockGate,
        NodeKind::CellOut,
        NodeKind::InstOut,
    ];

    /// The stored code: 0 `const0`, 1 `input`, 2 `and`, 3 `xor`, 4 `dff`, 5 `latch`,
    /// 6 `clock_gate`, 7 `cell_out`, 8 `inst_out`.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            NodeKind::Const0 => 0,
            NodeKind::Input => 1,
            NodeKind::And => 2,
            NodeKind::Xor => 3,
            NodeKind::Dff => 4,
            NodeKind::Latch => 5,
            NodeKind::ClockGate => 6,
            NodeKind::CellOut => 7,
            NodeKind::InstOut => 8,
        }
    }

    /// The kind with `code`, or `None`.
    #[must_use]
    pub fn from_code(code: u8) -> Option<NodeKind> {
        NodeKind::ALL.into_iter().find(|k| k.code() == code)
    }

    /// Whether the node is a sequential element output.
    #[must_use]
    pub const fn is_seq(self) -> bool {
        matches!(self, NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate)
    }
}

/// The direction of a port.
///
/// `TriOut` and `Inout` are different things. `TriOut` is an output that the module drives
/// itself through a tri-state port node (an enable, data and a library cell): it has a value
/// in the graph, which the enable can release. `Inout` is a connection-only port bit: a pad
/// wire that passes through the hierarchy to the pins that use it. It has no value in the
/// graph, no node and no driver literal, and nothing reads or drives it; only the wires of a
/// module (`BitIr::add_wire`) name it. An `Inout` port is not an input or an output of the
/// module, so an instance has no operand and no result for it.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum BitPortDir {
    /// An input.
    In,
    /// An output.
    Out,
    /// An output driven by a tri-state port node.
    TriOut,
    /// A connection-only bit: it is on a wire and has no value (see the type documentation).
    Inout,
}

impl BitPortDir {
    /// The stored code: 0 `in`, 1 `out`, 2 `tri_out`, 3 `inout`.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            BitPortDir::In => 0,
            BitPortDir::Out => 1,
            BitPortDir::TriOut => 2,
            BitPortDir::Inout => 3,
        }
    }

    /// The direction with `code`, or `None`.
    #[must_use]
    pub fn from_code(code: u8) -> Option<BitPortDir> {
        [
            BitPortDir::In,
            BitPortDir::Out,
            BitPortDir::TriOut,
            BitPortDir::Inout,
        ]
        .into_iter()
        .find(|d| d.code() == code)
    }
}

/// A multi-output cell kind.
///
/// The 4:2 compressor is two full adders: `(s1, cout) = FA(a, b, c)`, then
/// `(sum, carry) = FA(s1, d, cin)`. A fixed cell is a library cell that the RTL
/// instantiates; it has as many input and output pins as it was built with.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum CellKind {
    /// Inputs `a, b, cin`; outputs `sum, carry`.
    FullAdder,
    /// Inputs `a, b`; outputs `sum, carry`.
    HalfAdder,
    /// Inputs `a, b, c, d, cin`; outputs `sum, carry, cout`.
    Compressor42,
    /// A library cell instantiated by the RTL, kept as it is. Its pins are named by their
    /// index in the master.
    Fixed,
}

impl CellKind {
    /// Every kind, in code order.
    pub const ALL: [CellKind; 4] = [
        CellKind::FullAdder,
        CellKind::HalfAdder,
        CellKind::Compressor42,
        CellKind::Fixed,
    ];

    /// The stored code: 1 `full_adder`, 2 `half_adder`, 3 `compressor_4_2`, 4 `fixed`.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            CellKind::FullAdder => 1,
            CellKind::HalfAdder => 2,
            CellKind::Compressor42 => 3,
            CellKind::Fixed => 4,
        }
    }

    /// The kind with `code`, or `None`.
    #[must_use]
    pub fn from_code(code: u8) -> Option<CellKind> {
        CellKind::ALL.into_iter().find(|k| k.code() == code)
    }

    /// The number of input pins, or `None` for a fixed cell, whose count is per cell.
    #[must_use]
    pub const fn input_count(self) -> Option<u32> {
        match self {
            CellKind::FullAdder => Some(3),
            CellKind::HalfAdder => Some(2),
            CellKind::Compressor42 => Some(5),
            CellKind::Fixed => None,
        }
    }

    /// The number of output pins, or `None` for a fixed cell, whose count is per cell.
    #[must_use]
    pub const fn output_count(self) -> Option<u32> {
        match self {
            CellKind::FullAdder | CellKind::HalfAdder => Some(2),
            CellKind::Compressor42 => Some(3),
            CellKind::Fixed => None,
        }
    }
}
