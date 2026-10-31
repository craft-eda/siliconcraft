//! Safe, session-scoped progress and policy-final diagnostic observations.

use crate::{SessionId, Validate, ViewKey, error::ViewError, limits::Limits};
use sc_api::{diag::Severity, event::TaskKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationsQuery {
    pub session: SessionId,
    pub after: u64,
    pub limit: u32,
}
impl Validate for ObservationsQuery {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        if self.limit == 0 || u64::from(self.limit) > limits.page_server_max.min(1024) {
            return Err(crate::invalid(
                "limit exceeds the configured or protocol limit",
            ));
        }
        Ok(())
    }
}

macro_rules! fixed {
    ($name:ident { $($variant:ident),+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}
fixed!(DiagnosticOrigin { Env, Boundary });
fixed!(DiagnosticDisposition {
    Reported,
    Suppressed
});
fixed!(StreamState {
    Live,
    Ended,
    Exhausted
});
fixed!(ObservedStepState {
    Idle,
    Running,
    Disabled,
    Ok,
    Failed,
    Ended
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticId {
    pub attempt: u64,
    pub origin: DiagnosticOrigin,
    #[serde(deserialize_with = "required_option")]
    pub task: Option<TaskKey>,
    pub seq: u32,
}

/// The type parameter permits borrowed bounded serialization without allocating text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeDiagnostic<T = String> {
    pub id: DiagnosticId,
    pub code: T,
    pub declared_severity: Severity,
    #[serde(deserialize_with = "required_option")]
    pub summary: Option<T>,
    pub summary_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationProgress {
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObservationBody<T = String> {
    Progress {
        done: u64,
        total: u64,
    },
    DiagnosticPreview {
        diagnostic: SafeDiagnostic<T>,
    },
    AcceptedDiagnostic {
        diagnostic: SafeDiagnostic<T>,
        disposition: DiagnosticDisposition,
        final_severity: Option<Severity>,
    },
    StepState {
        state: ObservedStepState,
        readiness: crate::response::Readiness,
        publication: crate::response::PublicationStatus,
    },
    Gap {
        first: u64,
        last: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation<T = String> {
    pub sequence: u64,
    #[serde(deserialize_with = "required_option")]
    pub attempt: Option<u64>,
    pub step: T,
    pub step_truncated: bool,
    #[serde(deserialize_with = "required_option")]
    pub view: Option<ViewKey>,
    pub body: ObservationBody<T>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "T: Deserialize<'de>"))]
pub struct CurrentObservation<T = String> {
    #[serde(deserialize_with = "required_option")]
    pub attempt: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub step: Option<T>,
    pub step_truncated: bool,
    pub state: ObservedStepState,
    pub progress: ObservationProgress,
    #[serde(deserialize_with = "required_option")]
    pub key: Option<ViewKey>,
    pub readiness: crate::response::Readiness,
    pub publication: crate::response::PublicationStatus,
}

fn required_option<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservationPage {
    pub session: SessionId,
    pub after: u64,
    pub through: u64,
    pub first_sequence: u64,
    pub last_sequence: u64,
    pub dropped_before: u64,
    pub stream_state: StreamState,
    pub current: CurrentObservation,
    pub records: Vec<Observation>,
    pub more: bool,
}

/// Complete admitted frame bytes. Typed decoding creates caller-owned allocations.
#[derive(Debug)]
pub struct RawObservationPage {
    bytes: Vec<u8>,
    range: std::ops::Range<usize>,
}
impl RawObservationPage {
    #[must_use]
    pub fn raw(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.range.clone()]).unwrap_or("")
    }
    /// Materializes a page in caller-owned memory.
    /// # Errors
    /// Returns a JSON error for an invalid typed page.
    pub fn decode(&self) -> Result<ObservationPage, serde_json::Error> {
        serde_json::from_str(self.raw())
    }

    #[cfg(unix)]
    pub(crate) fn from_frame(
        bytes: Vec<u8>,
        range: std::ops::Range<usize>,
        expected: ObservationsQuery,
        limits: &Limits,
    ) -> Result<Self, ViewError> {
        validate_raw(&bytes[range.clone()], expected, limits)?;
        Ok(Self { bytes, range })
    }
}

// Validation keeps fixed metadata only. Strings are inspected by the visitor and
// discarded, including escaped strings lent from serde_json's reusable scratch.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
struct CheckedText {
    len: usize,
    code: bool,
    label: bool,
}
#[cfg(unix)]
impl<'de> Deserialize<'de> for CheckedText {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Text;
        impl serde::de::Visitor<'_> for Text {
            type Value = CheckedText;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("observation text")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let bytes = value.as_bytes();
                let split = bytes.len().saturating_sub(4);
                Ok(CheckedText {
                    len: bytes.len(),
                    code: (2..=4).contains(&split)
                        && bytes[..split].iter().all(u8::is_ascii_uppercase)
                        && bytes[split..].iter().all(u8::is_ascii_digit),
                    label: bytes.iter().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_')
                    }),
                })
            }
        }
        d.deserialize_str(Text)
    }
}

#[cfg(unix)]
#[allow(
    clippy::too_many_lines,
    clippy::items_after_statements,
    reason = "one closed borrowed validation visitor keeps its fixed schema witnesses beside the complete prefix checks"
)]
fn validate_raw(
    bytes: &[u8],
    expected: ObservationsQuery,
    limits: &Limits,
) -> Result<(), ViewError> {
    use serde::de::{DeserializeSeed, SeqAccess, Visitor};
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope<'a> {
        session: SessionId,
        after: u64,
        through: u64,
        first_sequence: u64,
        last_sequence: u64,
        dropped_before: u64,
        stream_state: StreamState,
        current: CurrentObservation<CheckedText>,
        #[serde(borrow)]
        records: &'a serde_json::value::RawValue,
        more: bool,
    }
    let e: Envelope<'_> = serde_json::from_slice(bytes)
        .map_err(|_| crate::invalid("invalid observation page envelope"))?;
    let cap = usize::try_from(limits.string_bytes.min(4096)).unwrap_or(4096);
    let current = &e.current;
    if e.session != expected.session
        || e.after != expected.after
        || e.last_sequence == u64::MAX
        || e.after > e.through
        || e.through > e.last_sequence
        || e.first_sequence == 0
        || e.first_sequence > e.last_sequence + 1
        || e.dropped_before != e.first_sequence - 1
        || e.more != (e.through < e.last_sequence)
        || current.attempt.is_some_and(|a| a == 0 || a == u64::MAX)
        || current.step.is_some_and(|s| s.len > cap || !s.label)
        || current
            .step
            .is_some_and(|s| s.len == 0 && !current.step_truncated)
        || current.attempt.is_some() != current.step.is_some()
        || (current.step_truncated && current.step.is_none())
        || (current.step_truncated && current.step.is_some_and(|s| s.len != cap))
        || current
            .key
            .is_some_and(|k| k.session != expected.session || k.revision != 0)
        || (matches!(
            current.readiness,
            crate::response::Readiness::InvalidCurrent
                | crate::response::Readiness::Ended
                | crate::response::Readiness::Unavailable
        ) && current.key.is_some())
        || (matches!(
            current.readiness,
            crate::response::Readiness::Ready | crate::response::Readiness::RecoveryBaselinePending
        ) && current.key.is_none())
        || (e.stream_state == StreamState::Ended && current.state != ObservedStepState::Ended)
        || (current.state == ObservedStepState::Idle
            && (current.attempt.is_some() || e.last_sequence != 0))
        || (current.attempt.is_none()
            && !matches!(
                current.state,
                ObservedStepState::Idle | ObservedStepState::Ended
            )
            && e.stream_state != StreamState::Exhausted)
        || (current.state == ObservedStepState::Ended
            && (current.readiness != crate::response::Readiness::Ended
                || current.publication != crate::response::PublicationStatus::Ended))
    {
        return Err(crate::invalid("inconsistent observation page metadata"));
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Kind {
        Progress,
        DiagnosticPreview,
        AcceptedDiagnostic,
        StepState,
        Gap,
    }
    #[derive(Deserialize)]
    // Tag inspection skips other fields without retaining them. Each selected
    // plain struct below then enforces its complete closed set of fields.
    struct Tag {
        kind: Kind,
    }
    struct Body {
        kind: Kind,
        diagnostic: Option<SafeDiagnostic<CheckedText>>,
        disposition: Option<DiagnosticDisposition>,
        final_severity: Option<Severity>,
        first: Option<u64>,
        last: Option<u64>,
    }
    fn body(raw: &str) -> Result<Body, serde_json::Error> {
        let tag: Tag = serde_json::from_str(raw)?;
        let mut body = Body {
            kind: tag.kind,
            diagnostic: None,
            disposition: None,
            final_severity: None,
            first: None,
            last: None,
        };
        match body.kind {
            Kind::Progress => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    kind: Kind,
                    done: u64,
                    total: u64,
                }
                let fields: Fields = serde_json::from_str(raw)?;
                let _ = (fields.kind, fields.done, fields.total);
            }
            Kind::DiagnosticPreview => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    kind: Kind,
                    diagnostic: SafeDiagnostic<CheckedText>,
                }
                let fields: Fields = serde_json::from_str(raw)?;
                let _ = fields.kind;
                body.diagnostic = Some(fields.diagnostic);
            }
            Kind::AcceptedDiagnostic => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    kind: Kind,
                    diagnostic: SafeDiagnostic<CheckedText>,
                    disposition: DiagnosticDisposition,
                    #[serde(deserialize_with = "required_option")]
                    final_severity: Option<Severity>,
                }
                let fields: Fields = serde_json::from_str(raw)?;
                let _ = fields.kind;
                body.diagnostic = Some(fields.diagnostic);
                body.disposition = Some(fields.disposition);
                body.final_severity = fields.final_severity;
            }
            Kind::StepState => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    kind: Kind,
                    state: ObservedStepState,
                    readiness: crate::response::Readiness,
                    publication: crate::response::PublicationStatus,
                }
                let fields: Fields = serde_json::from_str(raw)?;
                let _ = (
                    fields.kind,
                    fields.state,
                    fields.readiness,
                    fields.publication,
                );
            }
            Kind::Gap => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Fields {
                    kind: Kind,
                    first: u64,
                    last: u64,
                }
                let fields: Fields = serde_json::from_str(raw)?;
                let _ = fields.kind;
                body.first = Some(fields.first);
                body.last = Some(fields.last);
            }
        }
        Ok(body)
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record<'a> {
        sequence: u64,
        #[serde(deserialize_with = "required_option")]
        attempt: Option<u64>,
        step: CheckedText,
        step_truncated: bool,
        #[serde(deserialize_with = "required_option")]
        view: Option<ViewKey>,
        #[serde(borrow)]
        body: &'a serde_json::value::RawValue,
    }
    struct Records {
        session: SessionId,
        after: u64,
        through: u64,
        limit: u32,
        cap: usize,
        first: u64,
        current_attempt: Option<u64>,
    }
    impl<'de> DeserializeSeed<'de> for Records {
        type Value = (u64, u32);
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_seq(self)
        }
    }
    impl<'de> Visitor<'de> for Records {
        type Value = (u64, u32);
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("closed observation prefix")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut cursor = self.after;
            let mut count = 0;
            while let Some(record) = seq.next_element::<Record<'de>>()? {
                count += 1;
                if count > self.limit
                    || record.sequence <= cursor
                    || record.sequence > self.through
                    || record.step.len > self.cap
                    || !record.step.label
                {
                    return Err(serde::de::Error::custom(
                        "invalid observation record bounds",
                    ));
                }
                let body = body(record.body.get()).map_err(serde::de::Error::custom)?;
                if record
                    .view
                    .is_some_and(|key| key.session != self.session || key.revision != 0)
                    || (!matches!(body.kind, Kind::Progress | Kind::StepState)
                        && record.view.is_some())
                {
                    return Err(serde::de::Error::custom(
                        "invalid observation view authority",
                    ));
                }
                let accepted = matches!(body.kind, Kind::AcceptedDiagnostic);
                if let Kind::Gap = body.kind {
                    if body.first != Some(cursor + 1)
                        || body.last != Some(record.sequence)
                        || body.first > body.last
                        || record.attempt.is_some()
                        || record.step.len != 0
                        || record.step_truncated
                        || (body.first <= Some(self.first) && Some(self.first) <= body.last)
                    {
                        return Err(serde::de::Error::custom("invalid observation gap"));
                    }
                } else {
                    if record.sequence != cursor + 1
                        || record.sequence < self.first
                        || record.attempt.is_none_or(|a| a == 0 || a == u64::MAX)
                        || record
                            .attempt
                            .zip(self.current_attempt)
                            .is_some_and(|(a, current)| a > current)
                        || (record.step.len == 0 && !record.step_truncated)
                        || (record.step_truncated && record.step.len != self.cap)
                    {
                        return Err(serde::de::Error::custom("invalid observation identity"));
                    }
                    if let Some(diagnostic) = &body.diagnostic {
                        if !diagnostic.code.code
                            || diagnostic.code.len > self.cap
                            || diagnostic.id.attempt != record.attempt.unwrap_or(0)
                            || (diagnostic.id.origin == DiagnosticOrigin::Boundary
                                && (diagnostic.id.task.is_some() || diagnostic.id.seq == u32::MAX))
                            || diagnostic.summary.is_some_and(|s| s.len > self.cap)
                            || (diagnostic.summary_truncated && diagnostic.summary.is_none())
                            || (diagnostic.summary_truncated
                                && diagnostic.summary.is_some_and(|s| s.len + 3 < self.cap))
                            || (matches!(body.kind, Kind::DiagnosticPreview)
                                && (diagnostic.id.origin != DiagnosticOrigin::Env
                                    || diagnostic.id.task.is_some()))
                        {
                            return Err(serde::de::Error::custom(
                                "invalid safe observation diagnostic",
                            ));
                        }
                        if accepted {
                            let final_severity = body.final_severity;
                            if (body.disposition == Some(DiagnosticDisposition::Reported))
                                != final_severity.is_some()
                                || (diagnostic.declared_severity == Severity::Error
                                    && final_severity != Some(Severity::Error))
                                || (diagnostic.id.origin == DiagnosticOrigin::Env
                                    && diagnostic.declared_severity == Severity::Warning
                                    && final_severity == Some(Severity::Note))
                                || (diagnostic.id.origin == DiagnosticOrigin::Boundary
                                    && body.disposition != Some(DiagnosticDisposition::Reported))
                            {
                                return Err(serde::de::Error::custom(
                                    "invalid observation disposition",
                                ));
                            }
                        }
                    }
                }
                cursor = record.sequence;
            }
            Ok((cursor, count))
        }
    }
    let mut decoder = serde_json::Deserializer::from_str(e.records.get());
    let (through, _) = Records {
        session: e.session,
        after: e.after,
        through: e.through,
        limit: expected.limit,
        cap,
        first: e.first_sequence,
        current_attempt: e.current.attempt,
    }
    .deserialize(&mut decoder)
    .map_err(|_| crate::invalid("invalid observation records"))?;
    decoder
        .end()
        .map_err(|_| crate::invalid("invalid observation records suffix"))?;
    if through != e.through || (e.after < e.last_sequence && through == e.after) {
        return Err(crate::invalid(
            "observation page does not cover a closed prefix",
        ));
    }
    Ok(())
}
