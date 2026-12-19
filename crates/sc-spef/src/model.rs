//! The SPEF model: units are fF, kOhm and um.

/// The direction of a port or pin (`I`, `O`, `B`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpefDir {
    /// `I`.
    Input,
    /// `O`.
    Output,
    /// `B`, input and output.
    Both,
}

impl SpefDir {
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Input => 'I',
            Self::Output => 'O',
            Self::Both => 'B',
        }
    }
}

/// The header and the sections that precede the nets.
#[derive(Debug, Clone, PartialEq)]
pub struct SpefHeader {
    /// The design name, written in quotes.
    pub design: String,
    /// Write `*NAME_MAP` and refer to nets and instances by number.
    pub name_map: bool,
    /// The ports of the design, written in `*PORTS`. None gives no `*PORTS`.
    pub ports: Vec<(String, SpefDir)>,
}

/// A node of a net.
#[derive(Debug, Clone, PartialEq)]
pub enum SpefNode {
    /// A port of the design.
    Port(String),
    /// A pin of an instance.
    Pin {
        /// The instance name.
        inst: String,
        /// The pin name.
        pin: String,
    },
    /// An internal node of the net, `<net>:<n>`.
    Internal(u32),
}

/// One entry of `*CONN`.
#[derive(Debug, Clone, PartialEq)]
pub enum SpefConn {
    /// `*P <port> <dir> [*C x y]`.
    Port {
        /// The port name.
        name: String,
        /// The direction.
        dir: SpefDir,
        /// The coordinates in micrometres.
        xy: Option<(f64, f64)>,
    },
    /// `*I <inst>:<pin> <dir> [*C x y] [*D <cell>]`.
    Pin {
        /// The instance name.
        inst: String,
        /// The pin name.
        pin: String,
        /// The direction.
        dir: SpefDir,
        /// The coordinates in micrometres.
        xy: Option<(f64, f64)>,
        /// The name of the cell of the instance; `*D` is optional.
        cell: Option<String>,
    },
}

/// The coupling partner of a capacitor: a node of another net.
#[derive(Debug, Clone, PartialEq)]
pub enum SpefPartner {
    /// A port of the design.
    Port(String),
    /// A pin of an instance.
    Pin {
        /// The instance name.
        inst: String,
        /// The pin name.
        pin: String,
    },
    /// An internal node of another net, `<net>:<n>`.
    Node {
        /// The name of the other net; for a bus bit, the name of the bus.
        net: String,
        /// The bit of a bus bit net.
        bit: Option<i32>,
        /// The number of the internal node.
        n: u32,
    },
}

/// A capacitor of a net in fF.
#[derive(Debug, Clone, PartialEq)]
pub struct SpefCap {
    /// The node of this net. The reader puts the node of this net here for a coupling capacitor
    /// whatever order the file lists the two nodes in; when neither node is on this net, or the
    /// net has no `*CONN` to tell which pins and ports are on it, it is the first node.
    pub a: SpefNode,
    /// The coupling partner; `None` is a capacitor to ground.
    pub b: Option<SpefPartner>,
    /// The capacitance in fF.
    pub ff: f64,
}

/// The parasitics of one net. The total capacitance in `*D_NET` is the sum of `caps`, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct SpefNet {
    /// The net name; for a bus bit, the name of the bus.
    pub name: String,
    /// The bit of a bus bit, written as `[bit]` after the name. Brackets in `name` are
    /// escaped, so the bit of a bus whose name has brackets reads back as that bit.
    pub bit: Option<i32>,
    /// The file escaped the closing bus delimiter of the header at the end of a name without a
    /// bit that reads as a bus bit (`amb\[1\]` with `[ ]`): the bus-bit form is text the file
    /// meant, so a lookup takes the scalar of the whole name before a bus bit. The writer
    /// escapes the brackets of every name, whatever this says.
    pub escaped: bool,
    /// The connections.
    pub conns: Vec<SpefConn>,
    /// The capacitors, ground and coupling, in fF.
    pub caps: Vec<SpefCap>,
    /// The resistors in kOhm.
    pub res: Vec<(SpefNode, SpefNode, f64)>,
}

/// A parsed or built SPEF file: the header and the nets.
#[derive(Debug, Clone, PartialEq)]
pub struct Spef {
    /// The header.
    pub header: SpefHeader,
    /// The nets, in file order.
    pub nets: Vec<SpefNet>,
    /// The bus delimiter pair of the header the reader split the bus bits of net names with;
    /// `None` for `:` and `.`, which split none. The writer always writes `[ ]`, so it does not
    /// take this.
    pub bus_delimiter: Option<(char, char)>,
}
