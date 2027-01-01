//! What a unit has beside its expressions that has no form here.

use downto::design::{
    Attribute, Attributed, Known, Mode, Part, ProcessOrigin, RegionKind, Segment, StmtKind, Unit,
};
use downto::word::{Driven, Item, ItemKind, Rule, Signal, Source};

use std::collections::BTreeSet;

use super::shape;
use super::unit::Body;
use crate::vhdl::{integer_width, literal};
use crate::{LINKAGE, NoteKind};

impl Body<'_, '_> {
    /// Reports every construct of the unit that is not lowered, and notes what is left out.
    pub(super) fn survey(&mut self) {
        let unit = &self.du.unit;
        for part in &unit.pending {
            // The attributes of other declarations than those of the unit are pending always.
            if *part != Part::Attributes {
                let text = format!("{}: not in downto", part.word());
                self.log.report(self.home, text);
            }
        }
        for part in &self.word.pending {
            let text = format!("{}: not in downto", part.word());
            self.log.report(self.home, text);
        }
        for (name, literals, span) in shape::enumerations(self.du) {
            let bits = integer_width(0, i64::try_from(literals).unwrap_or(i64::MAX) - 1).0;
            let short = name.rsplit('.').next().unwrap_or(&name);
            let text = format!(
                "enumeration type `{short}` uses binary encoding ({bits} bits, {literals} literals)"
            );
            self.log.note(NoteKind::Encoding, self.place(span), text);
        }
        self.survey_ports();
        self.survey_regions();
        self.survey_attributes();
        for refusal in &self.word.refusals {
            let why = match refusal.unknown {
                Some(unknown) => format!(": {}", self.explanation(unknown)),
                None => String::new(),
            };
            let text = format!("{} ({}){why}", refusal.message, refusal.reason.code());
            self.log.report(self.place(refusal.span), text);
        }
        for process in &self.word.processes {
            for span in &process.assertions {
                let text = "an assertion or report statement has no effect on the logic";
                self.log.note(NoteKind::Ignored, self.place(*span), text);
            }
        }
        self.survey_waits();
        for process in &unit.processes {
            // `downto` has an error for PSL, so no source gets here with it.
            if process.origin == ProcessOrigin::Psl {
                self.log.report(self.place(process.span), "PSL directive");
            }
        }
        for item in &self.word.items {
            self.survey_item(item);
        }
        for signal in &self.word.signals {
            self.survey_signal(signal);
        }
    }

    fn survey_ports(&mut self) {
        let unit = &self.du.unit;
        for port in &unit.ports {
            let what = match port.mode {
                Mode::In | Mode::Out | Mode::Buffer => continue,
                Mode::Inout => "port of mode inout",
                Mode::Linkage => LINKAGE,
            };
            let at = self.place(unit.objects[port.object.index()].span);
            self.log.report(at, what);
        }
    }

    fn survey_regions(&mut self) {
        for region in &self.du.unit.regions {
            let at = self.place(region.span);
            if let Some(unknown) = region.undeclared {
                self.log.report(at, self.explanation(unknown));
            }
            match &region.kind {
                RegionKind::Block { guard, .. } => {
                    if guard.is_some() {
                        self.log.report(at, "guarded block");
                    }
                }
                RegionKind::Unknown(unknown) => self.log.report(at, self.explanation(*unknown)),
                RegionKind::DesignEntity
                | RegionKind::ForGenerate { .. }
                | RegionKind::Alternative { .. } => {}
            }
        }
    }

    /// `keep` is for the register or latch that holds the object, and `foreign` puts other logic in
    /// the place of the unit.
    /// On a type or a component they say nothing about the logic of this unit, and `downto` refuses
    /// the call of a foreign subprogram.
    fn survey_attributes(&mut self) {
        let unit = &self.du.unit;
        for attribute in &unit.attributes {
            let path = &unit.declarations[attribute.declaration.index()].path;
            let Some(Segment::Name { name, .. }) = path.last() else {
                continue;
            };
            let is_here = !matches!(attribute.of, Attributed::Declaration(_));
            // The attributes of the bundled packages have no place.
            let Some(at) = self.log.place(self.du.span(attribute.span)) else {
                continue;
            };
            match (name.as_str(), attribute.of) {
                ("keep", Attributed::Object(object)) if !is_off(unit, attribute) => {
                    self.kept.insert(object.0, at);
                }
                ("keep", Attributed::Object(_)) => {}
                ("keep" | "foreign", _) if is_here => {
                    self.log.report(at, format!("attribute `{name}`"));
                }
                _ => {
                    let text = format!("the attribute `{name}` has no effect on the logic");
                    self.log.note(NoteKind::Ignored, at, text);
                }
            }
        }
        self.survey_kept();
    }

    /// Notes each signal or variable with the attribute `keep` that no register or latch holds.
    fn survey_kept(&mut self) {
        let mut held = BTreeSet::new();
        for item in &self.word.items {
            if matches!(
                item.kind,
                ItemKind::Register { .. } | ItemKind::Latch { .. }
            ) {
                held.extend(match item.target.of {
                    Driven::Object(object) => Some(object.0),
                    Driven::State(state) => Some(self.word.states[state.index()].variable.0),
                    Driven::Global(_) => None,
                });
            }
        }
        for (object, at) in &self.kept {
            if !held.contains(object) {
                let name = &self.du.unit.objects[*object as usize].name;
                let text = format!(
                    "no register or latch holds `{name}`, so its attribute `keep` has no effect"
                );
                self.log.note(NoteKind::Ignored, *at, text);
            }
        }
    }

    /// A process that waits first does not drive its signals until the first event.
    fn survey_waits(&mut self) {
        let unit = &self.du.unit;
        for item in &self.word.items {
            if !matches!(item.kind, ItemKind::Assign { .. }) {
                continue;
            }
            let Some([first, _, ..]) =
                (unit.processes.get(item.process.index())).map(|process| process.body.as_slice())
            else {
                continue;
            };
            let first = &unit.stmts[first.index()];
            if matches!(first.kind, StmtKind::Wait { .. }) {
                let text = "the wait before the first run of a process has no effect on the logic";
                self.log
                    .note(NoteKind::Ignored, self.place(first.span), text);
            }
        }
    }

    fn survey_item(&mut self, item: &Item) {
        let at = self.item_place(item);
        let what = match &item.kind {
            ItemKind::Assign { .. } => match item.target.of {
                Driven::Object(_) => None,
                Driven::Global(_) => Some("assignment to a signal outside the unit"),
                Driven::State(_) => Some("variable that keeps its value"),
            },
            ItemKind::Register { .. } => Some("register"),
            ItemKind::Latch { .. } => Some("latch"),
            ItemKind::Tristate { .. } => Some("three-state driver"),
        };
        if let Some(what) = what {
            self.log.report(at, what);
        }
        if item.delay.is_some() {
            let text = "the delay of an assignment has no effect on the logic";
            self.log.note(NoteKind::Ignored, at, text);
        }
    }

    fn survey_signal(&mut self, signal: &Signal) {
        let Driven::Object(object) = signal.signal else {
            // The item that drives it is refused.
            return;
        };
        let object = self.word.object(self.du, object);
        let (name, at) = (object.name.clone(), self.place(object.span));
        if signal.forced.driving || signal.forced.effective {
            self.log
                .report(at, format!("signal `{name}` that is forced"));
        }
        let is_driven = signal.sources.iter().any(|source| match source {
            Source::Item(item) => {
                matches!(self.word.items[item.index()].kind, ItemKind::Assign { .. })
            }
            Source::Block { .. } | Source::Instance { .. } => true,
            Source::Process(_) | Source::Unknown => false,
        });
        if object.init.is_some() && is_driven {
            let text = format!(
                "the initial value of signal `{name}` has no effect where the signal is driven"
            );
            self.log.note(NoteKind::Ignored, at, text);
        }
        // With a refusal that is the cause.
        if signal.sources.contains(&Source::Unknown) && self.word.refusals.is_empty() {
            let text = format!("signal `{name}` with a source that is not known");
            self.log.report(at, text);
        }
        let mut rules = vec![&signal.resolution];
        while let Some(rule) = rules.pop() {
            match rule {
                // `downto` refuses the signal, and the refusal is reported.
                Rule::Unresolved | Rule::Resolved | Rule::Refused(_) => {}
                Rule::Function { .. } => {
                    let text = format!("signal `{name}` with a resolution function of the user");
                    self.log.report(at, text);
                }
                Rule::Elements(rule) => rules.push(rule),
                Rule::Fields(fields) => rules.extend(fields),
            }
        }
    }
}

/// Whether the value of an attribute says no, as `false`, `"false"` or 0.
fn is_off(unit: &Unit, attribute: &Attribute) -> bool {
    let (Known::Known(ty), Known::Known(value)) = (attribute.ty, &attribute.value) else {
        return false;
    };
    literal(unit, value, ty).is_some_and(|text| {
        let text = text.trim_matches(['"', '\'']).to_lowercase();
        matches!(text.as_str(), "false" | "no" | "0")
    })
}
