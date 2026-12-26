//! The statements and attributes that the design leaves out, found in the syntax tree.
//!
//! `downto` lists processes and attributes as pending for every unit, whether or not the unit
//! has any. The syntax tree of the design entity says which there are.

use downto::design::{RegionKind, SourceSpan, SpanId};
use downto::{Kind, SourceId, SyntaxKind, SyntaxNode};
use std::collections::BTreeMap;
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
        for (i, source) in self.sources.iter().enumerate() {
            let lexed = downto::lex(downto::Source {
                id: SourceId(super::index(i)),
                text: source.text,
            });
            for token in lexed.tokens {
                if token.kind != Kind::Comment {
                    continue;
                }
                let text = source
                    .text
                    .get(token.span.range.clone())
                    .unwrap_or_default();
                let words = text.get(2..).unwrap_or_default().split_whitespace().take(2);
                let words: Vec<String> = words
                    .map(|w| w.trim_end_matches("*/").to_lowercase())
                    .collect();
                if OFF.iter().any(|off| words == off) {
                    let start = token.span.range.start;
                    self.report_at(
                        &source.path.into(),
                        start..start + text.trim_end().len(),
                        "translate_off directive: not in downto".to_owned(),
                    );
                }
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
        let units = self.trees.entry(place).or_insert_with(|| {
            let tree = downto::parse(downto::Source {
                id,
                text: source.text,
            })
            .tree;
            let is_unit = |n: &SyntaxNode| {
                matches!(
                    n.kind(),
                    SyntaxKind::EntityDeclaration | SyntaxKind::ArchitectureBody
                )
            };
            tree.descendants().filter(is_unit).collect()
        });
        // The design units of a file are in order and do not overlap.
        let after = units.partition_point(|n| n.text_range().start <= at.start);
        let node = after
            .checked_sub(1)
            .and_then(|i| units.get(i))
            .filter(|n| n.kind() == kind && covers(&n.text_range(), &at))
            .cloned();
        if node.is_none() {
            self.report(span, "design unit without a syntax tree");
        }
        node.map(|n| (at.file, n))
    }

    /// The first byte of each instance and region of the unit, in order.
    fn places(&self) -> Places {
        let du = self.du();
        let mut instances: Vec<(u32, usize)> = du
            .unit
            .instances
            .iter()
            .map(|i| du.span(i.span))
            .map(|at| (at.file, at.start))
            .collect();
        instances.sort_unstable();
        let mut regions: Vec<(u32, usize, usize)> = (0..)
            .zip(&du.unit.regions)
            .map(|(i, r)| (i, du.span(r.span)))
            .map(|(i, at)| (at.file, at.start, i))
            .collect();
        regions.sort_unstable();
        Places {
            instances,
            regions,
            blocks: BTreeMap::new(),
        }
    }

    /// Reports the processes and the procedure calls, and records the assertions and the PSL
    /// that are left out.
    pub(super) fn scan_statements(&mut self) {
        let mut places = self.places();
        for (file, root) in self.unit_nodes() {
            for node in root.descendants() {
                let found = match node.kind() {
                    SyntaxKind::ProcessStatement => Found::Missing("process statement"),
                    SyntaxKind::ConcurrentProcedureCall => {
                        Found::Missing("concurrent procedure call")
                    }
                    SyntaxKind::AmbiguousInstantiationOrCall
                        if !places.has_instance(file, &node.text_range()) =>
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
                if self.elaborated(&mut places, file, &node, &root) {
                    self.found(file, &node, found);
                }
            }
        }
    }

    /// Reports the attributes that change the logic, and records the others.
    pub(super) fn scan_attributes(&mut self) {
        let mut places = self.places();
        for (file, root) in self.unit_nodes() {
            for node in root.descendants() {
                if node.kind() != SyntaxKind::AttributeSpecification
                    || !self.elaborated(&mut places, file, &node, &root)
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

    /// Whether every generate statement around `node` has a block for the part that holds it.
    fn elaborated(
        &self,
        places: &mut Places,
        file: u32,
        node: &SyntaxNode,
        root: &SyntaxNode,
    ) -> bool {
        let mut inner = node.clone();
        while let Some(outer) = inner.parent() {
            if is_generate(&outer) {
                let part = inner.text_range();
                let key = (file, part.start, part.end);
                let known = places.blocks.get(&key).copied();
                let has = known.unwrap_or_else(|| self.has_block(places, file, &outer, &inner));
                places.blocks.insert(key, has);
                if !has {
                    return false;
                }
            }
            if outer.text_range() == root.text_range() && outer.kind() == root.kind() {
                break;
            }
            inner = outer;
        }
        true
    }

    /// Whether `part`, a child of the generate statement `statement`, has a block in the design.
    fn has_block(
        &self,
        places: &Places,
        file: u32,
        statement: &SyntaxNode,
        part: &SyntaxNode,
    ) -> bool {
        let position = match statement.kind() {
            SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate => statement
                .children()
                .filter(|c| {
                    matches!(
                        c.kind(),
                        SyntaxKind::IfGenerateBranch | SyntaxKind::CaseGenerateAlternative
                    )
                })
                .position(|c| c.text_range() == part.text_range()),
            _ => None,
        };
        let label = statement
            .first_significant_token()
            .map(|t| t.text_range())
            .unwrap_or_default();
        let du = self.du();
        // The place of an alternative with a label of its own is that label.
        let part = part.text_range();
        [label.start..label.start + 1, part]
            .into_iter()
            .flat_map(|range| places.regions_in(file, &range))
            .any(|&(_, start, i)| {
                let r = &du.unit.regions[i];
                let here = start == label.start && du.span(r.span).end == label.end;
                match &r.kind {
                    RegionKind::ForGenerate { .. } => here && position.is_none(),
                    RegionKind::Alternative { position: p, .. } => {
                        position == Some(*p as usize) && (here || start != label.start)
                    }
                    RegionKind::Unknown(_) => here,
                    RegionKind::DesignEntity | RegionKind::Block { .. } => false,
                }
            })
    }
}

/// Where the parts of a unit start: the index of the file in the design and the byte.
struct Places {
    instances: Vec<(u32, usize)>,
    /// With the index of the region.
    regions: Vec<(u32, usize, usize)>,
    /// The parts of generate statements that were looked at, each with whether it has a block.
    blocks: BTreeMap<(u32, usize, usize), bool>,
}

impl Places {
    fn has_instance(&self, file: u32, range: &Range<usize>) -> bool {
        let first = self.instances.partition_point(|i| *i < (file, range.start));
        self.instances
            .get(first)
            .is_some_and(|i| *i < (file, range.end))
    }

    fn regions_in(&self, file: u32, range: &Range<usize>) -> &[(u32, usize, usize)] {
        let place = |start| self.regions.partition_point(|r| (r.0, r.1) < (file, start));
        let (first, end) = (place(range.start), place(range.end));
        self.regions.get(first..end).unwrap_or_default()
    }
}

fn is_generate(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        SyntaxKind::ForGenerate | SyntaxKind::IfGenerate | SyntaxKind::CaseGenerate
    )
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
