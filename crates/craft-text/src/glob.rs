//! Step-counted wildcard matching shared by the DEF loader and the timer's name lookup.
//!
//! `*` matches any run of characters, including none. One more character stands for exactly one
//! character: `?` in SDC (SDC 2.2 application note, "Specifying Multiple Objects", p12) and `%`
//! in DEF (LEF/DEF 5.8 p536). A backslash makes the next character plain, as in the Tcl command
//! `string match` (Tcl 8.6 manual, `string(n)`, <https://www.tcl-lang.org/man/tcl8.6/TclCmd/string.htm>),
//! because SDC is Tcl (SDC 2.2 application note p7); the SDC note itself does not describe the
//! escape. The match is not path-aware: `*` runs across `/`.
//!
//! Matching is greedy with backtracking to the last `*` only, so one name costs at most about the
//! product of the pattern and the name length. Every pass of the loop, a backtrack included,
//! takes one step from a budget the caller owns, so a crafted pattern against long names cannot
//! run for ever.

/// Appends `c` to a regular expression as the character itself.
pub fn push_regex_escaped(out: &mut String, c: char) {
    if "\\.+*?()|[]{}^$#&-~".contains(c) {
        out.push('\\');
    }
    out.push(c);
}

/// One element of a compiled pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pat {
    Lit(char),
    One,
    Any,
}

/// A compiled wildcard pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pat: Vec<Pat>,
    text: String,
    /// `*` and `?` do not match `/`: see [`Pattern::parse_path`].
    path: bool,
}

impl Pattern {
    /// Compiles an SDC pattern: `*` and `?`, with `\` as the escape.
    #[must_use]
    pub fn parse(text: &str) -> Pattern {
        Self::parse_with(text, '?')
    }

    /// Compiles a pattern whose one-character wildcard is `one`. DEF uses `%`.
    #[must_use]
    pub fn parse_with(text: &str, one: char) -> Pattern {
        let mut pat = Vec::new();
        let mut it = text.chars();
        while let Some(c) = it.next() {
            pat.push(match c {
                '\\' => Pat::Lit(it.next().unwrap_or('\\')),
                '*' => Pat::Any,
                c if c == one => Pat::One,
                c => Pat::Lit(c),
            });
        }
        Pattern {
            pat,
            text: text.to_owned(),
            path: false,
        }
    }

    /// Compiles an SDC pattern that is path-aware: `*` and `?` match no `/`, so a pattern
    /// names as many levels of the hierarchy as it has `/`. The wildcards are those of
    /// [`Pattern::parse`]; the match is anchored at both ends as always.
    #[must_use]
    pub fn parse_path(text: &str) -> Pattern {
        Pattern {
            path: true,
            ..Self::parse(text)
        }
    }

    /// The pattern as a regular expression over characters, for an automaton: a literal
    /// character is itself, `*` is any run of characters (`(?s:.)*`) and the one-character
    /// wildcard is `(?s:.)`. It is meant to be anchored at both ends by the caller.
    #[must_use]
    pub fn regex(&self) -> String {
        let mut out = String::new();
        for p in &self.pat {
            match p {
                Pat::Lit(c) => push_regex_escaped(&mut out, *c),
                Pat::One => out.push_str("(?s:.)"),
                Pat::Any => out.push_str("(?s:.)*"),
            }
        }
        out
    }

    /// The literal characters the pattern starts with, up to the first wildcard.
    #[must_use]
    pub fn literal_prefix(&self) -> String {
        self.pat
            .iter()
            .map_while(|p| if let Pat::Lit(c) = p { Some(*c) } else { None })
            .collect()
    }

    /// The pattern as it was written, for messages.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The text of a pattern without wildcards, or `None` when it has one.
    #[must_use]
    pub fn literal(&self) -> Option<String> {
        self.pat
            .iter()
            .map(|p| if let Pat::Lit(c) = p { Some(*c) } else { None })
            .collect()
    }

    /// Whether `name` matches. Every step comes out of `steps`; `None` means the steps ran out.
    #[must_use]
    pub fn matches(&self, name: &str, steps: &mut u64) -> Option<bool> {
        self.matches_chars(&name.chars().collect::<Vec<_>>(), steps)
    }

    /// [`Pattern::matches`] for a name already split into characters.
    ///
    /// One step is charged for the call, one for every pass of the matching loop (a backtrack
    /// included) and one for every element of the pattern that is left when the name ends.
    #[must_use]
    pub fn matches_chars(&self, name: &[char], steps: &mut u64) -> Option<bool> {
        let pat = &self.pat;
        let mut charge = |n: usize| {
            *steps = steps.checked_sub(n as u64)?;
            Some(())
        };
        charge(1)?;
        let (mut p, mut i) = (0, 0);
        let mut star: Option<(usize, usize)> = None;
        while i < name.len() {
            charge(1)?;
            match pat.get(p) {
                Some(Pat::Any) => {
                    star = Some((p, i));
                    p += 1;
                }
                Some(Pat::One) if !(self.path && craft_core::hier_name::is_sep(name[i])) => {
                    p += 1;
                    i += 1;
                }
                Some(Pat::Lit(c)) if *c == name[i] => {
                    p += 1;
                    i += 1;
                }
                _ => match star {
                    Some((_, si)) if self.path && craft_core::hier_name::is_sep(name[si]) => {
                        return Some(false);
                    }
                    Some((sp, si)) => {
                        p = sp + 1;
                        i = si + 1;
                        star = Some((sp, si + 1));
                    }
                    None => return Some(false),
                },
            }
        }
        charge(pat.len() - p)?;
        Some(pat[p..].iter().all(|x| matches!(x, Pat::Any)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, s: &str) -> bool {
        let mut left = u64::MAX;
        Pattern::parse(p).matches(s, &mut left).unwrap()
    }

    #[test]
    fn the_regular_expression_of_a_pattern_escapes_what_is_plain() {
        assert_eq!(Pattern::parse("u*x?").regex(), "u(?s:.)*x(?s:.)");
        // A backslash makes a wildcard plain; a character that a regular expression reads as an
        // operator is escaped.
        assert_eq!(Pattern::parse("a\\*b.c[0]").regex(), "a\\*b\\.c\\[0\\]");
    }

    #[test]
    fn glob_matches_star_and_question() {
        assert!(m("u*", "u1/x") && m("*", "") && m("a*b*c", "aXbYc") && m("u?", "u1"));
        assert!(!m("u?", "u") && !m("a*b", "ac") && !m("u", "uu"));
        // `*` runs across the hierarchy separator.
        assert!(m("u1/*", "u1/a/b") && m("*/b", "u1/a/b"));
        // `%` is a plain character in SDC, and the escape makes a wildcard plain.
        assert!(m("u%", "u%") && !m("u%", "u1"));
        assert!(m("u\\?", "u?") && !m("u\\?", "u1") && m("u\\*", "u*") && !m("u\\*", "ux"));
    }

    #[test]
    fn a_path_pattern_does_not_cross_the_separator() {
        let m = |p: &str, s: &str| {
            let mut left = u64::MAX;
            Pattern::parse_path(p).matches(s, &mut left).unwrap()
        };
        assert!(m("u_padring/*/x", "u_padring/pad/x") && m("a?c", "abc") && m("*", "abc"));
        assert!(!m("u_padring/*", "u_padring/a/b") && !m("*padring/*", "u_padring/a/b"));
        assert!(!m("a?c", "a/c") && !m("*b", "a/b") && !m("a*", "a/b"));
        // The plain pattern still crosses.
        assert!(super::tests::m("u_padring/*", "u_padring/a/b"));
        // A literal `*` of the name is matched by the wildcard.
        assert!(m("u/*/*", "u/*_pad/attr?x"));
    }

    #[test]
    fn def_flavour_uses_percent() {
        let p = Pattern::parse_with("u%", '%');
        let mut left = u64::MAX;
        assert_eq!(p.matches("u1", &mut left), Some(true));
        assert_eq!(p.matches("u", &mut left), Some(false));
        // `?` is plain in DEF.
        let q = Pattern::parse_with("u?", '%');
        assert_eq!(q.matches("u?", &mut left), Some(true));
        assert_eq!(q.matches("u1", &mut left), Some(false));
    }

    #[test]
    fn as_str_is_the_written_text() {
        assert_eq!(Pattern::parse("a\\*b?").as_str(), "a\\*b?");
    }

    #[test]
    fn literal_is_none_with_a_wildcard() {
        assert_eq!(Pattern::parse("abc").literal().as_deref(), Some("abc"));
        assert_eq!(Pattern::parse("a\\*").literal().as_deref(), Some("a*"));
        assert_eq!(Pattern::parse("a*").literal(), None);
        assert_eq!(Pattern::parse("a?").literal(), None);
    }

    #[test]
    fn running_out_of_steps_is_none() {
        let p = Pattern::parse("*ab");
        let mut left = u64::MAX;
        assert_eq!(p.matches("aaaa", &mut left), Some(false));
        let used = u64::MAX - left;
        let mut exact = used;
        assert_eq!(p.matches("aaaa", &mut exact), Some(false));
        assert_eq!(exact, 0);
        let mut short = used - 1;
        assert_eq!(p.matches("aaaa", &mut short), None);
    }
}
