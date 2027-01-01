//! What a unit has beside its expressions that has no form here.

use downto::design::{
    Attributed, InstanceId, Mode, Part, ProcessOrigin, RegionId, RegionKind, Segment, StmtKind,
};
use downto::word::{Driven, Item, ItemKind, Rule, Signal, Source};

use super::shape;
use super::unit::Body;
use crate::vhdl::integer_width;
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
        for (i, instance) in unit.instances.iter().enumerate() {
            let text = format!(
                "instance `{}`",
                self.instance(InstanceId(super::unit::id(i)))
            );
            self.log.report(self.place(instance.span), text);
        }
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
                RegionKind::Block { guard, ports, .. } => {
                    if guard.is_some() {
                        self.log.report(at, "guarded block");
                    }
                    if !ports.is_empty() {
                        self.log.report(at, "block with ports");
                    }
                }
                RegionKind::Unknown(unknown) => self.log.report(at, self.explanation(*unknown)),
                RegionKind::DesignEntity
                | RegionKind::ForGenerate { .. }
                | RegionKind::Alternative { .. } => {}
            }
        }
    }

    /// `keep` changes what may be done to the logic, and `foreign` puts other logic in its place.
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
            if is_here && matches!(name.as_str(), "keep" | "foreign") {
                self.log.report(at, format!("attribute `{name}`"));
            } else {
                let text = format!("the attribute `{name}` has no effect on the logic");
                self.log.note(NoteKind::Ignored, at, text);
            }
        }
    }

    /// A process that waits first does not drive its signals until the first event.
    fn survey_waits(&mut self) {
        let unit = &self.du.unit;
        for item in &self.word.items {
            // A register without an asynchronous branch changes at an event alone.
            let is_level = match &item.kind {
                ItemKind::Register { asynchronous, .. } => !asynchronous.is_empty(),
                ItemKind::Assign { .. } | ItemKind::Latch { .. } | ItemKind::Tristate { .. } => {
                    true
                }
            };
            if !is_level {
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
        match &item.kind {
            _ if matches!(item.target.of, Driven::Global(_)) => {
                self.log
                    .report(at, "assignment to a signal outside the unit");
            }
            ItemKind::Assign { .. } | ItemKind::Register { .. } | ItemKind::Latch { .. } => {}
            ItemKind::Tristate { .. } => self.log.report(at, "three-state driver"),
        }
        if item.delay.is_some() {
            let text = "the delay of an assignment has no effect on the logic";
            self.log.note(NoteKind::Ignored, at, text);
        }
    }

    fn survey_signal(&mut self, signal: &Signal) {
        let object = match signal.signal {
            Driven::Object(object) => object,
            Driven::Global(global) => {
                // An item that drives it is refused.
                let is_port =
                    |s: &Source| matches!(s, Source::Block { .. } | Source::Instance { .. });
                if signal.sources.iter().any(is_port) {
                    let at = self.place(self.du.unit.globals[global.index()].span);
                    self.log
                        .report(at, "signal outside the unit that a port map drives");
                }
                return;
            }
            // Its item alone drives it.
            Driven::State(_) => return,
        };
        let object = self.word.object(self.du, object);
        let (name, at) = (object.name.clone(), self.place(object.span));
        if signal.forced.driving || signal.forced.effective {
            self.log
                .report(at, format!("signal `{name}` that is forced"));
        }
        let (mut is_driven, mut is_open) = (false, false);
        for source in &signal.sources {
            match source {
                Source::Item(item) => {
                    let kind = &self.word.items[item.index()].kind;
                    is_driven |= matches!(kind, ItemKind::Assign { .. });
                }
                Source::External { by, .. } => {
                    let text = format!("signal `{name}` that `{by}` drives by an external name");
                    self.log.report(at, text);
                }
                Source::Unknown => is_open = true,
                // The process, the block or the instance is refused.
                Source::Process(_) | Source::Block { .. } | Source::Instance { .. } => {}
            }
        }
        if object.init.is_some() && is_driven {
            let text = format!(
                "the initial value of signal `{name}` has no effect where the signal is driven"
            );
            self.log.note(NoteKind::Ignored, at, text);
        }
        // With a refusal that is the cause.
        if is_open && self.word.refusals.is_empty() {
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

    /// The label of an instance with those of the blocks around it.
    fn instance(&self, id: InstanceId) -> String {
        let unit = &self.du.unit;
        let instance = &unit.instances[id.index()];
        let mut names = vec![instance.label.to_string()];
        let mut at: Option<RegionId> = Some(instance.region);
        while let Some(region) = at.map(|r| &unit.regions[r.index()]) {
            names.extend(region.label.as_ref().map(ToString::to_string));
            at = region.parent;
        }
        names.reverse();
        names.join(".")
    }
}
