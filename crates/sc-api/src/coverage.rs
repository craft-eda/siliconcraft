//! Construct tables: how a reader treats each construct of its format's reference.

/// How a reader treats a construct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Read and used.
    Supported,
    /// Skipped with a note.
    Ignored,
    /// Skipped with a warning, because skipping it can make results optimistic. Only the SDC
    /// reader has such rows; the other readers treat them as ignored.
    Warned,
    /// Rejected with an error.
    Error,
}

/// One row of a construct table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Construct {
    /// The enclosing construct, such as a group name.
    pub context: &'static str,
    /// The construct name.
    pub name: &'static str,
    /// How it is treated.
    pub support: Support,
    /// A short note for the coverage page.
    pub note: &'static str,
}

/// Builds a construct table. Each line is `Kind("context", "note"; "name", ...);` where `Kind`
/// is a [`Support`] variant; all names on the line share the context and the note.
#[macro_export]
macro_rules! construct_table {
    ($($kind:ident($ctx:expr, $note:expr; $($name:expr),+ $(,)?));+ $(;)?) => {
        &[$($($crate::coverage::Construct {
            context: $ctx,
            name: $name,
            support: $crate::coverage::Support::$kind,
            note: $note,
        }),+),+]
    };
}

/// `1 time` or `N times`, for the count in a folded message.
#[must_use]
pub fn times(count: u64) -> String {
    if count == 1 {
        "1 time".to_owned()
    } else {
        format!("{count} times")
    }
}

/// The message of the diagnostic for an ignored construct seen `count` times.
#[must_use]
pub fn ignored_message(construct: &str, context: &str, count: u64, note: &str) -> String {
    let tail = if note.is_empty() {
        String::new()
    } else {
        format!(": {note}")
    };
    format!(
        "ignored `{construct}` in `{context}` ({}){tail}",
        times(count)
    )
}

#[cfg(test)]
mod tests {
    use super::{Construct, Support};

    use super::{ignored_message, times};

    #[test]
    fn times_and_message() {
        assert_eq!(times(1), "1 time");
        assert_eq!(times(3), "3 times");
        assert_eq!(
            ignored_message("wait", "statement", 2, ""),
            "ignored `wait` in `statement` (2 times)"
        );
        assert_eq!(
            ignored_message("wait", "statement", 1, "lost"),
            "ignored `wait` in `statement` (1 time): lost"
        );
    }

    const TABLE: &[Construct] = crate::construct_table! {
        Supported("ctx", "read"; "a", "b");
        Ignored("ctx", "skipped"; "c");
    };

    #[test]
    fn construct_table_expands_in_any_crate() {
        assert_eq!(TABLE.len(), 3);
        assert_eq!(TABLE[1].name, "b");
        assert_eq!(TABLE[1].note, "read");
        assert_eq!(TABLE[2].support, Support::Ignored);
    }
}
