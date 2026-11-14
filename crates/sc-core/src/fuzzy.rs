//! The one fuzzy matcher of names (feature `fuzzy`): the characters of a pattern in order anywhere
//! in a name, scored by `nucleo-matcher` (the scoring of fzf: a bonus for a match at the start of
//! a word, after `_`, `.` or `/`, and for consecutive characters). Smart case: case is ignored
//! unless the pattern has an upper-case letter. Names are matched as paths (`/` and `.` are
//! separators). `design.find` with `fuzzy`, the hierarchy filter and the Layers filter all call
//! it, so one pattern finds the same names everywhere.
//!
//! A [`Fuzzy`] holds the scratch space of the matcher; it is cheap to clone, one per thread.

use nucleo_matcher::pattern::{Atom, AtomKind, CaseMatching, Normalization};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// The matcher of one pattern.
#[derive(Clone)]
pub struct Fuzzy {
    atom: Atom,
    matcher: Matcher,
    buf: Vec<char>,
}

impl std::fmt::Debug for Fuzzy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fuzzy").finish_non_exhaustive()
    }
}

/// The text to score: the bytes of an ASCII name, else its characters (one per Unicode scalar
/// value, which is what the positions count).
fn haystack<'a>(name: &'a str, buf: &'a mut Vec<char>) -> Utf32Str<'a> {
    if name.is_ascii() {
        Utf32Str::Ascii(name.as_bytes())
    } else {
        buf.clear();
        buf.extend(name.chars());
        Utf32Str::Unicode(buf)
    }
}

impl Fuzzy {
    /// The matcher of `pattern`; none for an empty pattern.
    #[must_use]
    pub fn new(pattern: &str) -> Option<Fuzzy> {
        let p = pattern;
        (!p.is_empty()).then(|| Fuzzy {
            atom: Atom::new(
                p,
                CaseMatching::Smart,
                Normalization::Never,
                AtomKind::Fuzzy,
                true,
            ),
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            buf: Vec::new(),
        })
    }

    /// The score of `name`, higher is better; none when it does not hold the pattern.
    pub fn score(&mut self, name: &str) -> Option<u32> {
        let hay = haystack(name, &mut self.buf);
        self.atom.score(hay, &mut self.matcher).map(u32::from)
    }

    /// The score of `name` and the indices (in characters, Unicode scalar values) of the
    /// characters that matched, ascending; none when it does not hold the pattern.
    pub fn positions(&mut self, name: &str) -> Option<(u32, Vec<u32>)> {
        let hay = haystack(name, &mut self.buf);
        let mut pos = Vec::new();
        let score = self.atom.indices(hay, &mut self.matcher, &mut pos)?;
        pos.sort_unstable();
        pos.dedup();
        Some((u32::from(score), pos))
    }
}

/// The byte ranges of `name` of the characters at the positions `pos` (ascending character
/// indices), runs of neighbours joined: what a view marks.
#[must_use]
pub fn byte_ranges(name: &str, pos: &[u32]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut want = pos.iter().copied().peekable();
    for (i, (at, c)) in name.char_indices().enumerate() {
        let Some(&p) = want.peek() else { break };
        if u32::try_from(i).ok() != Some(p) {
            continue;
        }
        want.next();
        let end = at + c.len_utf8();
        match out.last_mut() {
            Some(l) if l.1 == at => l.1 = end,
            _ => out.push((at, end)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The characters in order, anywhere, case ignored for a lower-case pattern; the start of a
    /// word scores higher than the middle of one.
    #[test]
    fn the_characters_in_order_match_and_word_starts_score_higher() {
        let mut f = Fuzzy::new("exst").unwrap();
        assert!(f.score("ex_stage_i").is_some());
        assert!(f.score("issue_stage_i").is_none(), "no x before the s");
        assert!(
            f.score("EX_STAGE").is_some(),
            "smart case: lower case ignores case"
        );
        let mut up = Fuzzy::new("EXst").unwrap();
        assert!(
            up.score("ex_stage_i").is_none(),
            "an upper-case letter keeps case"
        );
        let mut m = Fuzzy::new("mt1").unwrap();
        assert!(m.score("metal1").is_some());
        assert!(m.score("met2").is_none());
        let mut s = Fuzzy::new("stage").unwrap();
        assert!(
            s.score("ex_stage_i").unwrap() > s.score("xxstagexx").unwrap(),
            "after a separator scores higher"
        );
        assert!(Fuzzy::new("").is_none());
    }

    #[test]
    fn positions_are_characters_and_ranges_are_bytes() {
        let mut f = Fuzzy::new("exst").unwrap();
        let (_, pos) = f.positions("ex_stage_i").unwrap();
        assert_eq!(pos, vec![0, 1, 3, 4]);
        assert_eq!(byte_ranges("ex_stage_i", &pos), vec![(0, 2), (3, 5)]);
        // A two-byte character before the match moves the bytes, not the characters.
        let mut g = Fuzzy::new("b").unwrap();
        let (_, pos) = g.positions("äb").unwrap();
        assert_eq!(pos, vec![1]);
        assert_eq!(byte_ranges("äb", &pos), vec![(2, 3)]);
    }
}
