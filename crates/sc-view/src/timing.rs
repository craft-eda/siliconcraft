//! Explicit timing query identity and the bounded availability boundary.

use crate::{
    LeaseId, ObjectId, ObjectKind, Validate, ViewKey, invalid, limits::Limits, request::Cursor,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Canonical configuration or library body digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest32(pub [u8; 32]);
impl Serialize for Digest32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut text = [0; 64];
        for (pair, byte) in text.as_chunks_mut::<2>().0.iter_mut().zip(self.0) {
            pair[0] = b"0123456789abcdef"[usize::from(byte >> 4)];
            pair[1] = b"0123456789abcdef"[usize::from(byte & 15)];
        }
        serializer.serialize_str(std::str::from_utf8(&text).map_err(serde::ser::Error::custom)?)
    }
}
impl<'de> Deserialize<'de> for Digest32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Hex;
        impl de::Visitor<'_> for Hex {
            type Value = Digest32;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("exactly 64 lowercase hexadecimal characters")
            }
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
                let nibble = |b| match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    _ => None,
                };
                let invalid =
                    || E::custom("digest must contain exactly 64 lowercase hexadecimal characters");
                if text.len() != 64 {
                    return Err(invalid());
                }
                let mut bytes = [0; 32];
                for (out, pair) in bytes.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
                    *out = (nibble(pair[0]).ok_or_else(invalid)? << 4)
                        | nibble(pair[1]).ok_or_else(invalid)?;
                }
                Ok(Digest32(bytes))
            }
        }
        deserializer.deserialize_str(Hex)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalysisId {
    pub key: ViewKey,
    pub configuration: Digest32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Setup,
    Hold,
}

/// A path tag belongs to this exact analysis and originating filter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathSelector {
    pub analysis: AnalysisId,
    pub check: Check,
    pub endpoint: ObjectId,
    pub data_edge: DataEdge,
    pub tag: u32,
    pub filter_endpoint: Option<ObjectId>,
    pub through: Option<ObjectId>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataEdge {
    Rise,
    Fall,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "report", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimingRequest {
    Availability,
    Summary {
        analysis: AnalysisId,
        check: Check,
    },
    Histogram {
        analysis: AnalysisId,
        check: Check,
        #[serde(deserialize_with = "bounded_edges")]
        edges_ps: Vec<f64>,
    },
    Endpoints {
        analysis: AnalysisId,
        check: Check,
        endpoint: Option<ObjectId>,
        limit: u32,
        cursor: Option<Cursor>,
    },
    Paths {
        analysis: AnalysisId,
        check: Check,
        endpoint: Option<ObjectId>,
        through: Option<ObjectId>,
        limit: u32,
        max_points: u32,
        cursor: Option<Cursor>,
    },
    PathDetail {
        selector: PathSelector,
        max_points: u32,
    },
}
fn bounded_edges<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    struct Edges;
    impl<'de> de::Visitor<'de> for Edges {
        type Value = Vec<f64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 1023 histogram edges")
        }
        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut edges = Vec::new();
            while let Some(edge) = seq.next_element()? {
                if edges.len() == 1023 {
                    return Err(de::Error::custom(
                        "edges_ps exceeds protocol histogram_edges",
                    ));
                }
                edges.push(edge);
            }
            Ok(edges)
        }
    }
    deserializer.deserialize_seq(Edges)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingQuery {
    pub lease: LeaseId,
    pub key: ViewKey,
    pub query: TimingRequest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Availability,
    Summary,
    Histogram,
    Endpoints,
    Paths,
    PathDetail,
}
impl TimingRequest {
    #[must_use]
    pub fn kind(&self) -> ReportKind {
        match self {
            Self::Availability => ReportKind::Availability,
            Self::Summary { .. } => ReportKind::Summary,
            Self::Histogram { .. } => ReportKind::Histogram,
            Self::Endpoints { .. } => ReportKind::Endpoints,
            Self::Paths { .. } => ReportKind::Paths,
            Self::PathDetail { .. } => ReportKind::PathDetail,
        }
    }
    #[must_use]
    pub fn analysis(&self) -> Option<AnalysisId> {
        match self {
            Self::Availability => None,
            Self::Summary { analysis, .. }
            | Self::Histogram { analysis, .. }
            | Self::Endpoints { analysis, .. }
            | Self::Paths { analysis, .. } => Some(*analysis),
            Self::PathDetail { selector, .. } => Some(selector.analysis),
        }
    }
}
fn filter(object: Option<ObjectId>) -> Result<(), crate::error::ViewError> {
    if object.is_some_and(|o| !matches!(o.kind, ObjectKind::Pin | ObjectKind::Port)) {
        return Err(invalid("timing filter kind must be pin or port"));
    }
    Ok(())
}
impl Validate for TimingQuery {
    fn validate(&self, limits: &Limits) -> Result<(), crate::error::ViewError> {
        if self.query.analysis().is_some_and(|a| a.key != self.key) {
            return Err(invalid("analysis key does not match query key"));
        }
        let points = match &self.query {
            TimingRequest::Availability | TimingRequest::Summary { .. } => return Ok(()),
            TimingRequest::Histogram { edges_ps, .. } => {
                if edges_ps.len() as u64 > limits.histogram_edges
                    || edges_ps.iter().any(|v| !v.is_finite())
                    || edges_ps.windows(2).any(|p| p[0] >= p[1])
                {
                    return Err(invalid(
                        "edges_ps must be finite, strictly ascending and within histogram_edges",
                    ));
                }
                return Ok(());
            }
            TimingRequest::Endpoints {
                endpoint,
                limit,
                cursor,
                ..
            }
            | TimingRequest::Paths {
                endpoint,
                limit,
                cursor,
                ..
            } => {
                filter(*endpoint)?;
                if let TimingRequest::Paths { through, .. } = &self.query {
                    filter(*through)?;
                }
                if *limit == 0 || u64::from(*limit) > limits.page_server_max {
                    return Err(invalid("limit exceeds the configured or protocol limit"));
                }
                if let Some(c) = cursor {
                    c.validate(limits)?;
                }
                if let TimingRequest::Paths { max_points, .. } = &self.query {
                    *max_points
                } else {
                    return Ok(());
                }
            }
            TimingRequest::PathDetail {
                selector,
                max_points,
            } => {
                filter(Some(selector.endpoint))?;
                filter(selector.filter_endpoint)?;
                filter(selector.through)?;
                *max_points
            }
        };
        if points == 0 || u64::from(points) > limits.timing_points {
            return Err(invalid("max_points exceeds timing_points"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingCapability {
    #[serde(deserialize_with = "explicit_option")]
    pub configuration: Option<Digest32>,
    pub positive_analysis: bool,
}

/// Reasons appear in this declaration order; bounded support is reported only when inputs exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimingUnavailable {
    MissingConstraints,
    MissingLibrary,
    MissingConfiguration,
    BoundedAnalysisUnsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingLibrary {
    pub corner: String,
    pub bodies: Vec<Digest32>,
}

/// No positive report is available until the bounded lifecycle and projections exist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingView {
    pub report: ReportKind,
    #[serde(deserialize_with = "explicit_option")]
    pub analysis: Option<AnalysisId>,
    #[serde(deserialize_with = "explicit_option")]
    pub configuration: Option<Digest32>,
    pub scenario: u32,
    #[serde(deserialize_with = "explicit_option")]
    pub library: Option<TimingLibrary>,
    pub reasons: Vec<TimingUnavailable>,
}
fn explicit_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}
