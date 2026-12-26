//! The statements and attributes that the design leaves out, found in the syntax tree.
//!
//! `downto` lists processes and attributes as pending for every unit, whether or not the unit
//! has any. The syntax tree of the design entity says which there are.

use downto::design::{RegionKind, SourceSpan, SpanId};
use downto::{SyntaxKind, SyntaxNode};
use std::ops::Range;

use super::Adapter;

/// The first and second word of the comments that a synthesis tool stops to read the text at.
const OFF: [[&str; 2]; 6] = [
    ["synthesis", "translate_off"],
    ["synthesis", "synthesis_off"],
    ["synopsys", "translate_off"],
    ["synopsys", "synthesis_off"],
    ["pragma", "translate_off"],
    ["pragma", "synthesis_off"],
];

impl Adapter<'_> {
    /// Reports the comments that switch the text after them off: `downto` reads that text, so
    /// what it declares and drives would be in the design.
    pub(super) fn scan_directives(&mut self) {
        for source in self.sources {
            let mut start = 0;
            for line in source.text.split_inclusive('\n') {
                if let Some((before, comment)) = line.split_once("--") {
                    let comment = comment.trim_end();
                    let words: Vec<String> = comment
                        .split_whitespace()
                        .take(2)
                        .map(str::to_lowercase)
                        .collect();
                    if OFF.iter().any(|off| words == off) {
                        let from = start + before.len();
                        self.report_at(
                            &source.path.into(),
                            from..from + 2 + comment.len(),
                            "translate_off directive: not in downto".to_owned(),
                        );
                    }
                }
                start += line.len();
            }
        }
    }

    /// The entity declaration and the architecture body of the unit, with the index of the
    /// file in the design.
    fn unit_nodes(&mut self) -> Vec<(u32, SyntaxNode)> {
        let unit = &self.du().unit;
        [
            (SyntaxKind::EntityDeclaration, unit.entity_span),
            (SyntaxKind::ArchitectureBody, unit.architecture_span),
        ]
        .into_iter()
        .filter_map(|(kind, span)| self.syntax(kind, span))
        .collect()
    }

    fn syntax(&mut self, kind: SyntaxKind, span: SpanId) -> Option<(u32, SyntaxNode)> {
        let at = self.du().span(span);
        let id = self.design.files[at.file as usize].id;
        let place = id.0 as usize;
        let Some(source) = self.sources.get(place) else {
            self.report(span, "design unit without a source text");
            return None;
        };
        let tree = self.trees.entry(place).or_insert_with(|| {
            downto::parse(downto::Source {
                id,
                text: source.text,
            })
            .tree
        });
        let node = tree
            .descendants()
            .find(|n| n.kind() == kind && covers(&n.text_range(), &at));
        if node.is_none() {
            self.report(span, "design unit without a syntax tree");
        }
        node.map(|n| (at.file, n))
    }

    /// Reports the processes and the procedure calls, and records the assertions and the PSL
    /// that are left out.
    pub(super) fn scan_statements(&mut self) {
        for (file, root) in self.unit_nodes() {
            for node in root.descendants() {
                let found = match node.kind() {
                    SyntaxKind::ProcessStatement => Found::Missing("process statement"),
                    SyntaxKind::ConcurrentProcedureCall => {
                        Found::Missing("concurrent procedure call")
                    }
                    SyntaxKind::AmbiguousInstantiationOrCall
                        if !self.is_instance(file, &node.text_range()) =>
                    {
                        Found::Missing("concurrent procedure call")
                    }
                    SyntaxKind::ConcurrentAssertion => {
                        Found::Ignored("concurrent", "concurrent assertion")
                    }
                    SyntaxKind::PslDirective | SyntaxKind::PslDeclaration => {
                        Found::Ignored("verification", "psl directive")
                    }
                    SyntaxKind::DisconnectionSpecification => {
                        Found::Missing("disconnection specification")
                    }
                    _ => continue,
                };
                if self.elaborated(file, &node, &root) {
                    self.found(file, &node, found);
                }
            }
        }
    }

    /// Reports the attributes that change the logic, and records the others.
    pub(super) fn scan_attributes(&mut self) {
        for (file, root) in self.unit_nodes() {
            for node in root.descendants() {
                if node.kind() != SyntaxKind::AttributeSpecification
                    || !self.elaborated(file, &node, &root)
                {
                    continue;
                }
                let name = node
                    .significant_tokens()
                    .nth(1)
                    .map(|t| t.text().to_lowercase())
                    .unwrap_or_default();
                let found = match name.as_str() {
                    "keep" => Found::Missing("attribute keep"),
                    "foreign" => Found::Missing("attribute foreign"),
                    _ => Found::Ignored("declaration", "attribute specification"),
                };
                self.found(file, &node, found);
            }
        }
    }

    fn found(&mut self, file: u32, node: &SyntaxNode, found: Found) {
        let file = &self.design.files[file as usize];
        let range = significant(node);
        match found {
            Found::Missing(construct) => {
                let path = file.path.clone();
                self.report_at(&path, range, format!("{construct}: not in downto"));
            }
            Found::Ignored(context, name) => {
                // Both fit: the length of every source was checked.
                if let (Ok(start), Ok(end)) = (super::offset(range.start), super::offset(range.end))
                {
                    let file = file.id.0;
                    let span = sc_frontend::exchange::model::Span { file, start, end };
                    self.ignore(context, name, span);
                }
            }
        }
    }

    fn is_instance(&self, file: u32, range: &Range<usize>) -> bool {
        let du = self.du();
        du.unit.instances.iter().any(|i| {
            let at = du.span(i.span);
            at.file == file && range.contains(&at.start)
        })
    }

    /// Whether every generate statement around `node` has a block for the part that holds it.
    fn elaborated(&self, file: u32, node: &SyntaxNode, root: &SyntaxNode) -> bool {
        let mut inner = node.clone();
        while let Some(outer) = inner.parent() {
            if !self.has_block(file, &outer, &inner) {
                return false;
            }
            if outer.text_range() == root.text_range() && outer.kind() == root.kind() {
                break;
            }
            inner = outer;
        }
        true
    }

    /// Whether `part`, a child of `statement`, has a block in the design: true for the parts
    /// of anything but a generate statement.
    fn has_block(&self, file: u32, statement: &SyntaxNode, part: &SyntaxNode) -> bool {
        let position = match statement.kind() {
            SyntaxKind::ForGenerate => None,
            SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate => statement
                .children()
                .filter(|c| {
                    matches!(
                        c.kind(),
                        SyntaxKind::IfGenerateBranch | SyntaxKind::CaseGenerateAlternative
                    )
                })
                .position(|c| c.text_range() == part.text_range()),
            _ => return true,
        };
        let label = statement
            .first_significant_token()
            .map(|t| t.text_range())
            .unwrap_or_default();
        let du = self.du();
        du.unit.regions.iter().any(|r| {
            let at = du.span(r.span);
            let here = at.file == file && (at.start..at.end) == label;
            match &r.kind {
                RegionKind::ForGenerate { .. } => here && position.is_none(),
                // The place of an alternative with a label of its own is that label.
                RegionKind::Alternative { position: p, .. } => {
                    position == Some(*p as usize)
                        && (here || at.file == file && part.text_range().contains(&at.start))
                }
                RegionKind::Unknown(_) => here,
                RegionKind::DesignEntity | RegionKind::Block { .. } => false,
            }
        })
    }
}

/// What the scan found.
#[derive(Clone, Copy)]
enum Found {
    /// A part of the logic that the design does not have.
    Missing(&'static str),
    /// A row of the construct table that is ignored: its context and name.
    Ignored(&'static str, &'static str),
}

fn covers(range: &Range<usize>, at: &SourceSpan) -> bool {
    range.start <= at.start && at.end <= range.end
}

/// The range of `node` from its first to its last token that is no white space or comment.
fn significant(node: &SyntaxNode) -> Range<usize> {
    let range = node.text_range();
    let start = node
        .first_significant_token()
        .map_or(range.start, |t| t.text_range().start);
    let end = node
        .significant_tokens()
        .last()
        .map_or(range.end, |t| t.text_range().end);
    start..end
}
