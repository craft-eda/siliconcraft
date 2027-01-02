//! Read-only inspection of a design: object properties, hierarchy, name search and the endpoints
//! of a net. The queries that start from a net take a [`NetIndex`]. Plain functions over a [`Design`], paged by a creation-order cursor.
//!
//! A cursor is the position after the last row returned, so it is stable while the design does
//! not change. Row ids are creation order. Work per call is bounded by the page size and the
//! rows scanned to fill it. Nothing here holds a lease, a catalog or a budget.

mod commands;
mod connect;
pub mod ctree;
mod find;
mod hier;
mod hierarchy;
mod index;
pub mod markers;
pub mod model;
mod names;
mod net;
mod properties;
mod session;
mod shapes;

pub(crate) use commands::add_all;
pub use commands::{KindParam, MatchParam, PageOut};
pub use connect::{Connection, Dir, PinPoint, instance_connections, net_points};
pub use find::{FindError, FindOut, FindQuery, Found, Mode, find};
pub use hier::check as hier_check;
pub use hierarchy::hierarchy;
pub use index::{LazyNetIndex, NetIndex};
pub use markers::{
    MarkerFilter, MarkerFindRequest, MarkerItem, MarkerObject, MarkerOwner, MarkerPage,
    MarkerSource,
};
pub use names::{Built, Children, ObjectIndex};
pub use net::{Endpoint, net_endpoints, net_endpoints_in};
pub use properties::{Properties, instance_rect, properties};
pub use shapes::{NetShapeRow, NetShapes, net_shapes};

use craft_db::Design;

/// Largest page and longest name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most rows in one page.
    pub max_page: usize,
    /// Longest name or path in a reply, in bytes; longer text is cut.
    pub max_text: usize,
    /// Most other pins listed for one net of an instance (the nearest ones); more is a cut.
    pub max_nearest: usize,
    /// Most rectangles in one reply of net geometry.
    pub max_shapes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_page: 1000,
            max_text: 4096,
            max_nearest: 256,
            max_shapes: 50_000,
        }
    }
}

/// The kinds of object that can be inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Module,
    Instance,
    Net,
    Pin,
    Port,
    /// A node of a clock tree of the record; no row of a table (see `ctree.rs`).
    CtreeNode,
    /// A marker of a rule check; no row of a table (see `markers.rs`).
    Marker,
    /// A node of the recorded hierarchy; no row of a table (see `hier.rs`).
    HierNode,
}

impl Kind {
    /// The name used in URLs and replies.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Kind::Module => "module",
            Kind::Instance => "instance",
            Kind::Net => "net",
            Kind::Pin => "pin",
            Kind::Port => "port",
            Kind::CtreeNode => "ctree_node",
            Kind::Marker => "marker",
            Kind::HierNode => "hier_node",
        }
    }

    /// The kind with this name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Kind> {
        [
            Kind::Module,
            Kind::Instance,
            Kind::Net,
            Kind::Pin,
            Kind::Port,
            Kind::CtreeNode,
            Kind::Marker,
            Kind::HierNode,
        ]
        .into_iter()
        .find(|k| k.name() == name)
    }
}

/// Why an inspection failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// A parameter is outside what the call accepts.
    InvalidParams,
    /// The object does not exist (or is deleted).
    NotFound,
    /// Two objects have the name.
    Ambiguous,
    /// The name index of the design cannot be built.
    Index,
}

/// A failed inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub(crate) fn invalid(message: &str) -> Error {
    Error {
        kind: ErrorKind::InvalidParams,
        message: message.to_owned(),
    }
}

pub(crate) fn not_found(message: &str) -> Error {
    Error {
        kind: ErrorKind::NotFound,
        message: message.to_owned(),
    }
}

/// One page and the cursor of the next, if there is more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<u64>,
}

/// A row of a hierarchy or search page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub id: u32,
    pub name: String,
    /// The module that contains it, for instances and nets.
    pub module: Option<String>,
    /// True for an instance of a module and for a module with instances.
    pub has_children: bool,
}

pub(crate) fn text(d: &Design, name: u32, limits: &Limits) -> String {
    let s: &str = d.names.get(name);
    cut(s, limits.max_text).to_owned()
}

/// `s` cut to the text limit, as an owned string.
pub(crate) fn text_of(s: &str, limits: &Limits) -> String {
    cut(s, limits.max_text).to_owned()
}

pub(crate) fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn page_limit(limit: usize, limits: &Limits) -> Result<usize, Error> {
    if limit == 0 || limit > limits.max_page {
        return Err(invalid("page size is zero or above the limit"));
    }
    Ok(limit)
}

pub(crate) fn module_live(d: &Design, raw: u32) -> bool {
    raw < d.modules.len() && *d.modules.alive.get(raw)
}

pub(crate) fn instance_live(d: &Design, raw: u32) -> bool {
    raw < d.insts.len() && *d.insts.alive.get(raw) && module_live(d, d.insts.parent.get(raw).raw())
}

pub(crate) fn net_live(d: &Design, raw: u32) -> bool {
    raw < d.nets.len() && *d.nets.alive.get(raw) && module_live(d, d.nets.parent.get(raw).raw())
}

#[cfg(test)]
mod tests;
