//! What a module instantiates, and what of it has no form in the Word IR.

use astli_ir::{
    Bits, Direction, Instance, Link, Module, ModuleId, Modules, NodeKind, Of, Part, Source,
};
use astli_sema::{Arg, SymbolKind};

use super::{module, names};
use crate::Unsupported;
use crate::design::Read;

/// What is known of a module before it is built.
pub(crate) struct Survey {
    /// The modules it instantiates with the number of instances of each statement, in order.
    pub(crate) callees: Vec<(ModuleId, u32)>,
    /// The frame of `astli` that it is built from.
    pub(crate) frame: usize,
    /// Whether it is an `extern` declaration.
    pub(crate) prototype: bool,
    /// Whether it has a port that is no input, and nothing in it.
    pub(crate) is_empty: bool,
    pub(super) unsupported: Vec<Unsupported>,
}

impl Survey {
    pub(crate) fn of(read: &Read, modules: &Modules<'_>, md: &Module) -> Survey {
        let has_output = md.ports.iter().any(|p| p.direction != Direction::Input);
        let mut survey = Survey {
            callees: Vec::new(),
            frame: md.frame,
            prototype: md.prototype,
            is_empty: has_output && md.nodes.is_empty() && md.instances.is_empty(),
            unsupported: Vec::new(),
        };
        let mut say = |source: Source, construct: String| {
            survey.unsupported.push(Unsupported {
                construct,
                place: read.place(source.file, source.span),
            });
        };
        ports(read, md, &mut say);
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
                Of::Module(id) => {
                    survey.callees.push((*id, count(instance)));
                    // The order of the pins in a library means nothing.
                    if read.is_generated(modules.definition(*id).file)
                        && by_position(read, instance)
                    {
                        let construct = format!(
                            "the connections by position of `{}` to a library cell",
                            instance.name
                        );
                        say(instance.source, construct);
                    }
                }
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
                        // A callee says what is no pad of its `inout` ports.
                        if !matches!(
                            connection.direction,
                            Some(Direction::Output | Direction::Inout)
                        ) {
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

/// Says each port of `md` that has no form.
fn ports(read: &Read, md: &Module, say: &mut impl FnMut(Source, String)) {
    for port in &md.ports {
        let signal = &md[port.signal];
        let declared = signal.declared;
        let name = &read.elaboration.design().symbol(declared).name;
        let construct = match port.direction {
            // A signal of an interface without a modport is one too, and is no pad.
            Direction::Inout if signal.name != name.text => {
                format!("the `inout` port `{}`", signal.name)
            }
            Direction::Ref => format!("the `ref` port `{}`", signal.name),
            _ if names::leaves(&signal.ty).is_some() => continue,
            Direction::Input | Direction::Output | Direction::Inout => {
                format!("the type of the port `{}`", signal.name)
            }
        };
        let source = Source {
            frame: md.frame,
            file: declared.file,
            span: name.span,
        };
        say(source, construct);
    }
}

/// How many instances `instance` is: the elements of an array of them.
pub(super) fn count(instance: &Instance) -> u32 {
    let dims = instance.dims.iter().flatten();
    dims.fold(1, |n, (left, right)| {
        let size = left.abs_diff(*right).saturating_add(1);
        n.saturating_mul(u32::try_from(size).unwrap_or(u32::MAX))
    })
}

/// Whether a port of `instance` is connected by its place in the list.
fn by_position(read: &Read, instance: &Instance) -> bool {
    let kind = &read.elaboration.design().symbol(instance.symbol).kind;
    matches!(kind, SymbolKind::Instance(of)
        if of.connections.iter().any(|c| matches!(c, Arg::Positional(Some(_)))))
}
