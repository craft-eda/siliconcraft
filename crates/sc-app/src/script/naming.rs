//! The step paths of script calls.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;

use crate::codes;
use crate::flow::StepPath;

/// True if `s` is one step path segment: `[a-z][a-z0-9_]*`.
pub(crate) fn is_segment(s: &str) -> bool {
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_lowercase)
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// Gives every call of a run its step path, unique in the run.
#[derive(Debug, Default)]
pub(crate) struct Namer {
    used: BTreeSet<String>,
}

impl Namer {
    /// The path of a call of `command` inside the procedures `procs` (outermost first), with
    /// `label` in place of the command if given: the procedures, then the label or the
    /// command, joined by dots. A path taken before gets `_2`, `_3`, ... on its last segment,
    /// the first that is free.
    ///
    /// # Errors
    /// `APP1308` if a procedure name or the label is not one step path segment.
    pub(crate) fn path(
        &mut self,
        procs: &[String],
        command: &str,
        label: Option<&str>,
    ) -> Result<StepPath, Diagnostic> {
        for (what, name) in procs
            .iter()
            .map(|p| ("procedure", p.as_str()))
            .chain(label.map(|l| ("label", l)))
        {
            if !is_segment(name) {
                return Err(Diagnostic::new(
                    codes::SCRIPT_NAME,
                    format!(
                        "the {what} name `{name}` is not one step path segment: use lower-case \
                         letters, digits and underscores, starting with a letter"
                    ),
                ));
            }
        }
        let mut base = procs.join(".");
        if !base.is_empty() {
            base.push('.');
        }
        base.push_str(label.unwrap_or(command));
        let mut path = base.clone();
        let mut n: u64 = 1;
        while self.used.contains(&path) {
            n += 1;
            path = format!("{base}_{n}");
        }
        let step = StepPath::parse(&path)?;
        self.used.insert(path);
        Ok(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &mut Namer, procs: &[&str], command: &str, label: Option<&str>) -> String {
        let procs: Vec<String> = procs.iter().map(|s| (*s).to_owned()).collect();
        n.path(&procs, command, label).unwrap().as_str().to_owned()
    }

    #[test]
    fn a_repeated_path_gets_the_first_free_counter() {
        let mut n = Namer::default();
        assert_eq!(names(&mut n, &[], "place.global", None), "place.global");
        assert_eq!(names(&mut n, &[], "place.global", None), "place.global_2");
        assert_eq!(names(&mut n, &[], "x", Some("place")), "place");
        assert_eq!(names(&mut n, &[], "x", Some("place_3")), "place_3");
        assert_eq!(names(&mut n, &[], "x", Some("place")), "place_2");
        assert_eq!(names(&mut n, &[], "x", Some("place")), "place_4");
    }

    #[test]
    fn bad_names_are_app1308() {
        let mut n = Namer::default();
        for (procs, label) in [
            (vec!["Repair".to_owned()], None),
            (vec!["a::b".to_owned()], None),
            (Vec::new(), Some("2nd")),
            (Vec::new(), Some("a.b")),
            (Vec::new(), Some("")),
        ] {
            let e = n.path(&procs, "t.grow", label).unwrap_err();
            assert_eq!(e.code().as_str(), "APP1308", "{procs:?} {label:?}");
        }
    }
}
