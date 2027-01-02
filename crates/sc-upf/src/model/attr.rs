//! `set_design_attributes` (6.41) and `set_port_attributes` (6.48).
//!
//! The options that are "equivalent to `-attribute {UPF_x value}`" (6.41, 6.48) are kept as
//! that attribute, so the model has one form. Which port a command reaches, and which of two
//! commands wins for a port (5.7.7), is decided by [`crate::resolve()`].

use craft_core::hier_name::HierPath;

use super::strategy::ElementList;

/// `set_design_attributes` (6.41).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DesignAttrs {
    /// `-models`: the models as written (`.` is the module of the current scope, kept as that
    /// module). `None` if `-elements` was given.
    pub models: Option<Vec<String>>,
    /// `-elements`; `None` if `-models` was given.
    pub elements: ElementList,
    /// `-exclude_elements`.
    pub exclude: ElementList,
    /// The attributes, in order: the `-attribute` pairs, then the options of 6.41 as the
    /// predefined attribute they are equivalent to.
    pub attributes: Vec<(String, String)>,
}

/// A port a command names: `a`, `a[3]`, `u1/A`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortName {
    /// The instance whose port it is (the design top instance for a port of the top), from
    /// the top of the design; `None` for a simple name of a model (`-model`).
    pub instance: Option<HierPath>,
    /// The port name.
    pub port: String,
    /// The select as written, `[3]` or `[3:0]`; `None` for the whole port.
    pub part: Option<String>,
}

/// A direction of `-applies_to` (6.48).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
pub enum PortDir {
    /// `inputs`
    Inputs,
    /// `outputs`
    Outputs,
    /// `inouts`
    Inouts,
}

impl PortDir {
    /// The value as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PortDir::Inputs => "inputs",
            PortDir::Outputs => "outputs",
            PortDir::Inouts => "inouts",
        }
    }
}

/// `set_port_attributes` (6.48).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PortAttrs {
    /// `-model`: the module or library cell as written; `.` is kept as the module of the
    /// current scope.
    pub model: Option<String>,
    /// `-elements`: the instances whose ports are attributed.
    pub elements: ElementList,
    /// `-exclude_elements`.
    pub exclude_elements: ElementList,
    /// `-ports`.
    pub ports: Option<Vec<PortName>>,
    /// `-exclude_ports`.
    pub exclude_ports: Option<Vec<PortName>>,
    /// `-applies_to`; `None` is every direction.
    pub applies_to: Option<Vec<PortDir>>,
    /// The attributes, in order: the `-attribute` pairs, then the options of 6.48 as the
    /// predefined attribute they are equivalent to.
    pub attributes: Vec<(String, String)>,
}
