//! What a module instantiates, and what of it has no form in the Word IR.

use astli_ir::{Bits, Direction, Link, Module, ModuleId, NodeKind, Of, Part, Source};

use super::{module, names};
use crate::Unsupported;
use crate::design::Read;

/// What is known of a module before it is built.
pub(super) struct Survey {
    /// The modules it instantiates, in the order of the instances.
    pub(super) callees: Vec<ModuleId>,
    pub(super) unsupported: Vec<Unsupported>,
}

impl Survey {
    pub(super) fn of(read: &Read, md: &Module) -> Survey {
        let mut survey = Survey {
            callees: Vec::new(),
            unsupported: Vec::new(),
        };
        let mut say = |source: Source, construct: String| {
            survey.unsupported.push(Unsupported {
                construct,
                place: read.place(source.file, source.span),
            });
        };
        let named = |declared: astli_sema::SymbolRef| Source {
            frame: md.frame,
            file: declared.file,
            span: read.elaboration.design().symbol(declared).name.span,
        };
        if md.prototype {
            say(named(md.definition), "an `extern` module".to_owned());
        }
        for port in &md.ports {
            let signal = &md[port.signal];
            let what = match port.direction {
                Direction::Input | Direction::Output => None,
                Direction::Inout => Some("the `inout` port"),
                Direction::Ref => Some("the `ref` port"),
            };
            if let Some(what) = what {
                say(named(signal.declared), format!("{what} `{}`", signal.name));
            } else if names::leaves(&signal.ty).is_none() {
                let construct = format!("the type of the port `{}`", signal.name);
                say(named(signal.declared), construct);
            }
        }
        let part = |part: &Part| -> Option<String> {
            let signal = &md[part.signal];
            if signal.width().is_none() || names::leaves(&signal.ty).is_none() {
                Some(format!("the type of `{}`", signal.name))
            } else if part.bits == Bits::Some {
                Some(format!("a write of unknown bits of `{}`", signal.name))
            } else {
                None
            }
        };
        for node in &md.nodes {
            match &node.kind {
                NodeKind::Opaque(stopped) => {
                    say(stopped.source, format!("what stops {:?}", stopped.why));
                }
                NodeKind::Simulation => {}
                NodeKind::Assign(_) | NodeKind::Reg { .. } | NodeKind::Latch { .. } => {
                    for construct in node.uses.writes.iter().filter_map(part) {
                        say(node.source, construct);
                    }
                }
            }
            if let NodeKind::Reg {
                reset: Some(reset), ..
            } = &node.kind
                && module::constant(md, reset.value).is_none()
            {
                say(
                    md[reset.value].source,
                    "an asynchronous reset value that is not constant".to_owned(),
                );
            }
        }
        for instance in &md.instances {
            match &instance.of {
                Of::Module(id) => survey.callees.push(*id),
                Of::Unknown(name) => say(
                    instance.source,
                    format!("the instance `{}` of the unknown `{name}`", instance.name),
                ),
            }
            if instance.dims.is_none() {
                let construct = format!("the unknown size of the array `{}`", instance.name);
                say(instance.source, construct);
            }
            for connection in &instance.connections {
                let at = format!("the port `{}` of `{}`", connection.port, instance.name);
                match &connection.link {
                    Link::Opaque(stopped) => {
                        say(
                            stopped.source,
                            format!("what stops {at}: {:?}", stopped.why),
                        );
                    }
                    Link::In(_) => {}
                    Link::Out(parts) => {
                        if connection.direction != Some(Direction::Output) {
                            say(instance.source, format!("{at}, which is no output"));
                        }
                        for construct in parts.iter().filter_map(part) {
                            say(instance.source, format!("{construct} at {at}"));
                        }
                    }
                }
            }
        }
        survey
    }
}
