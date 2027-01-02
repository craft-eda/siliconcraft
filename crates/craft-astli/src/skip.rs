//! The text that a translate-off comment takes out of a source.

use std::borrow::Cow;
use std::ops::Range;

use astli_syntax::{SyntaxKind, tokenize};
use craft_frontend::exchange::bundle::TRANSLATE_OFF_FORMATS;

/// A source without its regions.
pub(crate) struct Skipped<'a> {
    /// The text, with a space for each byte of a region: what is left keeps its place.
    pub(crate) text: Cow<'a, str>,
    /// Each region, from its start comment to its end comment.
    pub(crate) regions: Vec<Range<usize>>,
    /// The start comment that no end comment follows.
    pub(crate) unclosed: Option<Range<usize>>,
}

/// Takes the regions of the formats [`TRANSLATE_OFF_FORMATS`] out of `text`. The first two words
/// of a comment start a region, and the first comment with the end words of its format ends it.
pub(crate) fn skip(text: &str) -> Skipped<'_> {
    let formats = TRANSLATE_OFF_FORMATS.map(|format| {
        let mut words = format.split(',');
        [(); 3].map(|()| words.next().unwrap_or_default())
    });
    let mut out = Skipped {
        text: Cow::Borrowed(text),
        regions: Vec::new(),
        unclosed: None,
    };
    // Most sources have no region, and the lexer reads each source again later.
    if !formats.iter().any(|[_, start, _]| text.contains(start)) {
        return out;
    }
    let (mut base, mut at) = (0, 0);
    let mut tokens = tokenize(text).into_iter();
    while let Some(token) = tokens.next() {
        let place = base + token.start as usize..base + token.end as usize;
        if place.start < at {
            if place.end > at {
                // A region ends inside a token when it holds, say, the start of a comment.
                base = at;
                tokens = tokenize(text.get(at..).unwrap_or_default()).into_iter();
            }
            continue;
        }
        if !matches!(
            token.kind,
            SyntaxKind::LINE_COMMENT | SyntaxKind::BLOCK_COMMENT
        ) {
            continue;
        }
        let comment = text.get(place.clone()).unwrap_or_default();
        let format = formats
            .iter()
            .find(|[common, start, _]| begins(comment, common, start));
        let Some([common, _, end]) = format else {
            continue;
        };
        let Some(end) = end_of_region(text, place.end, common, end) else {
            out.unclosed = Some(place);
            break;
        };
        out.regions.push(place.start..end);
        at = end;
    }
    if !out.regions.is_empty() {
        let mut left = text.as_bytes().to_vec();
        for region in &out.regions {
            if let Some(skipped) = left.get_mut(region.clone()) {
                skipped.fill(b' ');
            }
        }
        // A region begins and ends at a character, so what is left is still UTF-8.
        out.text = Cow::Owned(String::from_utf8_lossy(&left).into_owned());
    }
    out
}

/// Whether the first two words of `comment` are `first` and `second`.
fn begins(comment: &str, first: &str, second: &str) -> bool {
    let mut rest = comment.get(2..).unwrap_or_default();
    [first, second].iter().all(|word| {
        rest = rest.trim_start_matches([' ', '\t']);
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
        let (found, after) = rest.split_at(end.unwrap_or(rest.len()));
        rest = after;
        found == *word
    })
}

/// The end of the first comment from `at` that begins with `common` and `end`. The text of a
/// region is not lexed: it can hold anything.
fn end_of_region(text: &str, at: usize, common: &str, end: &str) -> Option<usize> {
    let rest = text.get(at..)?;
    let start = (0..rest.len()).find(|start| {
        rest.get(*start..).is_some_and(|comment| {
            (comment.starts_with("//") || comment.starts_with("/*")) && begins(comment, common, end)
        })
    })?;
    let comment = rest.get(start..)?;
    let length = if comment.starts_with("//") {
        comment.find(['\n', '\r']).unwrap_or(comment.len())
    } else {
        // An open comment reaches the end of the text.
        let close = comment.get(2..)?.find("*/");
        close.map_or(comment.len(), |close| close + 4)
    };
    Some(at + start + length)
}
