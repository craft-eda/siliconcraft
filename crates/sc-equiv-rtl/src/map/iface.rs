//! Interfaces, modports and interface ports (IEEE 1800-2023 25).
//!
//! An interface instance is read as part of the module that instantiates it: its nets and
//! variables are signals of that module, named by the instance (`bus.data`), and its input ports
//! are driven by the connections of the instance (`hier.rs`, `declare_iface_instance`). A module
//! with an interface port that names a modport has one port of its own for each member of the
//! modport, named `<port>.<member>`, an input for an input member and an output for an output
//! member (`declare_iface_port`); the instance connects each of them to the signal of the
//! interface (`iface_connections`), also when the interface reaches the instance through an
//! interface port of the module that instantiates it. A reference to a member inside the module
//! (`HierarchicalValue`) reads and drives the signal of that port.
//!
//! Refused: an interface port without a modport or without a connection (`EQV0160`), a modport
//! member that is not an input or output port (`EQV0161`), an array of interface instances and an
//! interface with a port that is not an input (`EQV0162`).

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;

use crate::ast::Node;
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "an interface port: the ports `<port>.<member>` of the module, one for each member of the modport named by the connection, 25.5"; "InterfacePort");
    Supported("SymbolKind", "a modport of an interface instance: its input and output ports give the ports of a module that uses it, 25.5"; "Modport");
    Supported("SymbolKind", "a member of a modport: an input or an output port that names a variable or net of the interface, 25.5"; "ModportPort");
};

/// Maps a construct of an interface that has no rule yet into `bm`: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`.
pub fn map_member(_bm: &mut BodyMap<'_>, member: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(member, "an interface construct"))
}
