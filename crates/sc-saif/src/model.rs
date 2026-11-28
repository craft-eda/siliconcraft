//! The SAIF model: the header, the instance tree of a backward file, the directives of a
//! library forward file and the mappings of an RTL forward file.
//!
//! Names are kept as the file spells them (escapes included); [`crate::names`] turns them into
//! the full hierarchical names. Times and counts are `f64`: the annex defines them as
//! IEEE double-precision numbers (I.2.4), and an integer below 2^53 is exact.
//!
//! Memory: an entry costs its name and a fixed-size [`Activity`]; nothing is sized by a count
//! read from the file. A [`Net`] is 96 bytes plus its name (the unit tests pin the size).
//! The lists of an instance are shrunk to their length by the reader, so they keep no spare
//! capacity.

/// The three kinds of SAIF file (IEEE Std 1801-2018, Annex I).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The backward SAIF file (I.3): the switching activity of a simulation.
    Backward,
    /// The library forward SAIF file (I.4): the state and path directives of the cells.
    LibraryForward,
    /// The RTL forward SAIF file (I.5): the mapping of RTL names to gate-level names.
    RtlForward,
}

/// A time unit of the `TIMESCALE` (I.3.3.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeUnit {
    /// Seconds.
    S,
    /// Milliseconds.
    Ms,
    /// Microseconds.
    Us,
    /// Nanoseconds.
    Ns,
    /// Picoseconds.
    Ps,
    /// Femtoseconds.
    Fs,
}

impl TimeUnit {
    /// The unit in femtoseconds.
    #[must_use]
    pub const fn femtoseconds(self) -> u64 {
        match self {
            Self::S => 1_000_000_000_000_000,
            Self::Ms => 1_000_000_000_000,
            Self::Us => 1_000_000_000,
            Self::Ns => 1_000_000,
            Self::Ps => 1_000,
            Self::Fs => 1,
        }
    }

    /// The keyword of the unit.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::S => "s",
            Self::Ms => "ms",
            Self::Us => "us",
            Self::Ns => "ns",
            Self::Ps => "ps",
            Self::Fs => "fs",
        }
    }
}

/// The unit of all time values of a file: `factor` (1, 10 or 100) times `unit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timescale {
    /// The scaling factor: 1, 10 or 100.
    pub factor: u32,
    /// The time unit.
    pub unit: TimeUnit,
}

impl Timescale {
    /// The default of the annex when the construct has no value: 1 ns.
    pub const DEFAULT: Self = Self {
        factor: 1,
        unit: TimeUnit::Ns,
    };

    /// One time value of the file in femtoseconds.
    #[must_use]
    pub fn femtoseconds(self) -> u64 {
        u64::from(self.factor) * self.unit.femtoseconds()
    }
}

/// The header of a SAIF file. A string item is `None` when the construct is absent or empty.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// The first string of `SAIFVERSION`.
    pub version: String,
    /// The second string of `SAIFVERSION` (`lib` or `LIB`), library forward files only.
    pub lib_marker: Option<String>,
    /// The string of `DIRECTION`.
    pub direction: String,
    /// The design name.
    pub design: Option<String>,
    /// The date the file was generated.
    pub date: Option<String>,
    /// The vendor of the generating application.
    pub vendor: Option<String>,
    /// The name of the generating application.
    pub program_name: Option<String>,
    /// The version of the generating application.
    pub program_version: Option<String>,
    /// The hierarchy divider: `/` or `.` (default `.`).
    pub divider: char,
    /// The time scale of a backward file (default 1 ns); `None` in a forward file, which has none.
    pub timescale: Option<Timescale>,
    /// The duration in time-scale units (backward files).
    pub duration: Option<f64>,
}

/// The simple attribute names, in the bit order of [`Activity`].
const ATTRS: [&str; 9] = ["T0", "T1", "TX", "TZ", "TB", "TC", "TG", "IG", "IK"];

/// A simple timing or toggle attribute (I.3.4, I.3.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attr {
    /// Time at 0.
    T0,
    /// Time at 1.
    T1,
    /// Time at an unknown value.
    Tx,
    /// Time floating.
    Tz,
    /// Time in bus contention.
    Tb,
    /// Toggle count (0 to 1 plus 1 to 0).
    Tc,
    /// Transport glitch edges.
    Tg,
    /// Inertial glitch edges.
    Ig,
    /// Inertial glitch de-rating factor.
    Ik,
}

impl Attr {
    /// The attribute for a keyword.
    #[must_use]
    pub fn from_keyword(s: &str) -> Option<Self> {
        Some(match s {
            "T0" => Self::T0,
            "T1" => Self::T1,
            "TX" => Self::Tx,
            "TZ" => Self::Tz,
            "TB" => Self::Tb,
            "TC" => Self::Tc,
            "TG" => Self::Tg,
            "IG" => Self::Ig,
            "IK" => Self::Ik,
            _ => return None,
        })
    }

    /// The keyword of the attribute.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        ATTRS[self as usize]
    }
}

/// The simple attributes of a net or port: each is present or absent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Activity {
    present: u16,
    values: [f64; 9],
}

impl Activity {
    /// The value of `attr`, if the entry has it.
    #[must_use]
    pub fn get(&self, attr: Attr) -> Option<f64> {
        let i = attr as usize;
        ((self.present >> i) & 1 == 1).then(|| self.values[i])
    }

    /// Sets `attr`; false (and nothing changes) when the entry already has it.
    pub fn set(&mut self, attr: Attr, value: f64) -> bool {
        let i = attr as usize;
        if (self.present >> i) & 1 == 1 {
            return false;
        }
        self.present |= 1 << i;
        self.values[i] = value;
        true
    }

    /// The attributes present, in the order `T0 T1 TX TZ TB TC TG IG IK`.
    pub fn iter(&self) -> impl Iterator<Item = (Attr, f64)> + '_ {
        const ALL: [Attr; 9] = [
            Attr::T0,
            Attr::T1,
            Attr::Tx,
            Attr::Tz,
            Attr::Tb,
            Attr::Tc,
            Attr::Tg,
            Attr::Ig,
            Attr::Ik,
        ];
        ALL.into_iter().filter_map(|a| self.get(a).map(|v| (a, v)))
    }

    /// `T0`.
    #[must_use]
    pub fn t0(&self) -> Option<f64> {
        self.get(Attr::T0)
    }
    /// `T1`.
    #[must_use]
    pub fn t1(&self) -> Option<f64> {
        self.get(Attr::T1)
    }
    /// `TX`.
    #[must_use]
    pub fn tx(&self) -> Option<f64> {
        self.get(Attr::Tx)
    }
    /// `TZ`.
    #[must_use]
    pub fn tz(&self) -> Option<f64> {
        self.get(Attr::Tz)
    }
    /// `TB`.
    #[must_use]
    pub fn tb(&self) -> Option<f64> {
        self.get(Attr::Tb)
    }
    /// `TC`.
    #[must_use]
    pub fn tc(&self) -> Option<f64> {
        self.get(Attr::Tc)
    }
    /// `TG`.
    #[must_use]
    pub fn tg(&self) -> Option<f64> {
        self.get(Attr::Tg)
    }
    /// `IG`.
    #[must_use]
    pub fn ig(&self) -> Option<f64> {
        self.get(Attr::Ig)
    }
    /// `IK`.
    #[must_use]
    pub fn ik(&self) -> Option<f64> {
        self.get(Attr::Ik)
    }
}

/// A simple toggle attribute (I.3.5): `TC`, `TG`, `IG` or `IK` with its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Toggle {
    /// The attribute; one of `Tc`, `Tg`, `Ig`, `Ik`.
    pub attr: Attr,
    /// The value.
    pub value: f64,
}

/// A rise or fall restriction (I.3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// 0 to 1.
    Rise,
    /// 1 to 0.
    Fall,
}

/// A conditional expression over pin names (I.3.6). Names are as the file spells them.
///
/// A chain of one operator (`a * b * c`) is one node with all its operands, so the depth of a
/// tree is the nesting of parentheses and `!` only, and the reader limits that to
/// [`crate::MAX_EXPR_DEPTH`]. A parenthesised operand of the same operator stays a node of
/// its own: `(a * b) * c` is `And([And([a, b]), c])`. Every node has at least two operands.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// A port name.
    Port(Box<str>),
    /// `!e`.
    Not(Box<Expr>),
    /// `a * b * ...`: two or more operands in file order.
    And(Vec<Expr>),
    /// `a ^ b ^ ...`: two or more operands in file order.
    Xor(Vec<Expr>),
    /// `a | b | ...`: two or more operands in file order.
    Or(Vec<Expr>),
}

/// The attribute after a condition: one toggle, or path-dependent toggles (I.3.9).
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// A simple toggle attribute.
    Simple(Toggle),
    /// Path-dependent toggle attributes.
    Path(PathDep),
}

/// One `COND` item of a state-dependent or SDPD toggle construct.
#[derive(Clone, Debug, PartialEq)]
pub struct CondItem {
    /// The condition.
    pub cond: Expr,
    /// The edge restriction.
    pub edge: Option<Edge>,
    /// The attribute.
    pub body: Body,
}

/// One `COND_DEFAULT` item.
#[derive(Clone, Debug, PartialEq)]
pub struct DefaultItem {
    /// The edge restriction.
    pub edge: Option<Edge>,
    /// The attribute.
    pub body: Body,
}

/// State-dependent (I.3.7) or state- and path-dependent (I.3.9) toggle attributes of a port.
/// It is state-dependent only when no body is a [`Body::Path`].
#[derive(Clone, Debug, PartialEq)]
pub struct CondToggles {
    /// The `COND` items in file order.
    pub items: Vec<CondItem>,
    /// The `COND_DEFAULT` items: one without an edge, or up to two with different edges.
    pub defaults: Vec<DefaultItem>,
}

impl CondToggles {
    /// True when an item or default has path-dependent attributes.
    #[must_use]
    #[doc(hidden)]
    pub fn has_paths(&self) -> bool {
        let items = self.items.iter().map(|i| &i.body);
        let defaults = self.defaults.iter().map(|d| &d.body);
        items.chain(defaults).any(|b| matches!(b, Body::Path(_)))
    }
}

/// One `IOPATH` item: the related input pins and the toggles they cause.
#[derive(Clone, Debug, PartialEq)]
pub struct PathItem {
    /// The input pin names.
    pub ports: Vec<Box<str>>,
    /// The toggle attribute.
    pub toggle: Toggle,
}

/// Path-dependent toggle attributes (I.3.8).
#[derive(Clone, Debug, PartialEq)]
pub struct PathDep {
    /// The `IOPATH` items.
    pub items: Vec<PathItem>,
    /// The `IOPATH_DEFAULT` attribute.
    pub default: Option<Toggle>,
}

/// One `COND` item of state-dependent timing attributes (I.3.6).
#[derive(Clone, Debug, PartialEq)]
pub struct TimingItem {
    /// The condition.
    pub cond: Expr,
    /// Time in the states of the condition.
    pub t1: Option<f64>,
    /// Time outside the states of the condition.
    pub t0: Option<f64>,
}

/// State-dependent timing attributes (I.3.6).
#[derive(Clone, Debug, PartialEq)]
pub struct StateTiming {
    /// The `COND` items.
    pub items: Vec<TimingItem>,
    /// `COND_DEFAULT`: `(t1, t0)`.
    pub default: Option<(Option<f64>, Option<f64>)>,
}

/// A net of a backward instance (I.3.10.2).
#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    /// The name as the file spells it.
    pub name: Box<str>,
    /// Its simple attributes.
    pub activity: Activity,
}

/// A port or cell pin of a backward instance (I.3.10.3).
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    /// The name as the file spells it.
    pub name: Box<str>,
    /// Its simple attributes.
    pub activity: Activity,
    /// State-dependent and SDPD toggle attributes.
    pub cond: Vec<CondToggles>,
    /// Path-dependent toggle attributes.
    pub paths: Vec<PathDep>,
}

/// An `INSTANCE` or `VIRTUAL_INSTANCE` of a backward file (I.3.11).
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// The string of `VIRTUAL_INSTANCE` (the type of the cell instance); `None` for `INSTANCE`.
    pub virtual_type: Option<Box<str>>,
    /// The optional string of `INSTANCE`: the cell or design that is instantiated.
    pub cell: Option<Box<str>>,
    /// The path as the file spells it. The annex uses `path` without defining it; the reader
    /// takes it as relative to the parent instance (see the format page), and
    /// `Saif::walk_entries` joins the paths of the ancestors.
    pub path: Box<str>,
    /// The nets, in file order, over all `NET` constructs.
    pub nets: Vec<Net>,
    /// The ports, in file order, over all `PORT` constructs.
    pub ports: Vec<Port>,
    /// The leakage specifications (I.3.10.4).
    pub leakage: Vec<StateTiming>,
    /// The nested instances, in file order.
    pub children: Vec<Instance>,
}

/// A state-dependent timing directive (I.4.4): the conditions, in the order the backward file
/// repeats them.
#[derive(Clone, Debug, PartialEq)]
pub struct TimingDirective {
    /// The `COND` expressions.
    pub conds: Vec<Expr>,
    /// A `COND_DEFAULT` follows.
    pub default: bool,
}

/// A path-dependent toggle directive (I.4.6).
#[derive(Clone, Debug, PartialEq)]
pub struct PathDirective {
    /// The pin lists of the `IOPATH` items.
    pub items: Vec<Vec<Box<str>>>,
    /// An `IOPATH_DEFAULT` follows.
    pub default: bool,
}

/// One `COND` item of a toggle directive (I.4.5, I.4.7).
#[derive(Clone, Debug, PartialEq)]
pub struct CondDirectiveItem {
    /// The condition.
    pub cond: Expr,
    /// `RISE_FALL` follows.
    pub rise_fall: bool,
    /// The path directive of an SDPD item.
    pub paths: Option<PathDirective>,
}

/// The `COND_DEFAULT` of a toggle directive.
#[derive(Clone, Debug, PartialEq)]
pub struct CondDirectiveDefault {
    /// `RISE_FALL` follows.
    pub rise_fall: bool,
    /// The path directive of an SDPD default.
    pub paths: Option<PathDirective>,
}

/// A state-dependent (I.4.5) or SDPD (I.4.7) toggle directive.
#[derive(Clone, Debug, PartialEq)]
pub struct CondDirective {
    /// The `COND` items.
    pub items: Vec<CondDirectiveItem>,
    /// The `COND_DEFAULT`.
    pub default: Option<CondDirectiveDefault>,
}

/// A directive of one port (I.4.8).
#[derive(Clone, Debug, PartialEq)]
pub enum PortDirective {
    /// State-dependent or SDPD toggle directive.
    Cond(CondDirective),
    /// Path-dependent toggle directive.
    Path(PathDirective),
}

/// A port declaration of a module (I.4.8).
#[derive(Clone, Debug, PartialEq)]
pub struct PortDecl {
    /// The pin name.
    pub name: Box<str>,
    /// Its directives.
    pub directives: Vec<PortDirective>,
}

/// A `MODULE` declaration (I.4.8).
#[derive(Clone, Debug, PartialEq)]
pub struct Module {
    /// The library cell name.
    pub name: Box<str>,
    /// The port declarations.
    pub ports: Vec<PortDecl>,
    /// The leakage declarations: one timing directive each.
    pub leakage: Vec<TimingDirective>,
}

/// A `LIBRARY` of a library forward file (I.4.9).
#[derive(Clone, Debug, PartialEq)]
pub struct Library {
    /// The name of the library.
    pub name: Box<str>,
    /// The optional directory of the library.
    pub dir: Option<Box<str>>,
    /// The modules.
    pub modules: Vec<Module>,
}

/// An RTL name and the gate-level name it maps to (I.5.3).
#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    /// The RTL name as the file spells it.
    pub rtl_name: Box<str>,
    /// The gate-level name as the file spells it.
    pub mapped_name: Box<str>,
    /// The virtual instance type of a port mapping.
    pub virtual_type: Option<Box<str>>,
}

/// An instance declaration of an RTL forward file (I.5.4).
#[derive(Clone, Debug, PartialEq)]
pub struct RtlInstance {
    /// The design name.
    pub design: Option<Box<str>>,
    /// The instance name as the file spells it.
    pub name: Box<str>,
    /// The port mappings.
    pub ports: Vec<Mapping>,
    /// The net mappings.
    pub nets: Vec<Mapping>,
    /// The nested declarations.
    pub children: Vec<RtlInstance>,
}

/// The content after the header.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// A backward file: the top instances.
    Backward(Vec<Instance>),
    /// A library forward file: the libraries.
    Library(Vec<Library>),
    /// An RTL forward file: the top declarations.
    Rtl(Vec<RtlInstance>),
}

/// A SAIF file.
#[derive(Clone, Debug, PartialEq)]
pub struct Saif {
    /// The kind of file.
    pub kind: Kind,
    /// The header.
    pub header: Header,
    /// The instances, libraries or declarations.
    pub content: Content,
}

#[cfg(test)]
mod tests {
    use super::{Activity, Expr, Net, Port};

    /// The memory bound of the reader is stated per entry: a net is this record plus its name.
    #[test]
    fn a_net_is_96_bytes_and_a_port_144_without_their_names() {
        assert_eq!(std::mem::size_of::<Activity>(), 80);
        assert_eq!(std::mem::size_of::<Net>(), 96);
        assert_eq!(std::mem::size_of::<Port>(), 144);
        assert_eq!(std::mem::size_of::<Expr>(), 32);
    }
}
