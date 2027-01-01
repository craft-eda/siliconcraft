//! The attribute `keep` of what a package or a subprogram declares.
//!
//! `downto` gives the attributes of a unit, and those of other declarations are pending always. The
//! syntax tree of the sources has them, each once, however many units or calls use it.

use downto::{SyntaxKind, SyntaxNode};
use std::collections::BTreeSet;

use super::{Build, Role, says_no};
use crate::{NoteKind, Source};

const KEEP: &str = "keep";

impl Build<'_> {
    /// Notes each signal and variable with the attribute `keep` in a package or a subprogram: no
    /// register or latch is that of such a declaration. Of the entities and architectures only
    /// those of modules count.
    pub(super) fn note_outside(&mut self, sources: &[Source<'_>], roles: &[Role]) {
        let design = self.log.design;
        let mut lowered = BTreeSet::new();
        for (du, role) in design.units.iter().zip(roles) {
            if matches!(role, Role::Module(_)) {
                for span in [du.unit.entity_span, du.unit.architecture_span] {
                    let at = du.span(span);
                    lowered.insert((at.file, at.start));
                }
            }
        }
        for (file, of) in (0..).zip(&design.files) {
            let Some(source) = sources.get(of.id.0 as usize) else {
                continue;
            };
            let mut parts = source.text.as_bytes().windows(KEEP.len());
            if !parts.any(|word| word.eq_ignore_ascii_case(KEEP.as_bytes())) {
                continue;
            }
            let id = of.id;
            let text = source.text;
            let tree = downto::parse(downto::Source { id, text }).tree;
            let units = tree
                .children()
                .flat_map(|unit| unit.children().collect::<Vec<_>>());
            for unit in units {
                let range = unit.text_range();
                let is_lowered = match unit.kind() {
                    SyntaxKind::EntityDeclaration | SyntaxKind::ArchitectureBody => lowered
                        .range((file, range.start)..(file, range.end))
                        .next()
                        .is_some(),
                    _ => true,
                };
                if is_lowered {
                    self.note_specifications(&unit, file);
                }
            }
        }
    }

    fn note_specifications(&mut self, unit: &SyntaxNode, file: u32) {
        for node in unit.descendants() {
            if node.kind() != SyntaxKind::AttributeSpecification {
                continue;
            }
            let Some(name) = node.significant_tokens().nth(1) else {
                continue;
            };
            let (Some(place), true) = (holder(&node), name.text().eq_ignore_ascii_case(KEEP))
            else {
                continue;
            };
            let Some(of) = node.first_child_of(SyntaxKind::EntitySpecification) else {
                continue;
            };
            let class = of.significant_tokens().last();
            let class = class.map(|t| t.text().to_lowercase()).unwrap_or_default();
            let value = node.children().last().map(|value| words(&value));
            if !matches!(class.as_str(), "signal" | "variable")
                || value.is_some_and(|text| says_no(&text))
            {
                continue;
            }
            let Some(list) = of.first_child_of(SyntaxKind::EntityNameList) else {
                continue;
            };
            let range = name.text_range();
            let span = downto::design::SourceSpan {
                file,
                start: range.start,
                end: range.end,
            };
            // The signals of a package in an architecture, or of an instance of a generic one, are
            // those of the unit.
            let is_of_unit = self.log.kept.contains(&(file, range.start));
            let (Some(at), false) = (self.log.place(span), is_of_unit) else {
                continue;
            };
            let mut note = |what: &str| {
                let text = format!(
                    "the attribute `keep` of {what} in a {place} has no effect on the logic"
                );
                self.log.note(NoteKind::Ignored, at, text);
            };
            // `all` and `others` are words of the list, and a name is a node.
            let mut names = list.children().peekable();
            if names.peek().is_none() {
                note(&format!("every {class}"));
            }
            for name in names {
                note(&format!("`{}`", words(&name)));
            }
        }
    }
}

/// The text of `node` without white space and comments.
fn words(node: &SyntaxNode) -> String {
    node.significant_tokens()
        .map(|t| t.text().to_owned())
        .collect()
}

/// The package or subprogram whose declarative part has the specification `node`, in words.
fn holder(node: &SyntaxNode) -> Option<&'static str> {
    node.ancestors().find_map(|outer| match outer.kind() {
        SyntaxKind::PackageDeclaration | SyntaxKind::PackageBody => Some(Some("package")),
        SyntaxKind::SubprogramBody => Some(Some("subprogram")),
        SyntaxKind::ProtectedTypeBody => Some(Some("protected type")),
        SyntaxKind::EntityDeclaration
        | SyntaxKind::ArchitectureBody
        | SyntaxKind::BlockStatement
        | SyntaxKind::ProcessStatement
        | SyntaxKind::GenerateStatementBody => Some(None),
        _ => None,
    })?
}
