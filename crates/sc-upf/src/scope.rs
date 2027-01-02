//! The scope of the reader: the current scope, the design top instance and the design top
//! module (6.52, 6.33, 8.3.1 a), and the names relative to them.
//!
//! `set_scope` is reader state, not a Tcl frame. Paths are from the top of the design (the
//! netlist top); a name with a leading `/` is relative to the design top instance.

use craft_core::hier_name::{Form, HierPath};

use crate::view::DesignView;

/// Where the reader is in the design.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The current scope.
    pub current: HierPath,
    /// The design top instance; the current scope is this or below it.
    pub top_instance: HierPath,
    /// The module of the design top instance.
    pub top_module: String,
}

/// Why a text is not a hierarchical name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameError {
    /// A part is empty: `a//b`, a trailing `/`.
    EmptyPart,
    /// A part has a `/` (an escaped divider), which a path of the design cannot hold.
    EscapedDivider,
}

impl Scope {
    /// The scope at the top of a design whose top module is `top_module`.
    #[must_use]
    pub fn root(top_module: &str) -> Scope {
        Scope {
            current: HierPath::root(),
            top_instance: HierPath::root(),
            top_module: top_module.to_owned(),
        }
    }

    /// The current scope as a design-relative name (6.52): `/` for the design top instance,
    /// `/a/b` below it.
    #[must_use]
    pub fn relative(&self) -> String {
        self.name_of(&self.current)
    }

    /// The design-relative name of `path` (from the top of the design): `/` for the design top
    /// instance, `/a/b` below it.
    #[must_use]
    pub fn name_of(&self, path: &HierPath) -> String {
        craft_core::hier_name::rooted(&self.relative_text(path))
    }

    /// The name of `path` below the design top instance, without the leading `/`: empty for the
    /// top instance itself.
    #[must_use]
    pub fn relative_text(&self, path: &HierPath) -> String {
        let skip = self.top_instance.segments().count();
        craft_core::hier_name::join(path.segments().skip(skip))
    }

    /// The path, from the top of the design, of the name `text`: a leading `/` makes it
    /// relative to the design top instance, else to the current scope. `/` alone is the design
    /// top instance.
    ///
    /// # Errors
    /// [`NameError`] if the name is not a hierarchical name.
    pub fn resolve(&self, text: &str) -> Result<HierPath, NameError> {
        let (base, rest) = if craft_core::hier_name::starts_with_sep(text) {
            let rest = craft_core::hier_name::join(craft_core::hier_name::split(text).skip(1));
            (&self.top_instance, rest)
        } else {
            (&self.current, text.to_owned())
        };
        if rest.is_empty() {
            return if text.is_empty() {
                Err(NameError::EmptyPart)
            } else {
                Ok(base.clone())
            };
        }
        let rel = parse_relative(&rest)?;
        Ok(base.concat(&rel))
    }

    /// The parent of the current scope in the design `view`, `None` at the design top
    /// instance.
    #[must_use]
    pub fn parent(&self, view: &dyn DesignView) -> Option<HierPath> {
        if self.current == self.top_instance {
            return None;
        }
        view.split_name(&self.current).map(|(p, _)| p)
    }
}

/// The path of the parts of `text` split at `/`; a backslash makes the next character part of
/// the name.
fn parse_relative(text: &str) -> Result<HierPath, NameError> {
    let mut parts: Vec<String> = Vec::new();
    let mut part = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('/') => return Err(NameError::EscapedDivider),
                Some(n) => part.push(n),
                None => part.push('\\'),
            },
            '/' => parts.push(std::mem::take(&mut part)),
            c => part.push(c),
        }
    }
    parts.push(part);
    if parts.iter().any(String::is_empty) {
        return Err(NameError::EmptyPart);
    }
    HierPath::parse(
        Form::Flat,
        &craft_core::hier_name::join(parts.iter().map(String::as_str)),
    )
    .map_err(|_| NameError::EmptyPart)
}
