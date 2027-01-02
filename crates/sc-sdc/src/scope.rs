//! Where object names resolve: the current instance and the hierarchy separator.
//!
//! SDC 2.2 (p12) makes the current instance the reference point of all object names, and
//! lists six characters that may separate hierarchy levels, `/` by default. The constraint
//! model holds neither: it keeps names as text in which `/` splits levels. The reader
//! therefore rewrites every name it can to that form (levels joined by `/`, starting at the
//! top) and rejects the rest. The forms and the rewrite are those of `craft_core::hier_name`
//! (`Form::Flat` and `Form::Sdc(sep)`); this module does not spell a separator itself.

use craft_core::hier_name::{self, Form, HierPath, respell};

/// The default hierarchy separator of SDC (SDC 2.2, p12). It is also the separator of the
/// model's form; `craft_core::hier_name` owns that form.
pub const DEFAULT_SEP: char = '/';

/// The hierarchy separators SDC 2.2 lists (p12).
pub const SEPARATORS: [char; 6] = ['/', '@', '^', '#', '.', '|'];

/// The names in force when a command is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The levels of the current instance below the top, in the model's form. Empty is the top.
    pub instance: HierPath,
    /// The hierarchy separator.
    pub sep: char,
}

impl Default for Scope {
    fn default() -> Self {
        Scope {
            instance: HierPath::root(),
            sep: DEFAULT_SEP,
        }
    }
}

impl Scope {
    /// The start of the current instance path for a message: at most 60 bytes, then `...`. A
    /// message must not copy a path of any length.
    #[must_use]
    pub fn short(&self) -> String {
        let flat = self.instance.as_flat();
        if flat.len() <= 60 {
            return flat.to_owned();
        }
        let mut end = 60;
        while !flat.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &flat[..end])
    }

    /// The current instance as a path in the model's form, such as `u1/u2`.
    #[must_use]
    pub fn path(&self) -> String {
        self.instance.as_flat().to_owned()
    }
}

/// `text`, written with the separator `sep`, in the model's form.
///
/// # Errors
///
/// The reason, when `sep` is not `/` and the text has a `/`: it would be part of a level name,
/// and the model cannot tell it from a level boundary.
pub fn model_name(text: &str, sep: char) -> Result<String, String> {
    if sep == DEFAULT_SEP {
        return Ok(text.to_owned());
    }
    if text.contains('\\') {
        return Err(format!(
            "`{text}` has a backslash, which may escape the separator `{sep}`; the reader \
             reads no escapes in names, so it cannot tell where the levels split"
        ));
    }
    if hier_name::has_sep(text) {
        return Err(format!(
            "`{text}` has a `/` while `{sep}` separates levels; the model splits names at `/`, \
             so a `/` inside a level name cannot be told from a level boundary"
        ));
    }
    Ok(respell(Form::Sdc(sep), Form::Flat, text))
}

/// Checks the name of an object that has no hierarchy (a port or a clock): under a separator
/// other than `/`, neither `/` nor the separator may be in it, because either could be read as
/// a level boundary.
///
/// # Errors
///
/// The reason, when the name has one of them.
pub fn flat_name(text: &str, sep: char) -> Result<(), String> {
    if sep != DEFAULT_SEP && (hier_name::has_sep(text) || text.contains('\\') || text.contains(sep))
    {
        return Err(format!(
            "`{text}` has a `/`, a backslash or a `{sep}`, and with `{sep}` as the separator the reader \
             cannot tell whether that splits levels"
        ));
    }
    Ok(())
}
