use super::{ClientError, TileReply, ViewReply};
use crate::{
    RequestId, Validate, ViewKey,
    cache::{Budget, Credit, ReplyHandle, Stamp},
    error::{ErrorKind, ViewError},
    frame::{Frame, FrameDecoder, FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
    request::Request,
    response::{
        HelloResponse, Lease, NetPage, ObjectGeometry, ObjectPath, Property, PropertyMaster,
        PropertyPage, QueryResult, RawCommandResponse, SelectionObject, TileMetadata,
    },
    rpc::{self, Response},
    tile::decode_tile,
};
use std::{collections::BTreeMap, sync::Arc};

fn observation_scratch_bytes(payload: usize) -> Result<u64, ViewError> {
    // serde_json 1.0.154 SliceRead uses one reusable Vec<u8> for escaped text.
    // Its pinned RawVec growth has <3P old+new overlap. RPC Cow field parsing
    // may own <=P text beside <=2P retained parser scratch; error rendering
    // adds <=2P while those owners remain. The observation validator itself
    // streams fixed witnesses and borrowed RawValues, with no record/string
    // tree. Thus 5P covers the larger overlap; 4096 covers fixed errors and
    // the ordinary returned-response vector. No capacity follows record count.
    (payload as u64)
        .checked_mul(5)
        .and_then(|n| n.checked_add(4096))
        .ok_or_else(|| invalid("observation parser scratch overflow"))
}
#[derive(Clone, Copy)]
pub(super) struct Layers {
    values: [crate::request::LayerKind; crate::request::LayerKind::COUNT],
    len: usize,
}
impl Layers {
    fn contains(&self, layer: crate::request::LayerKind) -> bool {
        self.values[..self.len].contains(&layer)
    }
}
#[derive(Clone, Copy)]
pub(super) struct TileExpected {
    key: ViewKey,
    lod: u8,
    max_records: u32,
    layers: Layers,
}
#[derive(Clone, Copy)]
pub(super) struct PageExpected {
    key: ViewKey,
    limit: u32,
}
#[derive(Clone, Copy)]
pub(super) struct ObjectExpected {
    key: ViewKey,
    limit: u32,
    object: crate::ObjectId,
}
#[derive(Clone, Copy)]
pub(super) struct NetExpected {
    key: ViewKey,
    limit: u32,
    net: crate::ObjectId,
}
/// Response validation data, including one separately prepaid descriptor identity.
pub(super) enum Expectation {
    Hello,
    SessionStatus,
    ObservationsQuery(crate::observation::ObservationsQuery),
    RegistryList {
        session: crate::SessionId,
        limit: u32,
    },
    RegistryDescribe {
        session: crate::SessionId,
        registry_id: Box<str>,
    },
    CancelCommand,
    AcquireLatest,
    RenewLease(ViewKey),
    ReleaseLease(ViewKey),
    TileQuery(TileExpected),
    PropertiesQuery(ObjectExpected),
    HierarchyQuery(PageExpected),
    SearchQuery(PageExpected),
    NetQuery(NetExpected),
    TimingQuery {
        key: ViewKey,
        analysis: Option<crate::timing::AnalysisId>,
        report: crate::timing::ReportKind,
    },
    HistoryQuery(PageExpected),
    CommandRequest(ViewKey),
    Undo(crate::CommandStateKey),
    Redo(crate::CommandStateKey),
    CancelQuery,
}
impl Expectation {
    pub(super) fn from_request(request: &Request) -> Self {
        match request {
            Request::Hello(_) => Self::Hello,
            Request::SessionStatus(_) => Self::SessionStatus,
            Request::ObservationsQuery(q) => Self::ObservationsQuery(*q),
            Request::RegistryList(q) => Self::RegistryList {
                session: q.session,
                limit: q.limit,
            },
            Request::RegistryDescribe(q) => Self::RegistryDescribe {
                session: q.session,
                registry_id: q.registry_id.as_str().into(),
            },
            Request::CancelCommand(_) => Self::CancelCommand,
            Request::AcquireLatest(_) => Self::AcquireLatest,
            Request::RenewLease(q) => Self::RenewLease(q.key),
            Request::ReleaseLease(q) => Self::ReleaseLease(q.key),
            Request::TileQuery(q) => {
                let mut layers = Layers {
                    values: [crate::request::LayerKind::Die; crate::request::LayerKind::COUNT],
                    len: 0,
                };
                for layer in q.layers.iter().take(crate::request::LayerKind::COUNT) {
                    layers.values[layers.len] = *layer;
                    layers.len += 1;
                }
                Self::TileQuery(TileExpected {
                    key: q.key,
                    lod: q.lod,
                    max_records: q.max_records,
                    layers,
                })
            }
            Request::PropertiesQuery(q) => Self::PropertiesQuery(ObjectExpected {
                key: q.key,
                limit: q.limit,
                object: q.object,
            }),
            Request::HierarchyQuery(q) => Self::HierarchyQuery(PageExpected {
                key: q.key,
                limit: q.limit,
            }),
            Request::SearchQuery(q) => Self::SearchQuery(PageExpected {
                key: q.key,
                limit: q.limit,
            }),
            Request::NetQuery(q) => Self::NetQuery(NetExpected {
                key: q.key,
                limit: q.limit,
                net: q.net,
            }),
            Request::TimingQuery(q) => Self::TimingQuery {
                key: q.key,
                analysis: q.query.analysis(),
                report: q.query.kind(),
            },
            Request::HistoryQuery(q) => Self::HistoryQuery(PageExpected {
                key: q.key,
                limit: q.limit,
            }),
            Request::CommandRequest(q) => Self::CommandRequest(q.expected),
            Request::Undo(q) => Self::Undo(q.expected),
            Request::Redo(q) => Self::Redo(q.expected),
            Request::CancelQuery(_) => Self::CancelQuery,
        }
    }
    pub(super) fn key(&self) -> Option<ViewKey> {
        match self {
            Self::Hello
            | Self::AcquireLatest
            | Self::CancelQuery
            | Self::SessionStatus
            | Self::ObservationsQuery(_)
            | Self::RegistryList { .. }
            | Self::RegistryDescribe { .. }
            | Self::CancelCommand => None,
            Self::Undo(state) | Self::Redo(state) => Some(state.view),
            Self::RenewLease(key)
            | Self::ReleaseLease(key)
            | Self::CommandRequest(key)
            | Self::TimingQuery { key, .. } => Some(*key),
            Self::TileQuery(q) => Some(q.key),
            Self::PropertiesQuery(q) => Some(q.key),
            Self::HierarchyQuery(q) | Self::SearchQuery(q) | Self::HistoryQuery(q) => Some(q.key),
            Self::NetQuery(q) => Some(q.key),
        }
    }
}
struct Expected {
    request: Expectation,
    stamp: Stamp,
    metadata: Option<ReplyHandle<QueryResult<TileMetadata>>>,
    budget: Option<Arc<Budget>>,
    // The request/boxed identity is destroyed before this exact identity backing credit.
    _identity_credit: Option<Credit>,
}
/// One completed response with its original request identity.
pub type DecodedResponse = (RequestId, Result<ViewReply, ClientError>);
/// Incremental response assembly. Expectations bound reordering and pair storage.
pub struct ResponseDecoder {
    limits: Limits,
    budget: Arc<Budget>,
    frames: FrameDecoder,
    expected: BTreeMap<RequestId, Expected>,
    header: [u8; HEADER_BYTES],
    header_len: usize,
    remaining: usize,
    credit: Option<Credit>,
    raw_scratch: Option<Credit>,
    session: Option<crate::SessionId>,
    timing: Option<crate::timing::TimingCapability>,
    #[cfg(feature = "review-metrics")]
    review_tiles: u64,
    #[cfg(feature = "review-metrics")]
    review_decode_ns: u64,
}
impl ResponseDecoder {
    /// # Errors
    /// Rejects invalid limits.
    pub fn new(limits: Limits) -> Result<Self, ViewError> {
        limits.validate_config()?;
        let budget = Budget::new(limits.cache_bytes);
        Ok(Self::with_budget(limits, budget))
    }
    pub(super) fn with_budget(limits: Limits, budget: Arc<Budget>) -> Self {
        Self {
            frames: FrameDecoder::new(&limits),
            limits,
            budget,
            expected: BTreeMap::new(),
            header: [0; HEADER_BYTES],
            header_len: 0,
            remaining: 0,
            credit: None,
            raw_scratch: None,
            session: None,
            timing: None,
            #[cfg(feature = "review-metrics")]
            review_tiles: 0,
            #[cfg(feature = "review-metrics")]
            review_decode_ns: 0,
        }
    }
    #[cfg(feature = "review-metrics")]
    pub(super) fn take_review_counters(&mut self) -> (u64, u64) {
        (
            std::mem::take(&mut self.review_tiles),
            std::mem::take(&mut self.review_decode_ns),
        )
    }
    /// Register one expected response family before sending its request.
    /// # Errors
    /// Rejects zero/duplicate IDs and exhausted request admission.
    pub fn expect(&mut self, id: RequestId, request: &Request) -> Result<(), ViewError> {
        request.validate(&self.limits)?;
        // Public codec callers have no queued-command credit. Prepay before copying the ID.
        let _identity_admission = if let Request::RegistryDescribe(query) = request {
            Some(self.budget.reserve(query.registry_id.len() as u64)?)
        } else {
            None
        };
        self.register(
            id,
            Expectation::from_request(request),
            Stamp {
                request: id.0,
                ..Stamp::default()
            },
            None,
        )
    }
    pub(super) fn register(
        &mut self,
        id: RequestId,
        request: Expectation,
        stamp: Stamp,
        budget: Option<Arc<Budget>>,
    ) -> Result<(), ViewError> {
        if id.0 == 0 || self.expected.contains_key(&id) {
            return Err(invalid("duplicate or zero expected request id"));
        }
        if self.expected.len() as u64 > self.limits.requests_per_client {
            return Err(ViewError::new(
                ErrorKind::ResourceExhausted,
                "response expectation limit reached",
            ));
        }
        // Queued callers fund construction with their existing encoded-request credit.
        // This transfers an exact independent reservation into the decoder expectation.
        let identity_credit = if let Expectation::RegistryDescribe { registry_id, .. } = &request {
            Some(
                budget
                    .as_ref()
                    .unwrap_or(&self.budget)
                    .reserve(registry_id.len() as u64)?,
            )
        } else {
            None
        };
        self.expected.insert(
            id,
            Expected {
                request,
                stamp,
                metadata: None,
                budget,
                _identity_credit: identity_credit,
            },
        );
        Ok(())
    }
    /// Consume any split of bounded response bytes. Incomplete tiles produce no result.
    /// # Errors
    /// Rejects malformed envelopes, unknown IDs, wrong families and mismatched tiles.
    pub fn feed(&mut self, mut bytes: &[u8]) -> Result<Vec<DecodedResponse>, ViewError> {
        let mut out = Vec::new();
        while !bytes.is_empty() {
            if self.credit.is_none() {
                let n = (HEADER_BYTES - self.header_len).min(bytes.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&bytes[..n]);
                self.header_len += n;
                bytes = &bytes[n..];
                if self.header_len < HEADER_BYTES {
                    break;
                }
                let header = FrameHeader::decode(&self.header, &self.limits)?;
                self.validate_tile_header(&header)?;
                let raw = self
                    .expected
                    .get(&RequestId(header.request_id))
                    .is_some_and(|expected| {
                        matches!(
                            expected.request,
                            Expectation::CommandRequest(_)
                                | Expectation::Undo(_)
                                | Expectation::Redo(_)
                                | Expectation::RegistryDescribe { .. }
                                | Expectation::ObservationsQuery(_)
                        )
                    });
                let observation = matches!(
                    self.expected
                        .get(&RequestId(header.request_id))
                        .map(|e| &e.request),
                    Some(Expectation::ObservationsQuery(_))
                );
                let fixed = if observation {
                    crate::cache::encoded_owner_bytes::<crate::observation::RawObservationPage>()
                } else if matches!(
                    self.expected
                        .get(&RequestId(header.request_id))
                        .map(|expected| &expected.request),
                    Some(Expectation::RegistryDescribe { .. })
                ) {
                    crate::cache::encoded_owner_bytes::<crate::response::RawRegistryDescription>()
                } else {
                    crate::cache::encoded_owner_bytes::<RawCommandResponse>()
                };
                let allowance = (header.payload_bytes as u64)
                    .checked_mul(if raw { 1 } else { 16 })
                    .and_then(|n| n.checked_add(if raw { fixed as u64 } else { 4096 }))
                    .ok_or_else(|| {
                        ViewError::new(ErrorKind::ResourceExhausted, "response allocation overflow")
                    })?;
                let budget = self
                    .expected
                    .get(&RequestId(header.request_id))
                    .and_then(|e| e.budget.as_ref())
                    .unwrap_or(&self.budget);
                self.credit = Some(budget.reserve(allowance)?);
                if raw {
                    // RawValue skips output/schema nodes. Metric type errors are
                    // fixed; unknown-field text uses Display, never Debug.
                    // Metric parser growth overlaps <=3P before an error exists;
                    // settled scratch <=2P plus error growth/boxing <=3P fits 5P.
                    // The fixed reserve covers grammar and error/vector bookkeeping.
                    let scratch = if observation {
                        observation_scratch_bytes(header.payload_bytes)?
                    } else {
                        (header.payload_bytes as u64)
                            .checked_mul(5)
                            .and_then(|n| n.checked_add(4096))
                            .ok_or_else(|| invalid("raw parser scratch overflow"))?
                    };
                    self.raw_scratch = Some(budget.reserve(scratch)?);
                }
                self.remaining = header.payload_bytes;
                let (_, frame) = self.frames.feed_partial(&self.header)?;
                self.frames.reserve_admitted_payload()?;
                if let Some(frame) = frame {
                    self.finish_frame(frame, &mut out)?;
                    continue;
                }
            }
            let n = self.remaining.min(bytes.len());
            let (_, frame) = self.frames.feed_partial(&bytes[..n])?;
            self.remaining -= n;
            bytes = &bytes[n..];
            if let Some(frame) = frame {
                self.finish_frame(frame, &mut out)?;
            }
        }
        Ok(out)
    }
    fn finish_frame(
        &mut self,
        frame: Frame,
        out: &mut Vec<DecodedResponse>,
    ) -> Result<(), ViewError> {
        let credit = self
            .credit
            .take()
            .ok_or_else(|| invalid("missing frame credit"))?;
        self.header_len = 0;
        let decoded = self.frame(frame, credit);
        self.raw_scratch.take();
        if let Some(reply) = decoded? {
            out.push(reply);
        }
        Ok(())
    }
    fn validate_tile_header(&self, header: &FrameHeader) -> Result<(), ViewError> {
        if header.kind == FrameKind::Tile
            && let Some(Expected {
                request: Expectation::TileQuery(query),
                ..
            }) = self.expected.get(&RequestId(header.request_id))
        {
            // Even an unreferenced label pool is accepted by the codec, so
            // retain its full negotiated allowance for every tile profile.
            let max = u64::from(query.max_records)
                .checked_mul(32)
                .and_then(|records| records.checked_add(64))
                .and_then(|base| base.checked_add(self.limits.tile_label_bytes))
                .ok_or_else(|| invalid("tile query bound overflow"))?;
            if header.payload_bytes as u64 > max {
                return Err(invalid("tile payload exceeds query bound"));
            }
        }
        Ok(())
    }
    fn frame(
        &mut self,
        frame: Frame,
        credit: Credit,
    ) -> Result<Option<DecodedResponse>, ViewError> {
        #[cfg(feature = "review-metrics")]
        let started = self
            .expected
            .get(&RequestId(frame.request_id))
            .is_some_and(|expected| matches!(&expected.request, Expectation::TileQuery(_)))
            .then(std::time::Instant::now);
        let result = self.frame_inner(frame, credit);
        #[cfg(feature = "review-metrics")]
        if let Some(started) = started {
            self.review_decode_ns = self
                .review_decode_ns
                .saturating_add(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
        }
        result
    }
    #[allow(
        clippy::too_many_lines,
        reason = "closed typed response-family dispatch retains correlation and ownership at one boundary"
    )]
    fn frame_inner(
        &mut self,
        frame: Frame,
        mut credit: Credit,
    ) -> Result<Option<DecodedResponse>, ViewError> {
        let id = RequestId(frame.request_id);
        if id.0 == 0 {
            return match rpc::decode_response(&frame.payload, 0, &self.limits)? {
                Response::Failure(error) => Err(error),
                Response::Success(_) => Err(invalid("uncorrelated successful response")),
            };
        }
        let expected = self
            .expected
            .get_mut(&id)
            .ok_or_else(|| invalid(&format!("response has unknown request id {}", id.0)))?;
        let stamp = expected.stamp;
        if frame.kind == FrameKind::Tile {
            if !matches!(expected.request, Expectation::TileQuery(_)) {
                return Err(invalid("binary tile received for non-tile request"));
            }
            let metadata = expected
                .metadata
                .take()
                .ok_or_else(|| invalid("binary tile received before metadata"))?;
            let tile = decode_tile(&frame.payload, &self.limits)?;
            let Expectation::TileQuery(query) = &expected.request else {
                return Err(invalid("unexpected tile request"));
            };
            if tile.key != query.key || tile.key != metadata.key {
                return Err(invalid("tile key does not match request and metadata"));
            }
            if tile.tile_id != metadata.data.tile_id {
                return Err(invalid("tile id does not match metadata"));
            }
            if tile.lod != query.lod || tile.records.len() as u64 > u64::from(query.max_records) {
                return Err(invalid("tile lod or record count does not match request"));
            }
            if tile.records.iter().any(|r| !query.layers.contains(r.layer)) {
                return Err(invalid("tile contains an unrequested layer"));
            }
            if tile
                .records
                .iter()
                .filter_map(crate::tile::TileRecord::technology_layer)
                .any(|id| {
                    metadata
                        .data
                        .technology_layers
                        .binary_search_by_key(&id, |layer| layer.id)
                        .is_err()
                })
            {
                return Err(invalid("tile technology layer is absent from metadata"));
            }
            for record in &tile.records {
                if let crate::tile::RecordValue::ViaRectangle { cut_layer, .. } = record.value
                    && !metadata
                        .data
                        .technology_layers
                        .binary_search_by_key(&cut_layer, |layer| layer.id)
                        .ok()
                        .is_some_and(|index| {
                            metadata.data.technology_layers[index].kind
                                == crate::response::TechnologyLayerKind::Cut
                        })
                {
                    return Err(invalid(
                        "tile owning cut layer is absent or is not a cut layer",
                    ));
                }
            }
            let record_bytes =
                std::alloc::Layout::array::<crate::tile::TileRecord>(tile.records.capacity())
                    .map_err(|_| invalid("retained tile record allocation overflow"))?
                    .size();
            let retained = crate::cache::encoded_owner_bytes::<TileReply>()
                .checked_add(record_bytes)
                .and_then(|n| n.checked_add(tile.label_pool.capacity()))
                .and_then(|n| u64::try_from(n).ok())
                .ok_or_else(|| invalid("retained tile allocation overflow"))?;
            if retained > super::maximum_binary_tile_credit(&self.limits, query.max_records)? {
                return Err(ViewError::new(
                    ErrorKind::ResourceExhausted,
                    "decoded tile exceeds retained capacity certificate",
                ));
            }
            // The frame and decoder temporaries no longer own live backing before
            // returning unused peak credit. Metadata keeps its separate credit.
            drop(frame);
            credit.shrink_to(retained)?;
            let reply = ViewReply::Tile(ReplyHandle::new(
                TileReply {
                    metadata: metadata.clone(),
                    tile,
                },
                credit,
                stamp,
            ));
            self.expected.remove(&id);
            #[cfg(feature = "review-metrics")]
            {
                self.review_tiles = self.review_tiles.saturating_add(1);
            }
            return Ok(Some((id, Ok(reply))));
        }
        if expected.metadata.is_some() {
            return Err(invalid("duplicate tile metadata response"));
        }
        let raw = match rpc::decode_response(&frame.payload, id.0, &self.limits)? {
            Response::Failure(error) => {
                self.expected.remove(&id);
                return Ok(Some((id, Err(ReplyHandle::new(error, credit, stamp)))));
            }
            Response::Success(raw) => raw,
        };
        macro_rules! typed {
            ($ty:ty) => {{
                let value: $ty = serde_json::from_str(raw.get()).map_err(|e| {
                    invalid(&format!(
                        "invalid response result at line {}, column {}",
                        e.line(),
                        e.column()
                    ))
                })?;
                value
            }};
        }
        let reply = match &expected.request {
            Expectation::Hello => {
                let v = typed!(HelloResponse);
                v.version.validate(&self.limits)?;
                v.limits.validate_config()?;
                if v.status
                    .key
                    .is_some_and(|key| key.session != v.status.session)
                {
                    return Err(invalid("hello key does not match session"));
                }
                self.limits.negotiate(&v.limits)?;
                self.budget.restrict(self.limits.cache_bytes)?;
                self.session = Some(v.status.session);
                if v.timing.positive_analysis {
                    return Err(invalid(
                        "positive timing analysis is unsupported by this client",
                    ));
                }
                self.timing = Some(v.timing);
                ViewReply::Hello(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::AcquireLatest => {
                let v = typed!(Lease);
                if self.session.is_some_and(|session| v.key.session != session) {
                    return Err(invalid("lease session does not match hello"));
                }
                if v.lease.0 == 0 || v.idle_ms == 0 || v.idle_ms > self.limits.lease_idle_ms {
                    return Err(invalid("invalid lease id or idle duration"));
                }
                ViewReply::Lease(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::TileQuery(q) => {
                // The existing 16P+4096 JSON reservation also covers catalog Vec
                // growth and owned names: each entry's fixed semantic fields and name are in P, and
                // retained metadata keeps this reservation through its last owner.
                let v = typed!(QueryResult<TileMetadata>);
                check_key(q.key, &v)?;
                check_cursor(v.next.as_ref(), &self.limits)?;
                if v.data.unavailable_layers.len() > crate::request::LayerKind::COUNT {
                    return Err(invalid("too many unavailable tile layers"));
                }
                for layer in &v.data.unavailable_layers {
                    check_string(&layer.reason, &self.limits)?;
                    if !q.layers.contains(layer.layer) {
                        return Err(invalid("unavailable layer was not requested"));
                    }
                }
                if v.data.technology_layers.len() as u64 > self.limits.tile_records {
                    return Err(invalid("too many technology layers"));
                }
                let mut previous = None;
                let mut previous_order = None;
                for layer in &v.data.technology_layers {
                    check_string(&layer.name, &self.limits)?;
                    if previous.is_some_and(|id| id >= layer.id) {
                        return Err(invalid("technology layers must have sorted unique ids"));
                    }
                    previous = Some(layer.id);
                    if previous_order.is_some_and(|order| order >= layer.stack_order) {
                        return Err(invalid(
                            "technology layers must have sorted unique stack order",
                        ));
                    }
                    previous_order = Some(layer.stack_order);
                    if layer.direction.is_some()
                        && layer.kind != crate::response::TechnologyLayerKind::Routing
                    {
                        return Err(invalid("technology direction requires routing kind"));
                    }
                    if let Some(lower) = layer.lower_routing_layer {
                        if layer.kind != crate::response::TechnologyLayerKind::Cut {
                            return Err(invalid("technology cut relation requires cut kind"));
                        }
                        let related = v
                            .data
                            .technology_layers
                            .binary_search_by_key(&lower, |item| item.id)
                            .ok()
                            .map(|index| &v.data.technology_layers[index]);
                        if related.is_none_or(|item| {
                            item.kind != crate::response::TechnologyLayerKind::Routing
                                || item.stack_order >= layer.stack_order
                        }) {
                            return Err(invalid(
                                "technology cut relation requires a lower routing layer",
                            ));
                        }
                    }
                }
                expected.metadata = Some(ReplyHandle::new(v, credit, stamp));
                return Ok(None);
            }
            Expectation::PropertiesQuery(q) => {
                let v = typed!(QueryResult<PropertyPage>);
                check_key(q.key, &v)?;
                check_cursor(v.next.as_ref(), &self.limits)?;
                if v.data.object != q.object {
                    return Err(invalid("property object does not match request"));
                }
                check_geometry(&v.data.geometry)?;
                check_count(v.data.properties.len(), q.limit, &self.limits)?;
                for p in &v.data.properties {
                    match p {
                        Property::Name(name)
                        | Property::Master(
                            PropertyMaster::Module { name, .. }
                            | PropertyMaster::LibraryCell { name, .. },
                        ) => check_string(name, &self.limits)?,
                        _ => (),
                    }
                }
                ViewReply::Properties(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::HierarchyQuery(q) => {
                let v = typed!(QueryResult<Vec<SelectionObject>>);
                check_selection(q.key, q.limit, &v, &self.limits)?;
                ViewReply::Hierarchy(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::SearchQuery(q) => {
                let v = typed!(QueryResult<Vec<SelectionObject>>);
                check_selection(q.key, q.limit, &v, &self.limits)?;
                ViewReply::Search(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::NetQuery(q) => {
                let v = typed!(QueryResult<NetPage>);
                check_key(q.key, &v)?;
                check_cursor(v.next.as_ref(), &self.limits)?;
                if v.data.net != q.net {
                    return Err(invalid("net object does not match request"));
                }
                check_count(v.data.endpoints.len(), q.limit, &self.limits)?;
                if v.data.connections.len() as u64 > self.limits.tile_records {
                    return Err(invalid("net connection count exceeds limit"));
                }
                for endpoint in &v.data.endpoints {
                    check_string(&endpoint.name, &self.limits)?;
                }
                ViewReply::Net(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::RenewLease(_) | Expectation::ReleaseLease(_) => {
                typed!(());
                ViewReply::Unit(ReplyHandle::new((), credit, stamp))
            }
            Expectation::CancelQuery => {
                ViewReply::Cancelled(ReplyHandle::new(typed!(bool), credit, stamp))
            }
            Expectation::CommandRequest(_) | Expectation::Undo(_) | Expectation::Redo(_) => {
                let start = raw.get().as_ptr() as usize - frame.payload.as_ptr() as usize;
                let end = start + raw.get().len();
                let value =
                    RawCommandResponse::from_frame(frame.payload, start..end, self.session)?;
                if let Expectation::Undo(expected) | Expectation::Redo(expected) = &expected.request
                {
                    let revision = if value.outcome == crate::response::CommandOutcome::Accepted {
                        expected.revision.checked_add(1)
                    } else {
                        Some(expected.revision)
                    };
                    if value
                        .command_state
                        .is_some_and(|actual| Some(actual.revision) != revision)
                    {
                        return Err(invalid("action terminal revision mismatch"));
                    }
                }
                ViewReply::Command(ReplyHandle::new(value, credit, stamp))
            }
            Expectation::SessionStatus => {
                let value = typed!(crate::response::SessionStatus);
                if crate::response::validate_command_authority(
                    value.key,
                    value.command_state,
                    value.readiness,
                )
                .is_err()
                    || Some(value.session) != self.session
                    || value.key.is_some_and(|key| key.session != value.session)
                {
                    return Err(invalid("status session mismatch"));
                }
                ViewReply::Status(ReplyHandle::new(value, credit, stamp))
            }
            Expectation::ObservationsQuery(expected) => {
                let start = raw.get().as_ptr() as usize - frame.payload.as_ptr() as usize;
                let end = start + raw.get().len();
                ViewReply::Observations(ReplyHandle::new(
                    crate::observation::RawObservationPage::from_frame(
                        frame.payload,
                        start..end,
                        *expected,
                        &self.limits,
                    )?,
                    credit,
                    stamp,
                ))
            }
            Expectation::RegistryList { session, limit } => {
                let value = typed!(crate::response::RegistryListResponse);
                if value.session != *session {
                    return Err(invalid("registry list session mismatch"));
                }
                check_count(value.commands.len(), *limit, &self.limits)?;
                ViewReply::RegistryList(ReplyHandle::new(value, credit, stamp))
            }
            Expectation::RegistryDescribe {
                session,
                registry_id,
            } => {
                let start = raw.get().as_ptr() as usize - frame.payload.as_ptr() as usize;
                let end = start + raw.get().len();
                ViewReply::RegistryDescription(ReplyHandle::new(
                    crate::response::RawRegistryDescription::from_frame(
                        frame.payload,
                        start..end,
                        *session,
                        registry_id,
                    )?,
                    credit,
                    stamp,
                ))
            }
            Expectation::CancelCommand => ViewReply::CommandCancelled(ReplyHandle::new(
                typed!(crate::response::CancelCommandResponse),
                credit,
                stamp,
            )),
            Expectation::TimingQuery {
                key,
                analysis,
                report,
            } => {
                use crate::timing::{TimingUnavailable, TimingView};
                let v = typed!(QueryResult<TimingView>);
                check_key(*key, &v)?;
                if v.truncated
                    || v.next.is_some()
                    || v.data.analysis != *analysis
                    || v.data.report != *report
                    || v.data.scenario != 0
                {
                    return Err(invalid("timing response does not match request"));
                }
                if self
                    .timing
                    .is_none_or(|t| t.configuration != v.data.configuration)
                    || analysis.is_some_and(|a| Some(a.configuration) != v.data.configuration)
                {
                    return Err(invalid(
                        "timing response configuration does not match hello and request",
                    ));
                }
                let reasons = &v.data.reasons;
                if reasons.is_empty()
                    || reasons.len() > 3
                    || reasons.windows(2).any(|p| p[0] >= p[1])
                    || (reasons.contains(&TimingUnavailable::BoundedAnalysisUnsupported)
                        && reasons.len() != 1)
                    || reasons.contains(&TimingUnavailable::MissingLibrary)
                        != v.data.library.is_none()
                    || reasons.contains(&TimingUnavailable::MissingConfiguration)
                        != v.data.configuration.is_none()
                {
                    return Err(invalid("invalid timing unavailable reasons"));
                }
                if let Some(library) = &v.data.library {
                    check_string(&library.corner, &self.limits)?;
                    if library.bodies.is_empty() {
                        return Err(invalid("timing library has no body digests"));
                    }
                }
                ViewReply::Timing(ReplyHandle::new(v, credit, stamp))
            }
            Expectation::HistoryQuery(q) => {
                let v = typed!(QueryResult<Vec<crate::response::HistoryEntry>>);
                check_key(q.key, &v)?;
                check_count(v.data.len(), q.limit, &self.limits)?;
                check_cursor(v.next.as_ref(), &self.limits)?;
                if v.truncated != v.next.is_some()
                    || v.next.is_some() && v.data.len() != q.limit as usize
                {
                    return Err(invalid("history pagination is inconsistent"));
                }
                let mut redo = false;
                for row in &v.data {
                    check_string(&row.label, &self.limits)?;
                    if redo && row.applied {
                        return Err(invalid("history applied rows must form a prefix"));
                    }
                    redo |= !row.applied;
                }
                ViewReply::History(ReplyHandle::new(v, credit, stamp))
            }
        };
        self.expected.remove(&id);
        Ok(Some((id, Ok(reply))))
    }
    /// # Errors
    /// Reports partial framing and an absent binary half at EOF.
    pub fn finish(&self) -> Result<(), ViewError> {
        if self.header_len != 0 {
            return Err(ViewError::new(ErrorKind::Parse, "truncated frame at EOF"));
        }
        self.frames.finish()?;
        if self.expected.values().any(|e| e.metadata.is_some()) {
            return Err(ViewError::new(
                ErrorKind::Parse,
                "incomplete tile response at EOF",
            ));
        }
        Ok(())
    }
}
fn invalid(message: &str) -> ViewError {
    ViewError::new(ErrorKind::InvalidRequest, message)
}
fn check_key<T>(key: ViewKey, value: &QueryResult<T>) -> Result<(), ViewError> {
    if value.key != key {
        return Err(invalid("response key does not match request"));
    }
    Ok(())
}
fn check_string(value: &str, limits: &Limits) -> Result<(), ViewError> {
    if value.len() as u64 > limits.string_bytes {
        return Err(ViewError::new(
            ErrorKind::ResourceExhausted,
            "response string exceeds string limit",
        ));
    }
    Ok(())
}
fn check_cursor(cursor: Option<&crate::request::Cursor>, limits: &Limits) -> Result<(), ViewError> {
    if let Some(cursor) = cursor {
        check_string(&cursor.0, limits)?;
    }
    Ok(())
}
fn check_count(count: usize, requested: u32, limits: &Limits) -> Result<(), ViewError> {
    if count as u64 > u64::from(requested).min(limits.page_server_max) {
        return Err(ViewError::new(
            ErrorKind::ResourceExhausted,
            "response page exceeds requested limit",
        ));
    }
    Ok(())
}
fn check_selection(
    key: ViewKey,
    limit: u32,
    v: &QueryResult<Vec<SelectionObject>>,
    limits: &Limits,
) -> Result<(), ViewError> {
    check_key(key, v)?;
    check_cursor(v.next.as_ref(), limits)?;
    check_count(v.data.len(), limit, limits)?;
    for row in &v.data {
        check_string(&row.name, limits)?;
        if let ObjectPath::Available { path } = &row.path {
            check_string(path, limits)?;
        }
        check_geometry(&row.geometry)?;
    }
    Ok(())
}
fn check_geometry(geometry: &ObjectGeometry) -> Result<(), ViewError> {
    if let ObjectGeometry::Available { bounds } = geometry
        && (bounds[0] > bounds[2] || bounds[1] > bounds[3])
    {
        return Err(invalid("selection geometry has inverted bounds"));
    }
    Ok(())
}
pub(super) fn request_key(request: &Request) -> Option<ViewKey> {
    if matches!(
        request,
        Request::CommandRequest(_)
            | Request::Undo(_)
            | Request::Redo(_)
            | Request::RegistryDescribe(_)
    ) {
        None
    } else {
        Expectation::from_request(request).key()
    }
}

#[cfg(test)]
mod raw_owner_tests {
    use super::*;
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one correlated decoder witness for technology catalog constraints"
    )]
    fn technology_catalog_is_sorted_and_correlates_with_binary_records() {
        use crate::request::{LayerKind, TileBounds, TileQuery};
        use crate::tile::{RecordValue, Tile, TileRecord};
        let limits = Limits::default();
        let key = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let request = Request::TileQuery(TileQuery {
            lease: crate::LeaseId(1),
            key,
            rect: sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 10, y: 10 },
            ),
            lod: 2,
            min_area: 0,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Routes, LayerKind::Vias],
            max_records: 10,
        });
        let run = |mut catalog: serde_json::Value, id: u32, cut: Option<u32>| {
            for layer in catalog.as_array_mut().unwrap() {
                let fields = layer.as_object_mut().unwrap();
                fields.entry("kind").or_insert(serde_json::json!("routing"));
                fields.entry("direction").or_insert(serde_json::Value::Null);
                let order = fields["id"].clone();
                fields.entry("stack_order").or_insert(order);
                fields
                    .entry("lower_routing_layer")
                    .or_insert(serde_json::Value::Null);
                fields
                    .entry("content")
                    .or_insert(serde_json::json!("unknown"));
            }
            let mut decoder = ResponseDecoder::with_budget(limits.clone(), Budget::new(10_000_000));
            decoder.expect(RequestId(2), &request).unwrap();
            let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"key":key,"data":{"tile_id":42,"unavailable_layers":[],"technology_layers":catalog},"truncated":false,"next":null}})).unwrap();
            let metadata = crate::frame::encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            decoder.feed(&metadata)?;
            let tile = Tile {
                key,
                tile_id: 42,
                lod: 2,
                label_pool: vec![],
                records: vec![TileRecord {
                    layer: if cut.is_some() {
                        LayerKind::Vias
                    } else {
                        LayerKind::Routes
                    },
                    object: None,
                    coordinates: [0, 0, 10, 10],
                    value: cut.map_or(RecordValue::LayerRectangle(id), |cut_layer| {
                        RecordValue::ViaRectangle {
                            layer: id,
                            cut_layer,
                        }
                    }),
                }],
            };
            let payload = crate::tile::encode_tile(&tile, &limits).unwrap();
            let frame = crate::frame::encode_frame(
                &Frame {
                    kind: FrameKind::Tile,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            decoder.feed(&frame).map(|_| ())
        };
        assert!(run(serde_json::json!([{"id": 1, "name":"metal1"}]), 1, None).is_ok());
        let catalog =
            serde_json::json!([{"id":1,"name":"metal"},{"id":2,"name":"cut","kind":"cut"}]);
        assert!(run(catalog.clone(), 1, Some(2)).is_ok());
        for cut in [1, 3] {
            let error = run(catalog.clone(), 1, Some(cut)).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidRequest);
            assert!(
                error
                    .message
                    .contains("owning cut layer is absent or is not a cut layer")
            );
        }
        assert!(
            run(serde_json::json!([{"id": 1, "name":"metal1"}]), 2, None)
                .unwrap_err()
                .message
                .contains("absent")
        );
        assert!(
            run(
                serde_json::json!([{"id": 1, "name":"a"}, {"id":1,"name":"b"}]),
                1,
                None
            )
            .unwrap_err()
            .message
            .contains("sorted unique")
        );
        for (catalog, message) in [
            (
                serde_json::json!([{"id":1,"name":"cut","kind":"cut","direction":"horizontal"}]),
                "direction requires routing",
            ),
            (
                serde_json::json!([{"id":1,"name":"wire","lower_routing_layer":0}]),
                "cut relation requires cut",
            ),
            (
                serde_json::json!([{"id":1,"name":"cut","kind":"cut","lower_routing_layer":0}]),
                "cut relation requires a lower routing layer",
            ),
            (
                serde_json::json!([{"id":1,"name":"a","stack_order":1},{"id":2,"name":"b","stack_order":1}]),
                "stack order",
            ),
        ] {
            let error = run(catalog, 1, None).unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidRequest);
            assert!(error.message.contains(message), "{}", error.message);
        }
    }
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one witness checks peak admission and both owner lifetimes"
    )]
    fn tile_peak_is_prepaid_but_retained_credit_tracks_live_allocations() {
        use crate::request::{LayerKind, TileBounds, TileQuery};
        use crate::tile::{RecordValue, Tile, TileRecord};
        let limits = Limits::default();
        let key = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let request = Request::TileQuery(TileQuery {
            lease: crate::LeaseId(1),
            key,
            rect: sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 100, y: 100 },
            ),
            lod: 2,
            min_area: 0,
            bounds: TileBounds::Source,
            layers: vec![LayerKind::Instances],
            max_records: 4097,
        });
        let metadata = crate::response::QueryResult {
            key,
            data: TileMetadata {
                tile_id: 42,
                unavailable_layers: vec![],
                technology_layers: vec![],
            },
            truncated: false,
            next: None,
        };
        let metadata_payload =
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":metadata}))
                .unwrap();
        let metadata_charge = 16 * metadata_payload.len() as u64 + 4096;
        let metadata_frame = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: metadata_payload,
            },
            &limits,
        )
        .unwrap();
        let record = TileRecord {
            layer: LayerKind::Instances,
            object: Some(crate::ObjectId {
                kind: crate::ObjectKind::Instance,
                raw: 7,
            }),
            coordinates: [1, 2, 9, 10],
            value: RecordValue::Rectangle,
        };
        let tile = Tile {
            key,
            tile_id: 42,
            lod: 2,
            records: vec![record; 4097],
            label_pool: vec![],
        };
        let payload = crate::tile::encode_tile(&tile, &limits).unwrap();
        let peak = 16 * payload.len() as u64 + 4096;
        let frame = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Tile,
                request_id: 2,
                payload,
            },
            &limits,
        )
        .unwrap();
        let short = Budget::new(metadata_charge + peak - 1);
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), short.clone());
        decoder.expect(RequestId(2), &request).unwrap();
        assert!(decoder.feed(&metadata_frame).unwrap().is_empty());
        assert_eq!(
            decoder.feed(&frame).unwrap_err().kind,
            ErrorKind::ResourceExhausted
        );
        drop(decoder);
        assert_eq!(short.used(), 0);
        let budget = Budget::new(metadata_charge + peak);
        let mut decoder = ResponseDecoder::with_budget(limits, budget.clone());
        decoder.expect(RequestId(2), &request).unwrap();
        assert!(decoder.feed(&metadata_frame).unwrap().is_empty());
        let events = decoder.feed(&frame).unwrap();
        let Ok(ViewReply::Tile(reply)) = &events[0].1 else {
            panic!("expected tile reply")
        };
        assert!(
            reply.tile.records.capacity() > reply.tile.records.len(),
            "fixture crosses record Vec growth boundary"
        );
        let retained = crate::cache::encoded_owner_bytes::<TileReply>() as u64
            + (reply.tile.records.capacity() * std::mem::size_of::<TileRecord>()) as u64
            + reply.tile.label_pool.capacity() as u64;
        assert_eq!(
            budget.used(),
            metadata_charge + retained,
            "settled tile retains only actual live allocation capacities"
        );
        let alias = reply.clone();
        let metadata_alias = reply.metadata.clone();
        drop(events);
        assert_eq!(budget.used(), metadata_charge + retained);
        drop(alias);
        assert_eq!(budget.used(), metadata_charge);
        drop(metadata_alias);
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn action_terminal_uses_raw_response_allowance_for_undo_and_redo() {
        let limits = Limits::default();
        let view = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let expected = crate::CommandStateKey { view, revision: 4 };
        for request in [
            Request::Undo(crate::request::Undo { expected }),
            Request::Redo(crate::request::Redo { expected }),
        ] {
            let payload =
                serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{
                    "key":view,"command_state":{"view":view,"revision":5},"outcome":"accepted",
                    "recovery":"not_needed","readiness":"ready","publication":"closed",
                    "report":{"availability":"unavailable","reason":"resource_exhausted"}
                }}))
                .unwrap();
            let owner = crate::cache::encoded_owner_bytes::<RawCommandResponse>() as u64;
            let raw_peak = 6 * payload.len() as u64 + owner + 4096;
            let budget = Budget::new(raw_peak);
            let mut decoder = ResponseDecoder::with_budget(limits.clone(), budget.clone());
            decoder.session = Some(view.session);
            decoder.expect(RequestId(2), &request).unwrap();
            let wire = crate::frame::encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            let result = decoder.feed(&wire).unwrap();
            assert!(matches!(&result[0].1, Ok(ViewReply::Command(_))));
            drop(result);
            assert_eq!(budget.used(), 0);
        }
    }
    #[test]
    fn tile_header_exceeding_query_record_bound_is_rejected_before_reservation() {
        let limits = Limits {
            tile_label_bytes: 1,
            ..Limits::default()
        };
        let budget = Budget::new(limits.cache_bytes);
        let key = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let request = Request::TileQuery(crate::request::TileQuery {
            lease: crate::LeaseId(1),
            key,
            rect: sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 0, y: 0 },
                sc_core::geom::Point { x: 10, y: 10 },
            ),
            lod: 2,
            min_area: 0,
            bounds: crate::request::TileBounds::Source,
            layers: vec![crate::request::LayerKind::Instances],
            max_records: 1,
        });
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&budget));
        decoder.expect(RequestId(2), &request).unwrap();
        let header = FrameHeader {
            kind: FrameKind::Tile,
            request_id: 2,
            payload_bytes: 98,
        }
        .encode(&limits)
        .unwrap();
        let error = decoder.feed(&header).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidRequest);
        assert_eq!(error.message, "tile payload exceeds query bound");
        assert_eq!(budget.used(), 0);
    }
    #[test]
    fn action_terminals_require_exact_accepted_and_rejected_revisions() {
        let limits = Limits::default();
        let view = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let expected = crate::CommandStateKey { view, revision: 4 };
        for redo in [false, true] {
            for (outcome, revision, valid) in [
                ("accepted", 5, true),
                ("accepted", 4, false),
                ("accepted", 6, false),
                ("rejected", 4, true),
                ("rejected", 5, false),
            ] {
                let request = if redo {
                    Request::Redo(crate::request::Redo { expected })
                } else {
                    Request::Undo(crate::request::Undo { expected })
                };
                let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
                decoder.session = Some(view.session);
                decoder.expect(RequestId(2), &request).unwrap();
                let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{
                    "key":view,"command_state":{"view":view,"revision":revision},"outcome":outcome,
                    "recovery":"not_needed","readiness":"ready","publication":"closed",
                    "report":{"availability":"unavailable","reason":"resource_exhausted"}
                }})).unwrap();
                let wire = crate::frame::encode_frame(
                    &Frame {
                        kind: FrameKind::Json,
                        request_id: 2,
                        payload,
                    },
                    &limits,
                )
                .unwrap();
                let result = decoder.feed(&wire);
                if valid {
                    assert!(matches!(&result.unwrap()[0].1, Ok(ViewReply::Command(_))));
                } else {
                    assert_eq!(
                        result.unwrap_err().message,
                        "action terminal revision mismatch"
                    );
                }
            }
        }
    }

    #[test]
    fn property_geometry_credit_covers_fixed_owner_and_lasts_through_last_clone() {
        let limits = Limits::default();
        let key = ViewKey {
            session: crate::SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let object = crate::ObjectId {
            kind: crate::ObjectKind::Instance,
            raw: 0,
        };
        let request = Request::PropertiesQuery(crate::request::PropertiesQuery {
            lease: crate::LeaseId(1),
            key,
            object,
            limit: 1,
            cursor: None,
        });
        let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"key":key,"data":{"object":object,"geometry":{"availability":"available","bounds":[-50,20,90,70]},"properties":[{"property":"name","value":"source"}]},"truncated":true,"next":"cursor"}})).unwrap();
        let allowance = payload.len() as u64 * 16 + 4096;
        assert!(4096 >= crate::cache::encoded_owner_bytes::<QueryResult<PropertyPage>>());
        let bytes = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: payload.clone(),
            },
            &limits,
        )
        .unwrap();
        let small = Budget::new(allowance - 1);
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&small));
        decoder.expect(RequestId(2), &request).unwrap();
        let error = decoder.feed(&bytes).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "client cache_bytes exhausted");
        assert_eq!(small.used(), 0);
        let budget = Budget::new(allowance);
        for _ in 0..3 {
            let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&budget));
            decoder.expect(RequestId(2), &request).unwrap();
            let (_, result) = decoder.feed(&bytes).unwrap().pop().unwrap();
            let ViewReply::Properties(page) = result.unwrap() else {
                panic!("wrong property family");
            };
            assert_eq!(
                page.data.geometry,
                ObjectGeometry::Available {
                    bounds: [-50, 20, 90, 70]
                }
            );
            assert_eq!(budget.used(), allowance);
            let held = page.clone();
            drop(page);
            drop(decoder);
            assert_eq!(budget.used(), allowance);
            assert_eq!(held.data.object, object);
            drop(held);
            assert_eq!(budget.used(), 0);
        }
        eprintln!(
            "properties P={} allowance={} fixed_owner={} page_layout={}",
            payload.len(),
            allowance,
            crate::cache::encoded_owner_bytes::<QueryResult<PropertyPage>>(),
            std::mem::size_of::<PropertyPage>()
        );
    }
    fn observation_page() -> serde_json::Value {
        serde_json::json!({"session":crate::SessionId([4;16]),"after":0,"through":3,"first_sequence":2,"last_sequence":3,"dropped_before":1,
            "stream_state":"live","current":{"attempt":1,"step":"db.stats.s1","step_truncated":false,"state":"ok","progress":{"done":3,"total":10},"key":null,"readiness":"unavailable","publication":"detached"},
            "records":[{"sequence":1,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":1,"last":1}},
            {"sequence":2,"attempt":1,"step":"db.stats.s1","step_truncated":false,"view":null,"body":{"kind":"accepted_diagnostic","diagnostic":{"id":{"attempt":1,"origin":"env","task":null,"seq":0},"code":"API0005","declared_severity":"warning","summary":"reviewed static summary","summary_truncated":false},"disposition":"suppressed","final_severity":null}},
            {"sequence":3,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":3,"last":3}}],"more":false})
    }
    #[test]
    fn observation_query_session_scope_and_raw_credit() {
        let limits = Limits::default();
        let budget = Budget::new(limits.cache_bytes);
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&budget));
        let request = Request::ObservationsQuery(crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        });
        assert_eq!(Expectation::from_request(&request).key(), None);
        decoder.expect(RequestId(2), &request).unwrap();
        let payload = serde_json::to_vec(
            &serde_json::json!({"jsonrpc":"2.0","id":"2","result":observation_page()}),
        )
        .unwrap();
        let payload_bytes = payload.len();
        let wire = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload,
            },
            &limits,
        )
        .unwrap();
        let mut replies = decoder.feed(&wire).unwrap();
        let reply = replies.pop().unwrap().1.unwrap();
        let mut cache = crate::cache::ReplyCache::new();
        cache.insert(RequestId(2), reply.clone());
        let ViewReply::Observations(raw) = reply else {
            panic!("wrong observation family")
        };
        let expected = payload_bytes as u64
            + crate::cache::encoded_owner_bytes::<crate::observation::RawObservationPage>() as u64;
        assert_eq!(budget.used(), expected);
        let held = raw.clone();
        drop(raw);
        cache.clear();
        drop(decoder);
        drop(replies);
        assert_eq!(budget.used(), expected);
        assert_eq!(held.decode().unwrap().through, 3);
        drop(held);
        assert_eq!(budget.used(), 0);
        eprintln!(
            "raw observation payload={payload_bytes} fixed={}",
            crate::cache::encoded_owner_bytes::<crate::observation::RawObservationPage>()
        );
    }
    #[test]
    fn observation_historical_progress_and_state_keys_need_no_current_key_equality() {
        let session = crate::SessionId([4; 16]);
        let old = ViewKey {
            session,
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let current = ViewKey { epoch: 2, ..old };
        for state in [false, true] {
            let sequence = if state { 4 } else { 3 };
            let high = sequence + 3;
            let body = if state {
                serde_json::json!({"kind":"step_state","state":"ok","readiness":"ready","publication":"queued"})
            } else {
                serde_json::json!({"kind":"progress","done":3,"total":10})
            };
            let value = serde_json::json!({"session":session,"after":0,"through":high,"first_sequence":sequence,"last_sequence":high,"dropped_before":sequence-1,
                "stream_state":"live","current":{"attempt":2,"step":"db.stats.s2","step_truncated":false,"state":"running","progress":{"done":0,"total":0},"key":current,"readiness":"ready","publication":"queued"},
                "records":[{"sequence":sequence-1,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":1,"last":sequence-1}},
                {"sequence":sequence,"attempt":1,"step":"db.stats.s1","step_truncated":false,"view":old,"body":body},
                {"sequence":high,"attempt":null,"step":"","step_truncated":false,"view":null,"body":{"kind":"gap","first":sequence+1,"last":high}}],"more":false});
            let request = crate::observation::ObservationsQuery {
                session,
                after: 0,
                limit: 3,
            };
            let bytes = serde_json::to_vec(&value).unwrap();
            let length = bytes.len();
            let raw = crate::observation::RawObservationPage::from_frame(
                bytes,
                0..length,
                request,
                &Limits::default(),
            )
            .unwrap();
            assert_eq!(raw.decode().unwrap().records[1].view, Some(old));
            for key in [
                ViewKey {
                    session: crate::SessionId([5; 16]),
                    ..old
                },
                ViewKey { revision: 1, ..old },
            ] {
                let mut bad = value.clone();
                bad["records"][1]["view"] = serde_json::to_value(key).unwrap();
                let bytes = serde_json::to_vec(&bad).unwrap();
                let length = bytes.len();
                let error = crate::observation::RawObservationPage::from_frame(
                    bytes,
                    0..length,
                    request,
                    &Limits::default(),
                )
                .unwrap_err();
                assert_eq!(error.kind, ErrorKind::InvalidParams);
                assert_eq!(error.message, "invalid observation records");
            }
        }
    }
    #[test]
    fn observation_truncated_current_label_requires_full_cap() {
        let limits = Limits::default();
        let request = crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        };
        let mut page = observation_page();
        page["current"]["step_truncated"] = serde_json::json!(true);
        let bytes = serde_json::to_vec(&page).unwrap();
        let len = bytes.len();
        let failure =
            crate::observation::RawObservationPage::from_frame(bytes, 0..len, request, &limits)
                .expect_err("a short current label cannot witness truncation at the cap");
        assert_eq!(failure.kind, ErrorKind::InvalidParams);
        assert_eq!(failure.kind.code(), -32602);
        assert_eq!(failure.message, "inconsistent observation page metadata");
    }
    #[test]
    fn observation_truncated_record_label_requires_full_cap() {
        let limits = Limits::default();
        let request = crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        };
        let mut page = observation_page();
        page["records"][1]["step_truncated"] = serde_json::json!(true);
        let bytes = serde_json::to_vec(&page).unwrap();
        let len = bytes.len();
        let failure =
            crate::observation::RawObservationPage::from_frame(bytes, 0..len, request, &limits)
                .expect_err("a short record label cannot witness truncation at the cap");
        assert_eq!(failure.kind, ErrorKind::InvalidParams);
        assert_eq!(failure.kind.code(), -32602);
        assert_eq!(failure.message, "invalid observation records");
    }
    #[test]
    fn observation_truncated_labels_at_tiny_caps_preserve_gaps() {
        let request = crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        };
        for (cap, label) in [(0, ""), (1, "d"), (2, "db")] {
            let limits = Limits {
                string_bytes: cap,
                ..Limits::default()
            };
            // Zero is a raw-codec boundary only; negotiation requires positive limits.
            if cap == 0 {
                let failure = limits.validate_config().unwrap_err();
                assert_eq!(failure.kind, ErrorKind::InvalidParams);
                assert_eq!(failure.message, "string_bytes must be positive");
            } else {
                limits.validate_config().unwrap();
            }
            let mut page = observation_page();
            page["current"]["step"] = serde_json::json!(label);
            page["current"]["step_truncated"] = serde_json::json!(true);
            page["records"][1]["step"] = serde_json::json!(label);
            page["records"][1]["step_truncated"] = serde_json::json!(true);
            page["records"][1]["body"] =
                serde_json::json!({"kind":"progress", "done":3, "total":10});
            let bytes = serde_json::to_vec(&page).unwrap();
            let len = bytes.len();
            let raw =
                crate::observation::RawObservationPage::from_frame(bytes, 0..len, request, &limits)
                    .unwrap();
            let decoded = raw.decode().unwrap();
            assert_eq!(decoded.current.step.as_deref(), Some(label));
            assert!(decoded.current.step_truncated);
            assert_eq!(decoded.records[1].step, label);
            assert!(decoded.records[1].step_truncated);
            for (index, sequence) in [(0, 1), (2, 3)] {
                let gap = &decoded.records[index];
                assert_eq!(gap.sequence, sequence);
                assert_eq!(gap.attempt, None);
                assert_eq!(gap.step, "");
                assert!(!gap.step_truncated);
                assert_eq!(
                    gap.body,
                    crate::observation::ObservationBody::Gap {
                        first: sequence,
                        last: sequence,
                    }
                );
            }
        }
    }
    #[test]
    fn observation_env_final_severity_matches_policy_transitions() {
        let limits = Limits::default();
        let request = crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        };
        // Policy can preserve, promote or suppress non-errors, but never
        // demote a warning or change an error.
        for (declared, final_severity, valid) in [
            ("warning", Some("note"), false),
            ("note", Some("note"), true),
            ("note", Some("warning"), true),
            ("note", Some("error"), true),
            ("note", None, true),
            ("warning", Some("warning"), true),
            ("warning", Some("error"), true),
            ("warning", None, true),
            ("error", Some("note"), false),
            ("error", Some("warning"), false),
            ("error", Some("error"), true),
            ("error", None, false),
        ] {
            let mut page = observation_page();
            let body = &mut page["records"][1]["body"];
            body["diagnostic"]["declared_severity"] = serde_json::json!(declared);
            body["disposition"] = serde_json::json!(if final_severity.is_some() {
                "reported"
            } else {
                "suppressed"
            });
            body["final_severity"] = serde_json::json!(final_severity);
            let bytes = serde_json::to_vec(&page).unwrap();
            let len = bytes.len();
            let result =
                crate::observation::RawObservationPage::from_frame(bytes, 0..len, request, &limits);
            if valid {
                assert!(
                    result.is_ok(),
                    "{declared} -> {final_severity:?}: {result:?}"
                );
            } else {
                let failure = result.expect_err("policy cannot produce this severity transition");
                assert_eq!(failure.kind, ErrorKind::InvalidParams);
                assert_eq!(failure.kind.code(), -32602);
                assert_eq!(failure.message, "invalid observation records");
            }
        }
    }
    #[test]
    fn observation_strict_raw_validation_rejects_gaps_codes_flags_and_wrong_scope() {
        let limits = Limits::default();
        let request = crate::observation::ObservationsQuery {
            session: crate::SessionId([4; 16]),
            after: 0,
            limit: 3,
        };
        let mut cases = Vec::new();
        let original = observation_page();
        for (path, value) in [
            ("/session", serde_json::json!(crate::SessionId([5; 16]))),
            ("/after", serde_json::json!(1)),
            ("/through", serde_json::json!(2)),
            ("/records/0/body/first", serde_json::json!(0)),
            (
                "/records/1/body/diagnostic/code",
                serde_json::json!("api0005"),
            ),
            (
                "/records/1/body/diagnostic/id/attempt",
                serde_json::json!(2),
            ),
            (
                "/records/1/body/diagnostic/summary_truncated",
                serde_json::json!(true),
            ),
            (
                "/records/1/body/final_severity",
                serde_json::json!("warning"),
            ),
            ("/records/0/step_truncated", serde_json::json!(true)),
        ] {
            let mut page = original.clone();
            *page.pointer_mut(path).unwrap() = value;
            // A truncated static summary can be shorter than its cap at a UTF-8
            // boundary, so the flag alone is valid. Null+truncated is not.
            if path.ends_with("summary_truncated") {
                page["records"][1]["body"]["diagnostic"]["summary"] = serde_json::Value::Null;
            }
            cases.push(page);
        }
        let mut extra = original.clone();
        extra["records"][0]["body"]["diagnostic"] = serde_json::Value::Null;
        cases.push(extra);
        let mut missing = original.clone();
        missing["current"].as_object_mut().unwrap().remove("key");
        cases.push(missing);
        let mut below_retention = original.clone();
        below_retention["first_sequence"] = serde_json::json!(3);
        below_retention["dropped_before"] = serde_json::json!(2);
        cases.push(below_retention);
        let mut preview = original.clone();
        preview["records"][1]["body"]
            .as_object_mut()
            .unwrap()
            .remove("disposition");
        preview["records"][1]["body"]
            .as_object_mut()
            .unwrap()
            .remove("final_severity");
        preview["records"][1]["body"]["kind"] = serde_json::json!("diagnostic_preview");
        preview["records"][1]["body"]["diagnostic"]["id"]["origin"] = serde_json::json!("boundary");
        cases.push(preview);
        let mut future = original.clone();
        future["records"][1]["attempt"] = serde_json::json!(2);
        future["records"][1]["body"]["diagnostic"]["id"]["attempt"] = serde_json::json!(2);
        cases.push(future);
        let mut idle = original.clone();
        idle["current"]["state"] = serde_json::json!("idle");
        cases.push(idle);
        let mut empty = original.clone();
        empty["records"][1]["body"]["diagnostic"]["summary"] = serde_json::json!("");
        empty["records"][1]["body"]["diagnostic"]["summary_truncated"] = serde_json::json!(true);
        cases.push(empty);
        for page in cases {
            let bytes = serde_json::to_vec(&page).unwrap();
            let len = bytes.len();
            let failure =
                crate::observation::RawObservationPage::from_frame(bytes, 0..len, request, &limits)
                    .unwrap_err();
            assert_eq!(failure.kind, ErrorKind::InvalidParams, "{page}");
            assert!(failure.message.contains("observation"), "{failure:?}");
        }
    }
    #[test]
    fn registry_description_matches_the_admitted_command_identity() {
        let limits = Limits::default();
        let session = crate::SessionId([4; 16]);
        for registry_id in ["io.write_def", "db.stats"] {
            let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
            decoder
                .expect(
                    RequestId(2),
                    &Request::RegistryDescribe(crate::request::RegistryDescribe {
                        session,
                        registry_id: "io.write_def".into(),
                    }),
                )
                .unwrap();
            let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"session":session,"registry_id":registry_id,"metadata":{},"params_schema":{"type":"object"},"output_schema":{"type":"null"}}})).unwrap();
            let wire = crate::frame::encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: 2,
                    payload,
                },
                &limits,
            )
            .unwrap();
            let result = decoder.feed(&wire);
            if registry_id == "io.write_def" {
                assert!(matches!(
                    &result.unwrap()[0].1,
                    Ok(ViewReply::RegistryDescription(_))
                ));
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .message
                        .contains("registry description command mismatch")
                );
            }
        }
    }
    #[test]
    fn complete_raw_command_credit_survives_decoder_and_last_clone() {
        let limits = Limits::default();
        let budget = Budget::new(limits.cache_bytes);
        let session = crate::SessionId([4; 16]);
        let key = ViewKey {
            session,
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&budget));
        decoder.session = Some(session);
        decoder
            .expect(
                RequestId(2),
                &Request::CommandRequest(crate::request::CommandRequest {
                    expected: key,
                    registry_id: "db.stats".into(),
                    params: serde_json::json!({}),
                    knob_overrides: BTreeMap::default(),
                }),
            )
            .unwrap();
        let payload = serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0","id":"2","result":{"key":key,"command_state":{"view":key,"revision":0},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":vec![true; 10_000],"diagnostics":[],"metrics":[{"step":"s","seq":0,"iter":1,"name":"m","value":0.0}]}}}})).unwrap();
        let bytes = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: payload.clone(),
            },
            &limits,
        )
        .unwrap();
        let mut replies = decoder.feed(&bytes).unwrap();
        let (_, result) = replies.pop().unwrap();
        let ViewReply::Command(reply) = result.unwrap() else {
            panic!("wrong report family")
        };
        assert_eq!(
            budget.used(),
            payload.len() as u64 + crate::cache::encoded_owner_bytes::<RawCommandResponse>() as u64
        );
        let held = reply.clone();
        drop(replies);
        drop(decoder);
        drop(reply);
        assert!(budget.used() > payload.len() as u64);
        assert!(held.raw_report().contains("true,true"));
        assert_eq!(
            held.raw_metrics(),
            Some(r#"[{"step":"s","seq":0,"iter":1,"name":"m","value":0.0}]"#)
        );
        drop(held);
        assert_eq!(budget.used(), 0);
        eprintln!(
            "raw command fixed owner={} bytes",
            crate::cache::encoded_owner_bytes::<RawCommandResponse>()
        );
    }
}

#[cfg(test)]
mod history_owner_tests {
    use super::*;
    #[test]
    fn history_credit_lasts_through_last_owner_and_refuses_one_byte_short() {
        let limits = Limits::default();
        let key = ViewKey {
            session: crate::SessionId([7; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let request = Request::HistoryQuery(crate::request::HistoryQuery {
            lease: crate::LeaseId(1),
            key,
            limit: 1,
            cursor: None,
        });
        let payload = serde_json::to_vec(&serde_json::json!({
            "jsonrpc":"2.0","id":"2","result":{"key":key,
            "data":[{"label":"é\n\u{202e}","epoch":0,"applied":false}],
            "next":null,"truncated":false}
        }))
        .unwrap();
        let allowance = payload.len() as u64 * 16 + 4096;
        let wire = crate::frame::encode_frame(
            &Frame {
                kind: FrameKind::Json,
                request_id: 2,
                payload: payload.clone(),
            },
            &limits,
        )
        .unwrap();
        let small = Budget::new(allowance - 1);
        let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&small));
        decoder.expect(RequestId(2), &request).unwrap();
        let error = decoder.feed(&wire).unwrap_err();
        assert_eq!(
            (error.kind, error.message.as_str()),
            (ErrorKind::ResourceExhausted, "client cache_bytes exhausted")
        );
        assert_eq!(small.used(), 0);
        let budget = Budget::new(allowance);
        for _ in 0..3 {
            let mut decoder = ResponseDecoder::with_budget(limits.clone(), Arc::clone(&budget));
            decoder.expect(RequestId(2), &request).unwrap();
            let (_, reply) = decoder.feed(&wire).unwrap().pop().unwrap();
            let ViewReply::History(page) = reply.unwrap() else {
                panic!("history family")
            };
            assert_eq!(page.data[0].label, "é\n\u{202e}");
            let held = page.clone();
            drop(page);
            drop(decoder);
            assert_eq!(budget.used(), allowance, "history clone lost its credit");
            assert!(!held.data[0].applied);
            drop(held);
            assert_eq!(budget.used(), 0);
        }
        eprintln!(
            "history client P={} admitted={allowance} fixed_owner={}",
            payload.len(),
            crate::cache::encoded_owner_bytes::<QueryResult<Vec<crate::response::HistoryEntry>>>()
        );
    }
}
