//! Fixed command status projection and borrowed registry discovery.
use super::PublishOutcome;
use crate::session::{InteractiveReadiness, SessionViewStatus};
use sc_view::response::{PublicationStatus, Readiness};
use sc_view::{
    SessionId,
    error::{ErrorKind, ViewError},
    limits::Limits,
};
use serde::{
    Serialize,
    ser::{SerializeSeq, SerializeStruct},
};

// ID formatting, one serialized SessionId and the largest fixed worker authority error.
pub(crate) const ENCODING_SCRATCH_BYTES: usize =
    20 + 32 + crate::command_session::ACTION_STALE_MESSAGE.len();

#[derive(Serialize)]
struct Metadata<'a> {
    summary: &'a str,
    description: &'a str,
    kind: sc_view::response::RegistryCommandKind,
    stability: sc_api::command::Stability,
    undoable: bool,
    cancellable: bool,
    knobs: &'a [&'a str],
    inputs: &'a [&'a str],
    outputs: &'a [&'a str],
    plain_strings: &'a [&'a str],
    requires: &'a [sc_api::fact::Fact],
    provides: &'a [sc_api::fact::Fact],
    invalidates: &'a [sc_api::fact::Fact],
    diagnostics: &'a [&'a str],
    see_also: &'a [&'a str],
}
#[derive(Serialize)]
struct Description<'a> {
    session: SessionId,
    registry_id: &'a str,
    metadata: Metadata<'a>,
    params_schema: serde_json::Value,
    output_schema: serde_json::Value,
}
fn kind(value: sc_api::command::CommandKind) -> sc_view::response::RegistryCommandKind {
    match value {
        sc_api::command::CommandKind::Query => sc_view::response::RegistryCommandKind::Query,
        sc_api::command::CommandKind::Mutation => sc_view::response::RegistryCommandKind::Mutation,
    }
}
fn description(
    session: SessionId,
    command: &dyn sc_api::command::ErasedCommand<sc_kernel::Ctx>,
) -> Description<'_> {
    let meta = command.meta();
    Description {
        session,
        registry_id: meta.id,
        metadata: Metadata {
            summary: meta.summary,
            description: meta.description,
            kind: kind(meta.kind),
            stability: meta.stability,
            undoable: meta.undoable,
            cancellable: meta.cancellable,
            knobs: meta.knobs,
            inputs: meta.inputs,
            outputs: meta.outputs,
            plain_strings: meta.plain_strings,
            requires: meta.requires,
            provides: meta.provides,
            invalidates: meta.invalidates,
            diagnostics: meta.diagnostics,
            see_also: meta.see_also,
        },
        params_schema: command.params_schema(),
        output_schema: command.output_schema(),
    }
}
struct DescriptorBacking {
    bytes: Vec<u8>,
    _credit: super::ViewReservation,
}
struct DescriptorEntry {
    id: &'static str,
    backing: Option<DescriptorBacking>,
}
fn encode_descriptor<T: Serialize>(
    descriptor: &T,
    cap: usize,
    normal: usize,
    budget: &super::ViewBudget,
) -> Result<DescriptorBacking, ViewError> {
    let _scratch = budget.reserve(ENCODING_SCRATCH_BYTES)?;
    let (length, complete) = super::server::wire::descriptor_lengths(descriptor, cap)?;
    if complete
        .checked_add(sc_view::frame::HEADER_BYTES)
        .is_none_or(|total| total > normal)
    {
        return Err(ViewError::new(
            ErrorKind::ResourceExhausted,
            "registry descriptor exceeds normal output allowance",
        ));
    }
    let credit = budget.reserve(length)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| {
        ViewError::new(
            ErrorKind::ResourceExhausted,
            "cannot reserve registry descriptor",
        )
    })?;
    if bytes.capacity() != length {
        return Err(ViewError::new(
            ErrorKind::ResourceExhausted,
            "registry descriptor allocator layout differs from admitted capacity",
        ));
    }
    bytes.resize(length, 0);
    serde_json::to_writer(&mut bytes[..], descriptor).map_err(|_| {
        ViewError::new(
            ErrorKind::ResourceExhausted,
            "cannot encode complete registry descriptor",
        )
    })?;
    Ok(DescriptorBacking {
        bytes,
        _credit: credit,
    })
}
/// Only encoded descriptors survive trusted bootstrap; generators never run after readiness.
pub(crate) struct PreparedRegistry {
    entries: Vec<DescriptorEntry>,
    _credit: super::ViewReservation,
}
impl PreparedRegistry {
    #[cfg(test)]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.entries.capacity() * std::mem::size_of::<DescriptorEntry>()
            + self
                .entries
                .iter()
                .filter_map(|entry| entry.backing.as_ref())
                .map(|backing| backing.bytes.capacity())
                .sum::<usize>()
    }
    pub(crate) fn new(
        registry: &crate::Registry,
        session: SessionId,
        limits: &Limits,
        cancel_requests: usize,
        budget: &super::ViewBudget,
    ) -> Result<Self, ViewError> {
        let count = registry.commands().count();
        let bytes = count
            .checked_mul(std::mem::size_of::<DescriptorEntry>())
            .ok_or_else(|| {
                ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "registry descriptor index overflow",
                )
            })?;
        let credit = budget.reserve(bytes)?;
        let mut entries = Vec::new();
        entries.try_reserve_exact(count).map_err(|_| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "cannot reserve registry descriptor index",
            )
        })?;
        if entries.capacity() != count {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "registry index allocator layout differs from admitted capacity",
            ));
        }
        let cap = usize::try_from(limits.json_bytes.min(limits.frame_bytes)).map_err(|_| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "registry JSON cap exceeds platform",
            )
        })?;
        let normal = usize::try_from(limits.output_bytes_per_client)
            .map_err(|_| {
                ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "registry output cap exceeds platform",
                )
            })?
            .checked_sub(super::server::output::control_bytes(
                limits,
                cancel_requests,
            )?)
            .ok_or_else(|| {
                ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "registry normal output cap underflow",
                )
            })?;
        for command in registry.commands() {
            // This one schema pair belongs only to trusted registry construction.
            let descriptor = description(session, command);
            let backing = encode_descriptor(&descriptor, cap, normal, budget).ok();
            entries.push(DescriptorEntry {
                id: command.meta().id,
                backing,
            });
            // Both trees and their generator scratch drop before the next command.
        }
        Ok(Self {
            entries,
            _credit: credit,
        })
    }
    pub(crate) fn get(&self, id: &str) -> Result<&serde_json::value::RawValue, ViewError> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| ViewError::new(ErrorKind::InvalidParams, "registry command is unknown"))?;
        let backing = self.entries[index].backing.as_ref().ok_or_else(|| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "registry descriptor exceeded admitted storage or output limits at bootstrap",
            )
        })?;
        serde_json::from_slice(&backing.bytes).map_err(|_| {
            ViewError::new(
                ErrorKind::Internal,
                "prepared registry descriptor is invalid",
            )
        })
    }
}

pub(crate) struct RegistryPage<'a> {
    pub session: SessionId,
    pub registry: &'a crate::Registry,
    pub start: usize,
    pub count: usize,
    pub next: Option<sc_view::request::Cursor>,
}
impl Serialize for RegistryPage<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Rows<'a>(&'a RegistryPage<'a>);
        impl Serialize for Rows<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[derive(Serialize)]
                struct Row<'a> {
                    registry_id: &'a str,
                    summary: &'a str,
                    kind: sc_view::response::RegistryCommandKind,
                    undoable: bool,
                    cancellable: bool,
                }
                let mut sequence = serializer.serialize_seq(Some(self.0.count))?;
                for command in self
                    .0
                    .registry
                    .commands()
                    .skip(self.0.start)
                    .take(self.0.count)
                {
                    let meta = command.meta();
                    sequence.serialize_element(&Row {
                        registry_id: meta.id,
                        summary: meta.summary,
                        kind: kind(meta.kind),
                        undoable: meta.undoable,
                        cancellable: meta.cancellable,
                    })?;
                }
                sequence.end()
            }
        }
        let mut record = serializer.serialize_struct("RegistryListResponse", 3)?;
        record.serialize_field("session", &self.session)?;
        record.serialize_field("commands", &Rows(self))?;
        record.serialize_field("next", &self.next)?;
        record.end()
    }
}

pub(crate) fn readiness(value: InteractiveReadiness) -> Readiness {
    match value {
        InteractiveReadiness::Ready => Readiness::Ready,
        InteractiveReadiness::RecoveryBaselinePending => Readiness::RecoveryBaselinePending,
        InteractiveReadiness::InvalidCurrent => Readiness::InvalidCurrent,
        InteractiveReadiness::Unavailable => Readiness::Unavailable,
        InteractiveReadiness::Ended => Readiness::Ended,
    }
}
pub(crate) fn publication(value: &SessionViewStatus) -> PublicationStatus {
    match value {
        SessionViewStatus::Detached => PublicationStatus::Detached,
        SessionViewStatus::Ineligible => PublicationStatus::Ineligible,
        SessionViewStatus::Ended => PublicationStatus::Ended,
        SessionViewStatus::Publication(outcome) => match outcome {
            PublishOutcome::Queued => PublicationStatus::Queued,
            PublishOutcome::Full => PublicationStatus::HandoffFull,
            PublishOutcome::ResourceExhausted => PublicationStatus::ResourceExhausted,
            PublishOutcome::BaselineTooLarge => PublicationStatus::BaselineTooLarge,
            PublishOutcome::AccountingUnavailable(_) => PublicationStatus::AccountingUnavailable,
            PublishOutcome::MetadataRefused(_) => PublicationStatus::MetadataRefused,
            PublishOutcome::Closed => PublicationStatus::Closed,
        },
    }
}

#[cfg(test)]
mod descriptor_tests {
    use super::*;
    use std::sync::Arc;
    #[test]
    fn complete_descriptor_boundary_and_encoding_failure_release_credit() {
        struct FailEncoding(std::cell::Cell<usize>);
        impl Serialize for FailEncoding {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let call = self.0.get() + 1;
                self.0.set(call);
                if call == 3 {
                    return Err(serde::ser::Error::custom(
                        "injected descriptor encoding failure",
                    ));
                }
                serializer.serialize_str("descriptor")
            }
        }
        let limits = Limits::default();
        let (catalog, _publisher) = crate::view::ViewCatalog::new(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let budget = catalog.budget();
        let before = budget.available_bytes();
        let value = serde_json::json!({"session":SessionId([3;16]),"registry_id":"db.stats","metadata":{},"params_schema":{},"output_schema":{}});
        let (length, complete) =
            super::super::server::wire::descriptor_lengths(&value, usize::MAX).unwrap();
        let backing = encode_descriptor(
            &value,
            complete,
            complete + sc_view::frame::HEADER_BYTES,
            &budget,
        )
        .unwrap();
        assert_eq!(backing.bytes.len(), length);
        assert_eq!(budget.available_bytes(), before - length);
        drop(backing);
        assert_eq!(budget.available_bytes(), before);
        let error = encode_descriptor(&value, complete - 1, usize::MAX, &budget)
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("envelope exceeds JSON limit"));
        let error = encode_descriptor(
            &value,
            complete,
            complete + sc_view::frame::HEADER_BYTES - 1,
            &budget,
        )
        .err()
        .unwrap();
        assert!(error.message.contains("normal output allowance"));
        assert_eq!(budget.available_bytes(), before);

        let failing = FailEncoding(std::cell::Cell::new(0));
        let error = encode_descriptor(&failing, complete, usize::MAX, &budget)
            .err()
            .unwrap();
        assert_eq!(
            failing.0.get(),
            3,
            "failure occurs after both counts and backing admission"
        );
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(
            error
                .message
                .contains("cannot encode complete registry descriptor")
        );
        assert_eq!(budget.available_bytes(), before);
        eprintln!(
            "descriptor result={length}, full envelope={complete}, cap-minus-one refused; injected encoder backing released"
        );
    }
    #[test]
    fn index_and_encoded_backing_are_prepaid_and_release_at_last_owner() {
        let build = crate::BuildId::from_parts("0.0.0", Some("abc"), false);
        let registry = crate::Registry::standard(&build).unwrap();
        let limits = Limits::default();
        let (catalog, _publisher) = crate::view::ViewCatalog::new(
            &limits,
            crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 2,
                poll_interval: std::time::Duration::from_millis(1),
            },
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let budget = catalog.budget();
        let before = budget.available_bytes();
        let prepared = Arc::new(
            PreparedRegistry::new(&registry, SessionId([3; 16]), &limits, 1, &budget).unwrap(),
        );
        let retained = prepared.retained_bytes();
        assert_eq!(budget.available_bytes(), before - retained);
        assert_eq!(prepared.entries.len(), registry.commands().count());
        let held = Arc::clone(&prepared);
        drop(prepared);
        assert!(
            held.get("db.stats")
                .unwrap()
                .get()
                .contains("params_schema")
        );
        assert_eq!(budget.available_bytes(), before - retained);
        drop(held);
        assert_eq!(budget.available_bytes(), before);
        eprintln!(
            "registry commands={}, entry layout={}, retained index+encoded={retained}",
            registry.commands().count(),
            std::mem::size_of::<DescriptorEntry>()
        );

        let index = registry.commands().count() * std::mem::size_of::<DescriptorEntry>();
        let blocker = budget.reserve(before - index + 1).unwrap();
        let error = PreparedRegistry::new(&registry, SessionId([3; 16]), &limits, 1, &budget)
            .err()
            .unwrap();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("view byte budget"));
        assert_eq!(budget.available_bytes(), index - 1);
        drop(blocker);
        let blocker = budget.reserve(before - index).unwrap();
        let prepared =
            PreparedRegistry::new(&registry, SessionId([3; 16]), &limits, 1, &budget).unwrap();
        assert_eq!(prepared.retained_bytes(), index);
        assert!(prepared.entries.iter().all(|entry| entry.backing.is_none()));
        assert_eq!(
            prepared.get("db.stats").unwrap_err().kind,
            ErrorKind::ResourceExhausted
        );
        assert_eq!(budget.available_bytes(), 0);
        drop(prepared);
        assert_eq!(budget.available_bytes(), index);
        drop(blocker);
        assert_eq!(budget.available_bytes(), before);
    }
}
