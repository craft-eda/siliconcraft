//! The plain text of a Markdown or MDX page, as the site's Satteri plugins see it: runs of text
//! and code spans. Code blocks, HTML, links, images and front matter are skipped, and any other
//! markup ends a run. `cite` and `codelinks` check the pages with it.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// One piece of plain text of a page.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    /// A run of text; soft line breaks are `\n`.
    Text(Run),
    /// The content of a code span.
    Code(Run),
}

/// Text with the source offsets of its parts.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Run {
    pub text: String,
    /// For each part: its start in `text` and in the source.
    starts: Vec<(usize, usize)>,
}

impl Run {
    fn push(&mut self, s: &str, source: usize) {
        self.starts.push((self.text.len(), source));
        self.text.push_str(s);
    }

    /// The source offset of the part that holds byte `i` of the text.
    pub fn source_at(&self, i: usize) -> usize {
        let p = self.starts.partition_point(|&(r, _)| r <= i).max(1) - 1;
        self.starts.get(p).map_or(0, |s| s.1)
    }
}

/// The Markdown options that come closest to the site's processor (GFM, front matter).
fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

/// The pieces of plain text of `page`, in order.
pub fn pieces(page: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut run = Run::default();
    let mut skip = 0usize;
    let flush = |run: &mut Run, out: &mut Vec<Piece>| {
        if !run.text.is_empty() {
            out.push(Piece::Text(std::mem::take(run)));
        }
    };
    for (event, range) in Parser::new_ext(page, options()).into_offset_iter() {
        match event {
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::MetadataBlock(_),
            ) => {
                flush(&mut run, &mut out);
                skip += 1;
            }
            Event::End(
                TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::Link
                | TagEnd::Image
                | TagEnd::MetadataBlock(_),
            ) => skip -= 1,
            Event::Text(t) if skip == 0 => run.push(&t, range.start),
            Event::SoftBreak if skip == 0 => run.push("\n", range.start),
            Event::Code(c) if skip == 0 => {
                flush(&mut run, &mut out);
                let mut code = Run::default();
                code.push(&c, range.start);
                out.push(Piece::Code(code));
            }
            _ => flush(&mut run, &mut out),
        }
    }
    flush(&mut run, &mut out);
    out
}

/// The 1-based line of a source offset.
pub fn line_of(page: &str, offset: usize) -> usize {
    page[..offset.min(page.len())].matches('\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(page: &str) -> Vec<String> {
        pieces(page)
            .into_iter()
            .map(|p| match p {
                Piece::Text(r) => format!("T:{}", r.text),
                Piece::Code(r) => format!("C:{}", r.text),
            })
            .collect()
    }

    #[test]
    fn splits_text_and_code_and_skips_the_rest() {
        let page = "---\ntitle: x\n---\nA *b* `c`\nd [e](f) <i>g</i>\n\n    h\n\n```\ni\n```\n";
        assert_eq!(
            texts(page),
            ["T:A ", "T:b", "T: ", "C:c", "T:\nd ", "T: ", "T:g"]
        );
    }

    #[test]
    fn source_offsets_follow_the_parts() {
        let page = "x\n\nab `cd` e\nf\n";
        let ps = pieces(page);
        let Piece::Text(r) = &ps[3] else {
            panic!("{ps:?}")
        };
        assert_eq!(r.text, " e\nf");
        assert_eq!(line_of(page, r.source_at(3)), 4);
    }
}
