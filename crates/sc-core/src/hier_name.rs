//! Hierarchical names: the one place where instance paths are built, split and parsed.
//!
//! A path is a list of segments. A segment is one name: non-empty and without the separator
//! (see [`Seg`]). A [`HierPath`] is the only key type for an instance path, so a pairing or
//! lookup cannot be keyed by a raw string that was joined or split somewhere else.
//!
//! Forms of the text of a path ([`Form`]):
//!
//! - `Flat`: the database form and the form of every netlist file. The separator is `/`, the
//!   default `DIVIDERCHAR` of DEF (LEF/DEF 5.8 Language Reference, DEF `DIVIDERCHAR`) and the
//!   default hierarchy separator of SDC (SDC Format Application Note, section 2.2). A generate
//!   name such as `g[0].u` is one segment.
//! - `Sdc(sep)`: the form of a design that set `set_hierarchy_separator sep`. Parsing splits at
//!   `sep` only. With `Sdc('.')` a text such as `g[0].u.x` is ambiguous (three segments here);
//!   callers decide such cases, for example by trying the longest match against the design.
//!
//! Messages and register labels use [`HierPath::display`] (`.` between segments, IEEE 1800-2023
//! section 23.6). It is write-only and lossy: a segment that contains `.` (`g[0].u`) is
//! indistinguishable from two segments, so there is no way to parse it back.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

/// The separator of the flat form. A crate that needs the character as a value (a divider that
/// it hands to a reader) takes it from here, never from a literal.
pub const SEP: char = '/';
/// [`SEP`] as text.
const SEP_STR: &str = "/";

/// Why a text is not a segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegError {
    /// The segment is empty.
    Empty,
    /// The segment contains the separator `/`.
    Separator {
        /// The refused segment text.
        seg: String,
    },
}

impl fmt::Display for SegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty name segment"),
            Self::Separator { seg } => {
                write!(
                    f,
                    "name segment `{seg}` contains the hierarchy separator `{SEP}`"
                )
            }
        }
    }
}

impl std::error::Error for SegError {}

/// One name of a path: non-empty and without `/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seg<'a>(&'a str);

impl<'a> Seg<'a> {
    /// The text of the segment.
    #[must_use]
    pub fn as_str(self) -> &'a str {
        self.0
    }
}

/// Checks `text` as one segment.
///
/// # Errors
/// [`SegError::Empty`] for an empty text, [`SegError::Separator`] when it contains `/`.
pub fn seg(text: &str) -> Result<Seg<'_>, SegError> {
    if text.is_empty() {
        Err(SegError::Empty)
    } else if text.contains(SEP) {
        Err(SegError::Separator {
            seg: text.to_string(),
        })
    } else {
        Ok(Seg(text))
    }
}

/// The text form of a path that can be parsed back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Database and netlist files: separator `/`.
    Flat,
    /// `set_hierarchy_separator` of an SDC file.
    Sdc(char),
}

impl Form {
    fn sep(self) -> char {
        match self {
            Self::Flat => SEP,
            Self::Sdc(c) => c,
        }
    }
}

/// An instance path.
///
/// Stored as the flat text in one shared `str`, so a clone is a reference count and the hash
/// is that of the text. Equal paths have equal text (the form is canonical: segments joined
/// by `/`, no empty segment), so `Eq` and `Hash` are those of the text. `Ord` compares segment
/// by segment, not the text (`a/b` sorts before `a-b` although `-` is below `/`).
///
/// Memory: 16 bytes for the handle, plus per built path 16 bytes of counters and the text.
/// Nothing deduplicates: two paths built separately with the same text are two allocations,
/// and only a clone shares. There is no interner, no global state and no allocation per
/// segment: one allocation per built path, none per clone. The root path is the empty text.
/// The type is opaque, so an interned representation can replace it without an API change.
///
/// Fields are private: a path is built only by [`HierPath::root`], [`HierPath::parse`] and
/// [`HierPath::join`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct HierPath(Arc<str>);

/// The root, [`HierPath::root`].
impl Default for HierPath {
    fn default() -> Self {
        Self::root()
    }
}

impl HierPath {
    /// The empty path (the top of the design).
    #[must_use]
    pub fn root() -> Self {
        Self(Arc::from(""))
    }

    /// Parses `text` in `form`. The empty text is the root.
    ///
    /// # Errors
    /// [`SegError::Empty`] for an empty piece (`a//b`, a leading or trailing separator),
    /// [`SegError::Separator`] for a piece that contains `/` (only possible in a form whose
    /// separator is not `/`).
    pub fn parse(form: Form, text: &str) -> Result<Self, SegError> {
        if text.is_empty() {
            return Ok(Self::root());
        }
        let sep = form.sep();
        let mut out = String::with_capacity(text.len());
        for (i, piece) in text.split(sep).enumerate() {
            let s = seg(piece)?;
            if i > 0 {
                out.push(SEP);
            }
            out.push_str(s.0);
        }
        Ok(Self(Arc::from(out)))
    }

    /// This path followed by `leaf`.
    #[must_use]
    pub fn join(&self, leaf: Seg<'_>) -> Self {
        let mut out = String::with_capacity(self.0.len() + 1 + leaf.0.len());
        out.push_str(&self.0);
        if !self.is_root() {
            out.push(SEP);
        }
        out.push_str(leaf.0);
        Self(Arc::from(out))
    }

    /// This path followed by every segment of `rel`: one allocation.
    #[must_use]
    pub fn concat(&self, rel: &Self) -> Self {
        if rel.is_root() {
            return self.clone();
        }
        if self.is_root() {
            return rel.clone();
        }
        let mut out = String::with_capacity(self.0.len() + 1 + rel.0.len());
        out.push_str(&self.0);
        out.push(SEP);
        out.push_str(&rel.0);
        Self(Arc::from(out))
    }

    /// True for the root path.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The pattern `rest` below this path, as flat text (`rest` alone for the root).
    ///
    /// A pattern is unchecked text (wildcards, empty pieces): it is never parsed back as a
    /// `HierPath`.
    #[must_use]
    pub fn pattern_below(&self, rest: &str) -> String {
        let mut out = String::with_capacity(self.0.len() + 1 + rest.len());
        out.push_str(&self.0);
        if !self.is_root() {
            out.push(SEP);
        }
        out.push_str(rest);
        out
    }

    /// The flat text of this path. No allocation.
    #[must_use]
    pub fn as_flat(&self) -> &str {
        &self.0
    }

    /// The text for messages and register labels: segments joined by `.`.
    ///
    /// Lossy and write-only: a segment that contains `.` cannot be told from two segments, so
    /// the text is never parsed back.
    #[must_use]
    pub fn display(&self) -> String {
        self.0.replace(SEP, ".")
    }

    /// The segments, root first. Borrows, no allocation.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        split(&self.0)
    }

    /// The scope path and the local name, `None` for the root.
    #[must_use]
    pub fn split_leaf(&self) -> Option<(Self, &str)> {
        if self.is_root() {
            return None;
        }
        let (scope, leaf) = split_leaf(&self.0);
        Some((scope.map_or_else(Self::root, |s| Self(Arc::from(s))), leaf))
    }

    /// The (prefix, rest) splits at every separator, longest prefix first. Borrows, no
    /// allocation. Parse a prefix with `HierPath::parse(Form::Flat, ..)` to use it as a key.
    pub fn scopes(&self) -> impl Iterator<Item = (&str, &str)> {
        scopes(&self.0)
    }

    /// The flat text of the pin `pin` of this instance. The root has no pins: its result is
    /// the bare pin name, which [`HierPath::split_pin`] does not accept back.
    #[must_use]
    pub fn pin(&self, pin: Seg<'_>) -> String {
        let mut out = String::with_capacity(self.0.len() + 1 + pin.0.len());
        self::pin(&mut out, &self.0, pin);
        out
    }

    /// Splits the flat pin text `inst/pin` into the instance path and the pin name.
    ///
    /// Returns `None` when there is no separator, the pin is empty or the instance part is not
    /// a non-root path (`/A`, `a//A`, `a/`).
    #[must_use]
    pub fn split_pin(flat_pin: &str) -> Option<(Self, &str)> {
        let (inst, pin) = split_pin(flat_pin)?;
        let inst = Self::parse(Form::Flat, inst).ok()?;
        (!pin.is_empty() && !inst.is_root()).then_some((inst, pin))
    }

    /// The flat name of the object `local` of this scope: the path, the separator, `local`.
    /// The root gives `local` alone.
    ///
    /// `local` is unchecked text: an object name may contain `/` (an escaped identifier), which
    /// is why this is not a path and callers that need one check the name with [`seg`] first.
    #[must_use]
    pub fn object(&self, local: &str) -> String {
        self.object_parts(local).concat()
    }

    /// The pieces of [`HierPath::object`], for a hash or a comparison without building the text.
    #[must_use]
    pub fn object_parts<'a>(&'a self, local: &'a str) -> [&'a str; 3] {
        object_parts(&self.0, local)
    }

    /// The text of this path in `form`.
    ///
    /// # Errors
    /// [`SegError::Separator`] when `form` is `Sdc(sep)` and a segment contains `sep`: the text
    /// would not parse back to this path. `Flat` never fails.
    pub fn render(&self, form: Form) -> Result<String, SegError> {
        if form == Form::Flat {
            return Ok(self.as_flat().to_string());
        }
        let mut out = String::with_capacity(self.0.len());
        render(form, self.segments().map(Seg), &mut out)?;
        Ok(out)
    }
}

impl Ord for HierPath {
    fn cmp(&self, other: &Self) -> Ordering {
        self.segments().cmp(other.segments())
    }
}

impl PartialOrd for HierPath {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The flat text: canonical, so the encoding of equal paths is equal. It is a newtype struct of
/// the text: the encodings of `serde_json` and `postcard` see only the text, and a serializer
/// that collects the paths of a value (the power intent record does) can tell them from other
/// text by the struct name `HierPath`.
#[cfg(feature = "serde")]
impl serde::Serialize for HierPath {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_newtype_struct("HierPath", self.as_flat())
    }
}

/// Reads the flat text back through [`HierPath::parse`], so a text that is no path is an error.
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for HierPath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str> as serde::Deserialize>::deserialize(d)?;
        HierPath::parse(Form::Flat, &text).map_err(|e| serde::de::Error::custom(format!("{e:?}")))
    }
}

impl fmt::Debug for HierPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HierPath({:?})", &*self.0)
    }
}

/// The segments of the flat text `flat`, root first. Borrows, no allocation. The empty text
/// has none.
///
/// This and the helpers below take unchecked text and expect canonical flat text (no empty
/// segment, as [`HierPath::as_flat`] gives). On other text they split at every `/` and yield
/// empty pieces (`a//b` gives `a`, an empty piece and `b`); use [`HierPath::parse`] to check text first.
pub fn split(flat: &str) -> impl Iterator<Item = &str> {
    (!flat.is_empty())
        .then(|| flat.split(SEP))
        .into_iter()
        .flatten()
}

/// The scope path and the local name of the flat text `flat`.
#[must_use]
pub fn split_leaf(flat: &str) -> (Option<&str>, &str) {
    match flat.rsplit_once(SEP) {
        Some((scope, leaf)) => (Some(scope), leaf),
        None => (None, flat),
    }
}

/// The (prefix, rest) split at every separator of `flat`, longest prefix first.
pub fn scopes(flat: &str) -> impl Iterator<Item = (&str, &str)> {
    flat.rmatch_indices(SEP)
        .map(|(i, _)| (&flat[..i], &flat[i + 1..]))
}

/// The pieces of the flat name of `local` in the scope with the flat path `scope` (`""` is the
/// top): `scope`, the separator unless `scope` is empty, and `local`. Unchecked text.
#[must_use]
pub fn object_parts<'a>(scope: &'a str, local: &'a str) -> [&'a str; 3] {
    [scope, if scope.is_empty() { "" } else { SEP_STR }, local]
}

/// The local part of the flat name `name` in the scope with the flat path `scope` (`""` is the
/// top, whose local part is the whole name), `None` when `name` is not an object of that scope's
/// level: the inverse of [`object`] for a scope that is known, with no search for a scope.
#[must_use]
pub fn local_in<'a>(scope: &str, name: &'a str) -> Option<&'a str> {
    if scope.is_empty() {
        return Some(name);
    }
    name.strip_prefix(scope)?.strip_prefix(SEP)
}

/// The flat name of `local` in the scope with the flat path `scope`: [`object_parts`] joined.
#[must_use]
pub fn object(scope: &str, local: &str) -> String {
    object_parts(scope, local).concat()
}

/// The flat text of the port bit `port[bit]` of the scope with the flat path `scope` (`""` is the
/// top): `scope/port[bit]`, or `scope/port` for a scalar port (`bit` is `None`). This is the one
/// place that makes the text of a boundary pin.
#[must_use]
pub fn port_pin(scope: &str, port: &str, bit: Option<impl Into<i64>>) -> String {
    match bit {
        Some(b) => object(scope, &crate::names::bus_bit_name(port, b)),
        None => object(scope, port),
    }
}

/// The local name of the boundary buffer on the port bit `port[bit]` of a scope that a constraint
/// names (`bit` is `None` for a scalar port): `port[bit]$pin`, or `port$pin`. The flat name of the
/// cell is [`object_parts`] of the scope path and this name. This is the one place that makes it.
#[must_use]
pub fn boundary_pin_local(port: &str, bit: Option<u32>) -> String {
    match bit {
        Some(b) => format!("{port}[{b}]$pin"),
        None => format!("{port}$pin"),
    }
}

/// The pieces of the scope prefix of the instance `name` under the scope with prefix `parent`:
/// `parent`, `name` and a trailing separator (`""` is the top's prefix, `u1/` the prefix of
/// the instance `u1` of the top). Unchecked text.
#[must_use]
pub fn scope_prefix_parts<'a>(parent: &'a str, name: &'a str) -> [&'a str; 3] {
    [parent, name, SEP_STR]
}

/// The part of the flat text `path` below the scope `scope`: `Some("")` for the scope itself,
/// `Some(rest)` when `path` is `scope`, the separator and `rest`, `None` outside the scope. The
/// empty scope (the top) holds every path. A scope is a whole number of segments, so `a/bc` is
/// not below `a/b`. Unchecked text, as [`split`]. This is the one scope test.
#[must_use]
pub fn below<'a>(scope: &str, path: &'a str) -> Option<&'a str> {
    if scope.is_empty() {
        return Some(path);
    }
    let rest = path.strip_prefix(scope)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(SEP)
    }
}

/// Appends the separator to `out` unless `out` is empty: the step before the next segment of a
/// text that is built piece by piece. Unchecked text.
pub fn push_join(out: &mut String) {
    if !out.is_empty() {
        out.push(SEP);
    }
}

/// The flat text of the pieces `segs`, joined by the separator, an empty piece included. The
/// empty list gives the empty text. Unchecked text, as [`split`]: it is for a piece list that is
/// not a path (a pattern, a message), a checked path is built with [`HierPath::parse`] and
/// [`HierPath::join`].
#[must_use]
pub fn join<'a>(segs: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    // `Flat` does not check the pieces, so this cannot fail.
    let _ = render(Form::Flat, segs.into_iter().map(Seg), &mut out);
    out
}

/// The rooted name of the flat path `flat`: the separator and `flat`. Unchecked text.
#[must_use]
pub fn rooted(flat: &str) -> String {
    let mut out = String::with_capacity(1 + flat.len());
    out.push(SEP);
    out.push_str(flat);
    out
}

/// The prefix of every name below the scope with the flat path `scope`: `scope` and the
/// separator (`""` is the top and has the prefix `/`). Unchecked text.
#[must_use]
pub fn prefix_of(scope: &str) -> String {
    scope_prefix(scope, "")
}

/// The prefix of every name below the instance `name` of the scope with the prefix `parent`
/// (see [`scope_prefix_parts`]), as text.
#[must_use]
pub fn scope_prefix(parent: &str, name: &str) -> String {
    scope_prefix_parts(parent, name).concat()
}

/// Appends the flat pin text `inst/pin` to `out`. An empty `inst_flat` (the root) gives the
/// bare pin name, which [`split_pin`] does not accept back.
pub fn pin(out: &mut String, inst_flat: &str, pin: Seg<'_>) {
    if !inst_flat.is_empty() {
        out.push_str(inst_flat);
        out.push(SEP);
    }
    out.push_str(pin.0);
}

/// Splits the flat pin text at its last separator into (instance, pin). Unchecked: `/A` gives
/// an empty instance and `a/` an empty pin; [`HierPath::split_pin`] refuses both. The root's
/// pin text has no separator and gives `None`.
#[must_use]
pub fn split_pin(flat_pin: &str) -> Option<(&str, &str)> {
    flat_pin.rsplit_once(SEP)
}

/// Appends the text of `segs` in `form` to `out`.
///
/// # Errors
/// [`SegError::Separator`] when `form` is `Sdc(sep)` and a segment contains `sep`.
pub fn render<'a>(
    form: Form,
    segs: impl IntoIterator<Item = Seg<'a>>,
    out: &mut String,
) -> Result<(), SegError> {
    let sep = form.sep();
    for (i, s) in segs.into_iter().enumerate() {
        if matches!(form, Form::Sdc(_)) && s.0.contains(sep) {
            return Err(SegError::Separator {
                seg: s.0.to_string(),
            });
        }
        if i > 0 {
            out.push(sep);
        }
        out.push_str(s.0);
    }
    Ok(())
}

/// Parses `text` in `form` into borrowed segments.
///
/// # Errors
/// As [`HierPath::parse`].
pub fn parse(form: Form, text: &str) -> Result<Vec<&str>, SegError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    text.split(form.sep())
        .map(|p| seg(p).map(Seg::as_str))
        .collect()
}

/// `text` spelled in `to` instead of `from`: every separator of `from` becomes the separator of
/// `to`.
///
/// Unchecked, for text that may be a pattern (empty pieces and wildcards pass through). A piece
/// that holds the separator of `to` is not detected, so the caller must have refused or ruled
/// out such text. The `Sdc(sep)` form is also the form of the `DIVIDERCHAR` of a DEF file.
///
/// - SDC reader: refuses a name with `/` or `\` first when the separator is not `/`.
/// - DEF reader: a name with an escaped divider (`a\/b`) is read as `a/b`, the flat name the
///   database gives an instance path that holds a `/`, so the divider of the file and a `/` in
///   a name both become the flat separator.
#[must_use]
pub fn respell(from: Form, to: Form, text: &str) -> String {
    text.replace(from.sep(), &to.sep().to_string())
}

/// True when `c` is the separator of the flat form.
#[must_use]
pub fn is_sep(c: char) -> bool {
    c == SEP
}

/// True when the flat text `text` holds a separator. Unchecked text, as [`split`].
#[must_use]
pub fn has_sep(text: &str) -> bool {
    text.contains(SEP)
}

/// True when the flat text `text` begins with a separator. Unchecked text, as [`split`].
#[must_use]
pub fn starts_with_sep(text: &str) -> bool {
    text.starts_with(SEP)
}
