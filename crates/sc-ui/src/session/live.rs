//! One observed accepted key, one acquisition intent and one staged scene.
#[cfg(test)]
use super::LAYERS;
use super::{
    AcquireLatest, CoreRect, DisplayRequest, Inspection, LatestRequest, LayerKind, Lease, Limits,
    LocalMode, Rect, Request, RequestId, Scene, Session, TileQuery, ViewReply, VisibleLayers,
    domain, rect, wire_rect,
};
use sc_view::{error::ErrorKind, response::SessionStatus};
use std::time::{Duration, Instant};

pub(super) struct Refresh {
    pub observed: Option<SessionStatus>,
    pub continuous: bool,
    pub expired: bool,
    next_status: Instant,
    pub(super) next_acquire: Instant,
    status_request: Option<RequestId>,
    intent: Option<sc_view::ViewKey>,
    candidate: Option<Candidate>,
    initial_profile: Option<super::tiles::StableTiles>,
    unwanted: Option<Lease>,
    release_request: Option<RequestId>,
    pub promotions: u64,
    pub acquisitions: u64,
    pub issue: Option<String>,
}
struct Candidate {
    lease: Lease,
    token: DisplayRequest,
    die: Option<Rect>,
    bounds_done: bool,
    bounds_request: Option<RequestId>,
    tile: LatestRequest,
    requested: Option<CoreRect>,
    requested_layers: VisibleLayers,
    scene: Option<Scene>,
    proof: Option<(RequestId, ViewReply)>,
    stable: Option<super::tiles::StableTiles>,
    retry: Instant,
}
impl Candidate {
    fn next_tile_query(
        &self,
        rect: CoreRect,
        layers: VisibleLayers,
        limits: &Limits,
    ) -> Option<TileQuery> {
        if !self.bounds_done
            || self.tile.0.is_some()
            || self.requested == Some(rect) && self.requested_layers == layers
        {
            return None;
        }
        Some(TileQuery {
            min_area: 0,
            bounds: sc_view::request::TileBounds::Clipped,
            lease: self.lease.lease,
            key: self.token.key,
            rect,
            lod: 3,
            layers: layers.query_layers(),
            max_records: u32::try_from(limits.tile_records).unwrap_or(65536),
        })
    }
    fn record_tile_submission(
        &mut self,
        result: Result<RequestId, sc_view::error::ViewError>,
        rect: CoreRect,
        layers: VisibleLayers,
    ) -> Result<(), sc_view::error::ViewError> {
        let id = result?;
        self.tile.replace(id);
        self.requested = Some(rect);
        self.requested_layers = layers;
        Ok(())
    }
    fn complete(
        &self,
        wanted: CoreRect,
        layers: VisibleLayers,
        observed: Option<sc_view::ViewKey>,
        continuous: bool,
        expired: bool,
    ) -> bool {
        self.bounds_done
            && self.scene.is_some()
            && self
                .stable
                .as_ref()
                .is_none_or(|stable| stable.current_ready)
            && self.requested == Some(wanted)
            && self.requested_layers == layers
            && continuous
            && !expired
            && observed == Some(self.token.key)
    }
}
impl Refresh {
    pub fn new(now: Instant) -> Self {
        Self {
            observed: None,
            continuous: true,
            expired: false,
            next_status: now,
            next_acquire: now,
            status_request: None,
            intent: None,
            candidate: None,
            initial_profile: None,
            unwanted: None,
            release_request: None,
            promotions: 0,
            acquisitions: 0,
            issue: None,
        }
    }
    pub(super) fn acquisition_due(
        &self,
        now: Instant,
        displayed: Option<sc_view::ViewKey>,
    ) -> Option<sc_view::ViewKey> {
        if !self.continuous
            || self.expired
            || now < self.next_acquire
            || self.candidate.is_some()
            || self.unwanted.is_some()
            || self.release_request.is_some()
        {
            return None;
        }
        self.observed?
            .key
            .filter(|key| key.revision == 0 && Some(*key) != displayed)
    }
}
impl Session {
    pub(crate) fn next_repaint_deadline(&self, now: Instant) -> Option<Instant> {
        if self.disconnected {
            return None;
        }
        let mut deadline = matches!(self.console, crate::console::Attachment::Finishing)
            .then(|| now.checked_add(self.cadence()))
            .flatten();
        if self
            .client
            .as_ref()
            .is_some_and(sc_view::client::Client::foreground_busy)
        {
            return deadline;
        }
        if let Some(next) = self.events.next_deadline() {
            deadline = Some(deadline.map_or(next, |current| current.min(next)));
        }
        let mut add = |next: Instant| {
            deadline = Some(deadline.map_or(next, |current| current.min(next)));
        };
        if self.is_live() {
            if self.live.status_request.is_none() {
                add(self.live.next_status);
            }
            if self.live.release_request.is_none()
                && (self.live.unwanted.is_some()
                    || (self.acquiring.is_none()
                        && !self.live.expired
                        && self.live.candidate.is_none()
                        && self.live.continuous
                        && self
                            .live
                            .observed
                            .and_then(|status| status.key)
                            .is_some_and(|key| {
                                key.revision == 0 && Some(key) != self.displayed_key()
                            })))
            {
                add(self.live.next_acquire);
            }
            if let Some(candidate) = &self.live.candidate
                && candidate.retry > now
                && candidate.bounds_request.is_none()
                && candidate.tile.0.is_none()
                && candidate
                    .stable
                    .as_ref()
                    .is_none_or(|stable| stable.pending.is_none())
            {
                add(candidate.retry);
            }
        }
        deadline
    }
    pub(super) fn candidate_token(&self) -> Option<DisplayRequest> {
        self.live
            .candidate
            .as_ref()
            .map(|candidate| candidate.token)
    }
    #[cfg(test)]
    pub(super) fn candidate_progress(&self) -> String {
        self.live.candidate.as_ref().map_or_else(|| format!("no candidate; intent={:?} acquiring={:?} observed={:?} status_request={:?}",
            self.live.intent, self.acquiring, self.live.observed.and_then(|status| status.key), self.live.status_request), |candidate| {
            format!("candidate={} bounds={} bounds_request={:?} requested={:?} scene={} retry={:?} stable={}",
                candidate.token.generation, candidate.bounds_done, candidate.bounds_request, candidate.requested,
                candidate.scene.is_some(), candidate.retry,
                candidate.stable.as_ref().map_or_else(|| "none".into(), super::tiles::StableTiles::progress))
        })
    }
    pub(super) fn candidate_has_stable(&self) -> bool {
        self.live
            .candidate
            .as_ref()
            .is_some_and(|candidate| candidate.stable.is_some())
    }
    pub(super) fn evict_candidate_reclaimable(&mut self) -> bool {
        match (&mut self.live.candidate, &self.client) {
            (Some(candidate), Some(client)) => candidate
                .stable
                .as_mut()
                .is_some_and(|stable| stable.evict_reclaimable(client)),
            _ => false,
        }
    }
    pub(super) fn candidate_bootstrap_waiting(&self) -> bool {
        self.stable_screen.is_some()
            && self
                .live
                .candidate
                .as_ref()
                .is_some_and(|candidate| candidate.bounds_done && candidate.stable.is_none())
    }
    pub(super) fn start_candidate_stable_if_ready(&mut self) {
        let (Some(screen), Some(candidate)) = (self.stable_screen, self.live.candidate.as_ref())
        else {
            return;
        };
        if !candidate.bounds_done || candidate.stable.is_some() || self.stable_refused {
            return;
        }
        let token = candidate.token;
        let die = candidate
            .die
            .unwrap_or_else(|| rect([i32::MIN, i32::MIN, i32::MAX, i32::MAX]));
        let Some(client) = self.client.as_mut() else {
            return;
        };
        if self.stable.is_none()
            && (!(self.prepared_console.is_some()
                || matches!(self.console, crate::console::Attachment::Ready(_)))
                || !client.foreground_install_ready())
        {
            return;
        }
        if self.stable.is_none() {
            self.viewport.fit(die, screen);
        }
        let wanted = self
            .wanted
            .unwrap_or_else(|| wire_rect(self.viewport.visible_bounds(screen)));
        let result = if let Some(current) = &self.stable {
            Ok(current.sibling(token))
        } else if let Some(profile) = &self.live.initial_profile {
            Ok(profile.sibling(token))
        } else {
            super::tiles::StableTiles::new(client, token, screen)
        };
        if let Ok(mut stable) = result {
            if stable
                .interest(
                    wanted,
                    self.viewport.scale(),
                    &self.visible_layers.query_layers(),
                )
                .is_ok()
            {
                self.wanted = Some(wanted);
                if let Some(mut profile) = self.live.initial_profile.take() {
                    profile.transfer_bookkeeping_to(&mut stable);
                }
                if let Some(candidate) = &mut self.live.candidate {
                    candidate.stable = Some(stable);
                }
            } else {
                self.stable_refused = true;
                self.live.issue = Some("Update unavailable: view exceeds admitted capacity".into());
            }
        } else {
            self.stable_refused = true;
            self.live.issue = Some("Update unavailable: insufficient admitted capacity".into());
        }
    }
    #[must_use]
    pub fn is_live(&self) -> bool {
        matches!(self.mode, LocalMode::Live { .. })
    }
    #[must_use]
    pub fn local_mode(&self) -> &LocalMode {
        &self.mode
    }
    #[must_use]
    pub fn continuous_update(&self) -> bool {
        self.live.continuous
    }
    pub fn set_continuous_update(&mut self, enabled: bool) {
        if !self.is_live() {
            return;
        }
        self.live.continuous = enabled;
        self.abandon_candidate();
        if let Some(id) = self.acquiring.take()
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        self.live.intent = None;
        if enabled && self.live.expired {
            self.live.unwanted = self.lease.take();
            self.display = None;
            self.live.expired = false;
            self.live.next_acquire = Instant::now();
        }
        self.refresh_text();
    }
    #[must_use]
    pub fn displayed_key(&self) -> Option<sc_view::ViewKey> {
        self.scene.as_ref().map(Scene::key)
    }
    #[must_use]
    pub fn observed_status(&self) -> Option<SessionStatus> {
        self.live.observed
    }
    #[must_use]
    pub fn inspection_available(&self) -> bool {
        !self.disconnected
            && !self.live.expired
            && self.display.as_ref().is_some_and(|view| {
                self.client
                    .as_ref()
                    .is_none_or(|client| client.view_is_valid(view))
            })
    }
    /// The actual private discovery target, for a maintained off-thread review client.
    #[must_use]
    pub fn local_target(&self) -> Option<sc_view::client::LocalTarget> {
        self.target.clone()
    }
    #[must_use]
    pub fn local_limits(&self) -> &Limits {
        &self.limits
    }
    #[must_use]
    pub fn refresh_counts(&self) -> (u64, u64) {
        (self.live.acquisitions, self.live.promotions)
    }
    fn cadence(&self) -> Duration {
        Duration::from_millis(self.limits.refresh_ms)
    }
    pub(super) fn observe(&mut self, status: SessionStatus) {
        let expected = if self.is_live() {
            sc_view::response::SessionMode::Live
        } else {
            sc_view::response::SessionMode::CheckpointReadOnly
        };
        if status.mode != expected {
            self.fail(format!(
                "Local mode mismatch: requested {expected:?}, server reports {:?}",
                status.mode
            ));
            return;
        }
        self.live.observed = Some(status);
        if self
            .live
            .issue
            .as_ref()
            .is_some_and(|issue| issue.starts_with("Status unavailable:"))
        {
            self.live.issue = None;
        }
        if self
            .live
            .candidate
            .as_ref()
            .is_some_and(|candidate| Some(candidate.token.key) != status.key)
        {
            self.abandon_candidate();
        }
        self.refresh_text();
    }
    pub(super) fn expire_display(&mut self, message: String) {
        if self.live.expired {
            return;
        }
        self.live.expired = true;
        self.live.continuous = false;
        self.abandon_candidate();
        if let Some(id) = self.acquiring.take()
            && let Some(client) = self.client.as_mut()
        {
            client.cancel(id);
        }
        self.clear_inspection();
        self.live.issue = Some(message);
        self.status = if self.is_live() {
            "Stale · inspection unavailable · resume to reacquire".into()
        } else {
            "Stale · lease expired · reopen checkpoint to inspect".into()
        };
    }
    fn clear_inspection(&mut self) {
        self.clear_history();
        if let Some(client) = self.client.as_mut() {
            for id in [
                self.inspection.rows_request,
                self.inspection.property_request,
                self.inspection.net_request,
                self.tile_request.0,
            ]
            .into_iter()
            .flatten()
            {
                client.cancel(id);
            }
        }
        self.inspection = Inspection::default();
        self.tile_request = LatestRequest::default();
        self.bounds_request = None;
        self.requested = None;
        self.fit_target = None;
        self.fit_pending = false;
        self.pointer = None;
    }
    fn abandon_candidate(&mut self) {
        if self.live.candidate.is_some() {
            self.live.next_acquire = Instant::now() + self.cadence();
        }
        if let Some(mut candidate) = self.live.candidate.take() {
            // Before first promotion the candidate is the only owner of the
            // installed profile's bookkeeping. Keep it until a fresh sibling
            // has been admitted under the replacement authority.
            if self.stable.is_none()
                && let Some(stable) = candidate.stable.take()
            {
                self.live.initial_profile = Some(stable);
            }
            if let Some(client) = self.client.as_mut()
                && let Err(error) = client.abandon_view(&candidate.token)
            {
                self.live.unwanted = Some(candidate.lease);
                self.live.issue = Some(error.to_string());
            }
        }
    }
    pub(super) fn invalidate_candidate_viewport(&mut self) {
        if let Some(candidate) = self.live.candidate.as_mut() {
            if let Some(id) = candidate.tile.0.take()
                && let Some(client) = self.client.as_mut()
            {
                client.cancel(id);
            }
            candidate.requested = None;
            candidate.scene = None;
            candidate.proof = None;
        }
    }
    pub(super) fn handle_refresh_error(
        &mut self,
        id: RequestId,
        error: &sc_view::error::ViewError,
    ) -> bool {
        if self.live.status_request == Some(id) {
            self.live.status_request = None;
            self.live.issue = Some(format!("Status unavailable: {error}"));
            self.refresh_text();
            return true;
        }
        if self.live.release_request == Some(id) {
            self.live.release_request = None;
            if error.kind == ErrorKind::LeaseExpired {
                self.live.unwanted = None;
            }
            self.live.issue = Some(error.to_string());
            return true;
        }
        if self.is_live() && self.acquiring == Some(id) {
            self.acquiring = None;
            self.live.next_acquire = Instant::now() + self.cadence();
            self.live.intent = None;
            self.live.issue = Some(format!("Update unavailable: {error}"));
            self.refresh_text();
            return true;
        }
        if self.live.candidate.as_ref().is_some_and(|candidate| {
            candidate
                .stable
                .as_ref()
                .is_some_and(|stable| stable.owns(id))
                || candidate.bounds_request == Some(id)
                || candidate.tile.0 == Some(id)
        }) {
            if let Some(stable) = self
                .live
                .candidate
                .as_mut()
                .and_then(|candidate| candidate.stable.as_mut())
                && stable.owns(id)
            {
                stable.failed_with_error(id, error);
                self.live.issue = Some(format!("Update incomplete: {error}"));
                return true;
            }
            self.abandon_candidate();
            self.live.issue = Some(format!("Update unavailable: {error}"));
            self.refresh_text();
            return true;
        }
        false
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one correlated completion transfers candidate identity and charged reply ownership together"
    )]
    pub(super) fn apply_refresh(&mut self, id: RequestId, reply: &ViewReply) -> bool {
        if let ViewReply::Status(status) = reply {
            if self.live.status_request == Some(id) {
                self.live.status_request = None;
                self.observe(**status);
            }
            if let Some(client) = self.client.as_mut() {
                client.release_completed(id);
            }
            return true;
        }
        if self.live.release_request == Some(id) {
            self.live.release_request = None;
            self.live.unwanted = None;
            return true;
        }
        if let ViewReply::Lease(lease) = reply
            && self.is_live()
        {
            if self.acquiring != Some(id) {
                return true;
            }
            self.acquiring = None;
            let intent = self.live.intent.take();
            if let Some(client) = self.client.as_mut() {
                match client.stage_view((**lease).clone()) {
                    Ok(token) => {
                        if !self.live.continuous
                            || self.live.expired
                            || intent != Some(token.key)
                            || self.live.observed.and_then(|s| s.key) != Some(token.key)
                            || self.displayed_key() == Some(token.key)
                                && self.inspection_available()
                        {
                            self.live.next_acquire = Instant::now() + self.cadence();
                            if let Some(client) = self.client.as_mut() {
                                let _ = client.abandon_view(&token);
                            }
                            self.live.issue = Some("Update unavailable: latest published view does not match observed accepted state".into());
                        } else {
                            self.live.candidate = Some(Candidate {
                                lease: (**lease).clone(),
                                token,
                                die: None,
                                bounds_done: false,
                                bounds_request: None,
                                tile: LatestRequest::default(),
                                requested: None,
                                requested_layers: self.visible_layers,
                                scene: None,
                                proof: None,
                                stable: None,
                                retry: Instant::now(),
                            });
                            self.live.issue = None;
                        }
                    }
                    Err(error) => {
                        self.live.next_acquire = Instant::now() + self.cadence();
                        self.live.unwanted = Some((**lease).clone());
                        self.live.issue = Some(error.to_string());
                    }
                }
            }
            return true;
        }
        let Some(candidate) = self.live.candidate.as_mut() else {
            return false;
        };
        let stable_owned = candidate
            .stable
            .as_ref()
            .is_some_and(|stable| stable.owns(id));
        if candidate.bounds_request != Some(id) && candidate.tile.0 != Some(id) && !stable_owned {
            return false;
        }
        if !self
            .client
            .as_ref()
            .is_some_and(|client| client.accept(&candidate.token, id, reply))
        {
            return true;
        }
        if let ViewReply::Tile(tile) = reply {
            if stable_owned {
                if let (Some(stable), Some(client)) = (&mut candidate.stable, &mut self.client) {
                    let scene =
                        stable.complete(client, id, tile.clone(), self.stable.as_mut(), None);
                    if candidate.scene.is_none() && stable.cover.is_some() {
                        candidate.scene = scene;
                    }
                }
                return true;
            }
            if let Some(client) = self.client.as_mut() {
                client.release_completed(id);
            }
            if candidate.bounds_request == Some(id) {
                candidate.bounds_request = None;
                if tile.metadata.truncated {
                    self.abandon_candidate();
                    self.live.issue = Some("Update unavailable: incomplete die bounds".into());
                    return true;
                }
                candidate.die = tile
                    .records
                    .iter()
                    .find(|record| record.layer == LayerKind::Die)
                    .map(|record| rect(record.coordinates));
                candidate.bounds_done = true;
            } else if candidate.tile.take(id) {
                match Scene::from_tile(candidate.token.key, tile.clone()) {
                    Ok(scene) => {
                        candidate.scene = Some(scene);
                        candidate.proof = Some((id, reply.clone()));
                    }
                    Err(error) => {
                        self.abandon_candidate();
                        self.live.issue = Some(format!("Update unavailable: {error}"));
                    }
                }
            }
        }
        true
    }
    pub(super) fn drive_refresh(&mut self, now: Instant) {
        self.drive_refresh_status(now);
        self.drive_refresh_actions(now);
    }
    pub(super) fn drive_refresh_status(&mut self, now: Instant) {
        if !self.is_live() {
            return;
        }
        let cadence = self.cadence();
        if now >= self.live.next_status
            && self.live.status_request.is_none()
            && let Some(client) = self.client.as_mut()
        {
            match client.submit(&Request::SessionStatus(sc_view::request::SessionStatus {})) {
                Ok(id) => {
                    self.live.status_request = Some(id);
                    self.live.next_status = now + cadence;
                }
                Err(error) if error.kind == ErrorKind::Busy => {}
                Err(error) => {
                    self.live.next_status = now + cadence;
                    self.live.issue = Some(format!("Status unavailable: {error}"));
                }
            }
        }
    }
    pub(super) fn drive_refresh_actions(&mut self, now: Instant) {
        if !self.is_live() {
            return;
        }
        let cadence = self.cadence();
        if self.live.release_request.is_none()
            && now >= self.live.next_acquire
            && let Some(lease) = self.live.unwanted.clone()
        {
            self.live.next_acquire = now + cadence;
            if let Some(client) = self.client.as_mut() {
                match client.submit(&Request::ReleaseLease(sc_view::request::ReleaseLease {
                    lease: lease.lease,
                    key: lease.key,
                })) {
                    Ok(id) => self.live.release_request = Some(id),
                    Err(error) if error.kind == ErrorKind::LeaseExpired => {
                        self.live.unwanted = None;
                    }
                    Err(error) => self.live.issue = Some(error.to_string()),
                }
            }
        }
        let displayed = if self.inspection_available() {
            self.displayed_key()
        } else {
            None
        };
        if self.acquiring.is_none()
            && let Some(key) = self.live.acquisition_due(now, displayed)
        {
            if displayed.is_some() && self.limits.lease_per_client < 2 {
                self.live.next_acquire = now + cadence;
                self.live.issue = Some("Update unavailable: selected lease_per_client=1 preserves displayed inspection".into());
            } else if let Some(client) = self.client.as_mut() {
                match client.submit(&Request::AcquireLatest(AcquireLatest {})) {
                    Ok(id) => {
                        self.live.next_acquire = now + cadence;
                        self.acquiring = Some(id);
                        self.live.intent = Some(key);
                        self.live.acquisitions = self.live.acquisitions.saturating_add(1);
                        self.live.issue = None;
                    }
                    Err(error) if error.kind == ErrorKind::Busy => {}
                    Err(error) => {
                        self.live.next_acquire = now + cadence;
                        self.live.issue = Some(format!("Update unavailable: {error}"));
                    }
                }
            }
        }
        self.drive_candidate(now);
        self.refresh_text();
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one staging transaction checks complete die, scene, intent and scope before atomic promotion"
    )]
    pub(super) fn drive_candidate(&mut self, now: Instant) {
        let wanted = self.wanted;
        let layers = self.visible_layers;
        let Some(candidate) = self.live.candidate.as_mut() else {
            return;
        };
        if !self
            .client
            .as_ref()
            .is_some_and(|client| client.view_is_valid(&candidate.token))
        {
            self.abandon_candidate();
            self.live.issue = Some("Update unavailable: candidate lease expired".into());
            return;
        }
        if now < candidate.retry {
            return;
        }
        let rect = wanted.unwrap_or_else(|| candidate.die.map_or_else(domain, wire_rect));
        if candidate.bounds_done && self.stable_screen.is_some() && candidate.stable.is_none() {
            return;
        }
        let stable_mode = candidate.stable.is_some();
        if let (Some(stable), Some(client)) = (&mut candidate.stable, &mut self.client) {
            if stable
                .interest(rect, self.viewport.scale(), &layers.query_layers())
                .is_err()
            {
                self.live.issue = Some("Update incomplete: view exceeds admitted capacity".into());
                return;
            }
            candidate.requested = Some(rect);
            candidate.requested_layers = layers;
            if candidate.scene.is_none() && stable.current_ready {
                candidate.scene = stable.representative();
            }
            if let Err(error) = stable.submit_next(client)
                && error.kind != ErrorKind::Busy
            {
                self.live.issue = Some(format!("Update incomplete: {error}"));
            }
        }
        let query = if stable_mode {
            None
        } else if !candidate.bounds_done && candidate.bounds_request.is_none() {
            Some((
                true,
                TileQuery {
                    min_area: 0,
                    bounds: sc_view::request::TileBounds::Clipped,
                    lease: candidate.lease.lease,
                    key: candidate.token.key,
                    rect: domain(),
                    lod: 2,
                    layers: vec![LayerKind::Die],
                    max_records: 1,
                },
            ))
        } else {
            candidate
                .next_tile_query(rect, layers, &self.limits)
                .map(|query| (false, query))
        };
        if let Some((bounds, query)) = query
            && let Some(client) = self.client.as_mut()
        {
            let result = client.submit_view(&candidate.token, &Request::TileQuery(query));
            let result = if bounds {
                result.map(|id| candidate.bounds_request = Some(id))
            } else {
                candidate.record_tile_submission(result, rect, layers)
            };
            if let Err(error) = result
                && error.kind != ErrorKind::Busy
            {
                candidate.retry = now + Duration::from_millis(self.limits.refresh_ms);
                self.live.issue = Some(format!("Update unavailable: {error}"));
            }
        }
        let complete = candidate.complete(
            rect,
            layers,
            self.live.observed.and_then(|status| status.key),
            self.live.continuous,
            self.live.expired,
        ) && (candidate.stable.is_some()
            || candidate.proof.as_ref().is_some_and(|(id, reply)| {
                self.client
                    .as_ref()
                    .is_some_and(|client| client.accept(&candidate.token, *id, reply))
            }));
        if !complete {
            return;
        }
        let token = candidate.token;
        if let Some(client) = self.client.as_mut()
            && let Err(error) = client.promote_view(&token)
        {
            self.live.issue = Some(error.to_string());
            return;
        }
        let Some(mut candidate) = self.live.candidate.take() else {
            return;
        };
        if let (Some(old), Some(next)) = (&mut self.stable, &mut candidate.stable) {
            old.transfer_bookkeeping_to(next);
        }
        if let Some(next) = &mut candidate.stable {
            next.mark_displayed();
        }
        let initial = self.scene.is_none();
        self.clear_inspection();
        self.display = Some(token);
        self.lease = Some(candidate.lease);
        self.die = candidate.die;
        self.bounds_done = true;
        self.scene = candidate.scene;
        self.cover = candidate
            .stable
            .as_ref()
            .and_then(|stable| stable.cover.clone());
        if candidate.stable.is_some() {
            self.stable = candidate.stable;
        }
        self.proof = candidate.proof;
        self.requested = candidate.requested;
        self.requested_layers = candidate.requested_layers;
        self.wanted = candidate.requested;
        self.fit_pending = initial && self.die.is_some();
        self.live.promotions = self.live.promotions.saturating_add(1);
        self.live.issue = None;
    }
    pub(super) fn refresh_text(&mut self) {
        if !self.is_live() || self.disconnected || self.live.expired {
            return;
        }
        let newer = self
            .live
            .observed
            .and_then(|status| status.key)
            .is_some_and(|key| Some(key) != self.displayed_key());
        let unavailable = self
            .live
            .observed
            .is_some_and(|status| status.key.is_none());
        self.status = if !self.live.continuous {
            if unavailable {
                "Live · paused · accepted state unavailable".into()
            } else if newer {
                "Live · paused · newer data available".into()
            } else {
                "Live · paused".into()
            }
        } else if let Some(issue) = &self.live.issue {
            format!("Live · {issue}")
        } else if unavailable {
            "Live · accepted state unavailable".into()
        } else if self.live.candidate.is_some() || self.acquiring.is_some() {
            "Live · staging accepted data".into()
        } else if newer {
            "Live · newer data available".into()
        } else if self.scene.is_some() {
            "Live · up to date".into()
        } else {
            "Live · waiting for accepted data".into()
        };
        if !self.live.continuous
            && let Some(issue) = &self.live.issue
        {
            self.status.push_str(" · ");
            self.status.push_str(issue);
        }
        if let Some(scene) = &self.scene {
            if let Some(stable) = &self.stable {
                if stable.incomplete {
                    self.status.push_str(" · geometry incomplete");
                } else if !stable.status_geometry_ready() {
                    self.status.push_str(" · geometry pending");
                }
                if stable.source_partial {
                    self.status.push_str(" · some layers unavailable");
                }
            } else {
                if self.tile_request.0.is_some()
                    || self.wanted != self.requested
                    || self.requested_layers != self.visible_layers
                {
                    self.status.push_str(" · geometry pending");
                }
                if scene.metadata().truncated {
                    self.status.push_str(" · geometry truncated");
                } else if !scene.metadata().data.unavailable_layers.is_empty() {
                    self.status.push_str(" · some layers unavailable");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
    #[expect(
        clippy::too_many_lines,
        reason = "one real-session witness tracks profile, lease authority and promotion across pause"
    )]
    fn initial_candidate_pause_resume_keeps_prepaid_profile_and_new_authority() {
        let input = |name| {
            std::path::PathBuf::from(
                std::env::var_os(name).unwrap_or_else(|| panic!("explicit {name} required")),
            )
        };
        crate::with_local_shutdown(|workers| {
            let mut session = Session::open_configured(
                super::super::LocalOpenOptions {
                    checkpoint: input("SC_UI_LIVE_CHECKPOINT"),
                    executable: Some(input("SC_UI_LIVE_SC")),
                    mode: LocalMode::Live {
                        command_run: input("SC_UI_LIVE_WORK_ROOT")
                            .join(format!("initial-candidate-retry-{}", std::process::id())),
                    },
                    limits: sc_view::limits::LimitConfig {
                        refresh_ms: Some(5),
                        ..Default::default()
                    },
                },
                Some(&workers),
            )
            .unwrap();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
            session.begin_stable_opening(screen).unwrap();
            let deadline = Instant::now() + Duration::from_secs(180);
            loop {
                session.poll();
                session.prepare_console();
                session.attach_console(&workers);
                assert!(
                    !session.disconnected && !session.stable_refused,
                    "{}",
                    session.status
                );
                if session
                    .live
                    .candidate
                    .as_ref()
                    .is_some_and(|candidate| candidate.stable.is_some())
                {
                    break;
                }
                assert!(
                    session.stable.is_none(),
                    "first candidate promoted before test transition"
                );
                assert!(
                    Instant::now() < deadline,
                    "initial candidate did not install profile: {}",
                    session.status
                );
                std::thread::yield_now();
            }
            let first = session.live.candidate.as_ref().unwrap().token;
            let budget = session.local_limits().cache_bytes;
            session.set_continuous_update(false);
            assert!(session.live.candidate.is_none());
            assert!(session.stable.is_none());
            session.set_continuous_update(true);
            loop {
                session.poll();
                session.prepare_console();
                session.attach_console(&workers);
                assert!(
                    !session.disconnected && !session.stable_refused,
                    "{}: {:?}",
                    session.status,
                    session.live.issue
                );
                if let Some(candidate) = session.live.candidate.as_ref()
                    && candidate.stable.is_some()
                {
                    assert_eq!(candidate.token.key, first.key);
                    assert_ne!(candidate.token.generation, first.generation);
                    assert_eq!(session.local_limits().cache_bytes, budget);
                    break;
                }
                assert!(
                    session.stable.is_none(),
                    "replacement promoted before its profile was checked"
                );
                assert!(
                    Instant::now() < deadline,
                    "replacement candidate did not reuse the profile: {}",
                    session.status
                );
                std::thread::yield_now();
            }
            while !session.stable_coverage_ready() {
                session.poll();
                session.prepare_console();
                session.attach_console(&workers);
                assert!(
                    !session.disconnected && !session.stable_refused,
                    "{}",
                    session.status
                );
                assert!(
                    Instant::now() < deadline,
                    "replacement candidate did not promote: {}",
                    session.status
                );
                std::thread::yield_now();
            }
            assert_eq!(session.displayed_key(), Some(first.key));
            assert_ne!(session.display.unwrap().generation, first.generation);
        });
    }
    #[test]
    fn repaint_deadline_tracks_due_status_without_polling_pending_request() {
        let mut session = crate::session::test_support::live_status_session();
        let now = Instant::now();
        session.live.next_status = now + Duration::from_millis(25);
        session.live.observed = None;
        assert_eq!(
            session.next_repaint_deadline(now),
            Some(session.live.next_status)
        );
        session.live.status_request = Some(RequestId(99));
        assert_eq!(session.next_repaint_deadline(now), None);
        session.console = crate::console::Attachment::Finishing;
        assert_eq!(
            session.next_repaint_deadline(now),
            Some(now + session.cadence())
        );
        session.console = crate::console::Attachment::Initializing;
        session.disconnected = true;
        session.live.status_request = None;
        assert_eq!(session.next_repaint_deadline(now), None);
    }
    #[test]
    fn terminal_candidate_does_not_spin_and_expired_release_keeps_deadline() {
        let mut session = crate::session::test_support::live_status_session();
        let now = Instant::now();
        session.live.status_request = Some(RequestId(99));
        session.stable_screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 700.0),
        ));
        let mut candidate = completed_candidate();
        candidate.retry = now.checked_sub(Duration::from_millis(1)).unwrap();
        session.live.candidate = Some(candidate);
        assert_eq!(session.next_repaint_deadline(now), None);
        session.live.candidate.as_mut().unwrap().retry = now + Duration::from_millis(40);
        assert_eq!(
            session.next_repaint_deadline(now),
            Some(now + Duration::from_millis(40))
        );
        session.live.candidate = None;
        session.live.expired = true;
        session.live.unwanted = session.lease.clone();
        session.live.next_acquire = now + Duration::from_millis(20);
        assert_eq!(
            session.next_repaint_deadline(now),
            Some(session.live.next_acquire)
        );
    }
    fn assert_layer_refresh_pending_until_matching_tile(continuous: bool) {
        let mut session = crate::session::test_support::live_status_session();
        session.fit_pending = false;
        session.request_view(rect([0, 0, 100, 100]));
        crate::session::test_support::mark_view_submitted(&mut session);
        session.set_continuous_update(continuous);
        session.visibility.set(LayerKind::Pins, false);
        session.refresh_visible_layers();
        let query = crate::session::test_support::pending_tile_query(&session).unwrap();
        assert!(!query.layers.contains(&LayerKind::Pins));
        // Record the same state that drive installs after successful admission.
        session.tile_request.replace(RequestId(2));
        session.requested = Some(query.rect);
        session.requested_layers = session.visible_layers;
        session.refresh_text();
        assert!(
            session.status.contains("geometry pending"),
            "{}",
            session.status
        );
        assert_eq!(session.continuous_update(), continuous);
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
        assert!(!session.promote_tile(
            RequestId(1),
            crate::session::test_support::key(),
            crate::session::test_support::reply([30, 30, 40, 40], false)
        ));
        session.refresh_text();
        assert!(
            session.status.contains("geometry pending"),
            "{}",
            session.status
        );
        assert!(session.promote_tile(
            RequestId(2),
            crate::session::test_support::key(),
            crate::session::test_support::reply([30, 30, 40, 40], false)
        ));
        session.refresh_text();
        assert!(
            !session.status.contains("geometry pending"),
            "{}",
            session.status
        );
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [30, 30, 40, 40]
        );
        assert_eq!(
            session.status,
            if continuous {
                "Live · up to date"
            } else {
                "Live · paused"
            }
        );
    }
    #[test]
    fn active_layer_refresh_stays_pending_after_admission_until_matching_tile() {
        assert_layer_refresh_pending_until_matching_tile(true);
    }
    #[test]
    fn paused_layer_refresh_stays_pending_after_admission_until_matching_tile() {
        assert_layer_refresh_pending_until_matching_tile(false);
    }
    #[test]
    #[ignore = "requires SC_UI_LARGE_CHECKPOINT, matching SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
    #[allow(
        clippy::too_many_lines,
        reason = "one real proxy source, lease, frame and lifetime witness keeps its timing boundaries ordered"
    )]
    fn observation_large_tile_rpc_proxy_delivery_witness() {
        use sc_view::frame::{Frame, FrameHeader, FrameKind, HEADER_BYTES, encode_frame};
        use serde_json::{Value, json};
        fn send(writer: &mut impl std::io::Write, id: u64, method: &str, params: &Value) {
            writer.write_all(&encode_frame(&Frame{kind:FrameKind::Json,request_id:id,payload:serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params})).unwrap()},&Limits::default()).unwrap()).unwrap();
        }
        fn receive(reader: &mut impl std::io::Read) -> Frame {
            let mut bytes = [0; HEADER_BYTES];
            reader.read_exact(&mut bytes).unwrap();
            let header = FrameHeader::decode(&bytes, &Limits::default()).unwrap();
            let mut payload = vec![0; header.payload_bytes];
            reader.read_exact(&mut payload).unwrap();
            Frame {
                kind: header.kind,
                request_id: header.request_id,
                payload,
            }
        }
        let checkpoint = std::env::var_os("SC_UI_LARGE_CHECKPOINT")
            .expect("explicit large source")
            .into();
        let executable = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_SC").expect("matching companion"),
        );
        let root = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("retained Work root"),
        );
        crate::with_local_shutdown(|workers| {
            let mut session = Session::open_configured(
                super::super::LocalOpenOptions {
                    checkpoint,
                    executable: Some(executable.clone()),
                    mode: LocalMode::Live {
                        command_run: root.join(format!("large-proxy-{}", std::process::id())),
                    },
                    limits: super::super::LimitConfig::default(),
                },
                Some(&workers),
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            while session.live.observed.is_none() {
                session.poll();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(32));
            }
            session.set_continuous_update(false);
            let target = session.local_target().unwrap();
            let transport = sc_view::transport::RemoteTransport::new(vec![
                executable.to_str().unwrap().into(),
                "rpc-proxy".into(),
                "--".into(),
                "{run}".into(),
            ])
            .unwrap();
            let mut proxy = transport
                .spawn("localhost", target.run.to_str().unwrap())
                .unwrap();
            send(
                proxy.input.as_mut().unwrap(),
                1,
                "hello",
                &json!({"version":{"major":1,"minor":7}}),
            );
            assert_eq!(receive(&mut proxy.output).request_id, 1);
            send(
                proxy.input.as_mut().unwrap(),
                2,
                "acquire_latest",
                &json!({}),
            );
            let lease: Value = serde_json::from_slice(&receive(&mut proxy.output).payload).unwrap();
            let key: sc_view::ViewKey =
                serde_json::from_value(lease["result"]["key"].clone()).unwrap();
            let lease = sc_view::LeaseId(lease["result"]["lease"].as_u64().unwrap());
            let query = TileQuery {
                min_area: 0,
                bounds: sc_view::request::TileBounds::Clipped,
                lease,
                key,
                rect: super::super::wire_rect(super::super::rect([0, 0, 508_300, 511_360])),
                lod: 3,
                layers: LAYERS.to_vec(),
                max_records: 65536,
            };
            let started = Instant::now();
            send(
                proxy.input.as_mut().unwrap(),
                3,
                "tile_query",
                &serde_json::to_value(query).unwrap(),
            );
            let metadata = receive(&mut proxy.output);
            let first = started.elapsed();
            let metadata_json: Value = serde_json::from_slice(&metadata.payload).unwrap();
            assert!(metadata_json.get("error").is_none(), "{metadata_json}");
            let binary = receive(&mut proxy.output);
            let complete = started.elapsed();
            assert_eq!(binary.kind, FrameKind::Tile);
            let records = u32::from_le_bytes(binary.payload[56..60].try_into().unwrap());
            eprintln!(
                "rpc-proxy large tile: metadata={}B at{first:?}; binary={}B at{complete:?}; records={records}",
                metadata.payload.len(),
                binary.payload.len()
            );
            assert_eq!(records, 65536);
            assert!(proxy.wait().unwrap().success());
        });
    }
    #[test]
    #[ignore = "requires SC_UI_LARGE_CHECKPOINT, matching SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
    #[expect(
        clippy::too_many_lines,
        reason = "one witness checks a bounded large response across the socket"
    )]
    fn observation_large_tile_direct_socket_delivery_witness() {
        use sc_view::frame::{Frame, FrameHeader, FrameKind, HEADER_BYTES, encode_frame};
        use serde_json::{Value, json};
        use std::io::{Read as _, Write as _};
        fn send(
            socket: &mut std::os::unix::net::UnixStream,
            id: u64,
            method: &str,
            params: &Value,
        ) {
            socket.write_all(&encode_frame(&Frame{kind:FrameKind::Json,request_id:id,payload:serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params})).unwrap()},&Limits::default()).unwrap()).unwrap();
        }
        fn receive(socket: &mut std::os::unix::net::UnixStream) -> Frame {
            let mut bytes = [0; HEADER_BYTES];
            socket.read_exact(&mut bytes).unwrap();
            let header = FrameHeader::decode(&bytes, &Limits::default()).unwrap();
            let mut payload = vec![0; header.payload_bytes];
            socket.read_exact(&mut payload).unwrap();
            Frame {
                kind: header.kind,
                request_id: header.request_id,
                payload,
            }
        }
        let checkpoint = std::env::var_os("SC_UI_LARGE_CHECKPOINT")
            .expect("explicit large source")
            .into();
        let executable = std::env::var_os("SC_UI_LIVE_SC")
            .expect("matching companion")
            .into();
        let root = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("retained Work root"),
        );
        crate::with_local_shutdown(|workers| {
            let mut session = Session::open_configured(
                super::super::LocalOpenOptions {
                    checkpoint,
                    executable: Some(executable),
                    mode: LocalMode::Live {
                        command_run: root.join(format!("large-wire-{}", std::process::id())),
                    },
                    limits: super::super::LimitConfig::default(),
                },
                Some(&workers),
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            while session.live.observed.is_none() {
                session.poll();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(32));
            }
            session.set_continuous_update(false);
            let target = session.local_target().unwrap();
            let mut socket =
                std::os::unix::net::UnixStream::connect(target.run.join("session.sock")).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            send(
                &mut socket,
                1,
                "hello",
                &json!({"version":{"major":1,"minor":7}}),
            );
            assert_eq!(receive(&mut socket).request_id, 1);
            send(&mut socket, 2, "acquire_latest", &json!({}));
            let lease: Value = serde_json::from_slice(&receive(&mut socket).payload).unwrap();
            let key: sc_view::ViewKey =
                serde_json::from_value(lease["result"]["key"].clone()).unwrap();
            let lease = sc_view::LeaseId(lease["result"]["lease"].as_u64().unwrap());
            let query = TileQuery {
                min_area: 0,
                bounds: sc_view::request::TileBounds::Clipped,
                lease,
                key,
                rect: super::super::wire_rect(super::super::rect([0, 0, 508_300, 511_360])),
                lod: 3,
                layers: LAYERS.to_vec(),
                max_records: 65536,
            };
            let started = Instant::now();
            send(
                &mut socket,
                3,
                "tile_query",
                &serde_json::to_value(query).unwrap(),
            );
            let metadata = receive(&mut socket);
            let first = started.elapsed();
            let metadata_json: Value = serde_json::from_slice(&metadata.payload).unwrap();
            assert!(metadata_json.get("error").is_none(), "{metadata_json}");
            let binary = receive(&mut socket);
            let complete = started.elapsed();
            assert_eq!(binary.kind, FrameKind::Tile);
            let records = u32::from_le_bytes(binary.payload[56..60].try_into().unwrap());
            eprintln!(
                "direct large tile: metadata={}B at{first:?}; binary={}B at{complete:?}; records={records}; metadata={metadata_json}",
                metadata.payload.len(),
                binary.payload.len()
            );
            assert_eq!(records, 65536);
        });
    }
    #[test]
    #[ignore = "requires SC_UI_LARGE_CHECKPOINT, matching SC_UI_LIVE_SC and retained SC_UI_LIVE_WORK_ROOT"]
    fn observation_large_live_initial_view_reaches_ready() {
        let checkpoint = std::env::var_os("SC_UI_LARGE_CHECKPOINT")
            .expect("explicit large source")
            .into();
        let executable = std::env::var_os("SC_UI_LIVE_SC")
            .expect("matching companion")
            .into();
        let root = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("retained Work root"),
        );
        crate::with_local_shutdown(|workers| {
            let limits = super::super::LimitConfig::default();
            let mut session = Session::open_configured(
                super::super::LocalOpenOptions {
                    checkpoint,
                    executable: Some(executable),
                    mode: LocalMode::Live {
                        command_run: root.join(format!("large-initial-{}", std::process::id())),
                    },
                    limits,
                },
                Some(&workers),
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut previous = None;
            while !session.ready() && Instant::now() < deadline {
                session.poll();
                if session.live.issue != previous {
                    eprintln!(
                        "large initial refresh issue: {:?}; acquiring={:?}; candidate={}",
                        session.live.issue,
                        session.acquiring,
                        session.live.candidate.is_some()
                    );
                    previous.clone_from(&session.live.issue);
                }
                std::thread::sleep(Duration::from_millis(32));
            }
            let candidate = session.live.candidate.as_ref().map(|candidate| {
                (
                    candidate.token,
                    candidate.bounds_done,
                    candidate.bounds_request,
                    candidate.tile.0,
                    candidate.requested,
                    candidate.scene.as_ref().map(|scene| scene.records().len()),
                    candidate.proof.as_ref().map(|(id, reply)| {
                        (
                            *id,
                            session
                                .client
                                .as_ref()
                                .is_some_and(|client| client.accept(&candidate.token, *id, reply)),
                        )
                    }),
                )
            });
            assert!(
                session.ready(),
                "large view not ready: status={} issue={:?} observed={:?} acquiring={:?} wanted={:?} candidate={candidate:?} observer_pending={:?}",
                session.status,
                session.live.issue,
                session.live.observed,
                session.acquiring,
                session.wanted,
                session.events.pending()
            );
            assert_eq!(
                session
                    .scene
                    .as_ref()
                    .unwrap()
                    .records()
                    .iter()
                    .filter(|record| record.layer == LayerKind::Instances)
                    .count(),
                14_019
            );
        });
    }
    fn gated_status_reply(session: &mut Session, id: RequestId) -> ViewReply {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let mut events = session.client.as_mut().unwrap().poll();
            if let Some(event) = events.pop() {
                assert!(
                    events.is_empty(),
                    "status gate received extra completions: {events:?}"
                );
                match event {
                    sc_view::client::ClientEvent::Response { request, reply } => {
                        assert_eq!(
                            request, id,
                            "another request was admitted while the status gate was closed"
                        );
                        let reply = reply.unwrap();
                        assert!(matches!(reply, ViewReply::Status(_)));
                        return reply;
                    }
                    sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                }
            }
            assert!(
                Instant::now() < deadline,
                "gated status reply did not arrive"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "requires SC_UI_LIVE_CHECKPOINT, SC_UI_LIVE_SC and persistent SC_UI_LIVE_WORK_ROOT"]
    fn status_cadence_keeps_one_request_through_pause_expiry_and_delayed_reply() {
        let checkpoint = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_CHECKPOINT").expect("explicit source"),
        );
        let executable = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_SC").expect("explicit companion"),
        );
        let work = std::path::PathBuf::from(
            std::env::var_os("SC_UI_LIVE_WORK_ROOT").expect("persistent work root"),
        )
        .join(format!("fix1-status-{}", std::process::id()));
        crate::with_local_shutdown(|workers| {
            let options = super::super::LocalOpenOptions {
                checkpoint,
                executable: Some(executable),
                mode: LocalMode::Live {
                    command_run: work.clone(),
                },
                limits: super::super::LimitConfig {
                    refresh_ms: Some(37),
                    ..Default::default()
                },
            };
            let mut session = Session::open_configured(options, Some(&workers)).unwrap();
            super::super::live_tests::await_session(&mut session, Session::ready);
            session.set_continuous_update(false);
            let deadline = Instant::now() + Duration::from_secs(10);
            while session.live.status_request.is_some() || session.inspection.rows_request.is_some()
            {
                for event in session.client.as_mut().unwrap().poll() {
                    match event {
                        sc_view::client::ClientEvent::Response { request, reply } => {
                            session.apply(request, reply.unwrap());
                        }
                        sc_view::client::ClientEvent::Disconnected(error) => panic!("{error}"),
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "initial status/browsing did not settle"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(session.limits.refresh_ms, 37);
            let key = session.displayed_key();
            let now = Instant::now();
            session.live.next_status = now + Duration::from_millis(37);
            session.drive_refresh(now + Duration::from_millis(36));
            assert_eq!(session.live.status_request, None);
            session.drive_refresh(now + Duration::from_millis(37));
            let first = session
                .live
                .status_request
                .expect("status must poll while paused");
            let held = gated_status_reply(&mut session, first);
            session.set_continuous_update(true);
            session.drive_refresh(now + Duration::from_millis(74));
            assert_eq!(session.live.status_request, Some(first));
            session.set_continuous_update(false);
            session.expire_display("explicit scoped validity gate".into());
            session.drive_refresh(now + Duration::from_millis(370));
            assert_eq!(
                session.live.status_request,
                Some(first),
                "delayed reply admitted a second status request"
            );
            assert!(session.apply_refresh(first, &held));
            assert_eq!(session.live.status_request, None);
            session.drive_refresh(now + Duration::from_millis(370));
            let second = session
                .live
                .status_request
                .expect("status must continue after display expiry");
            assert_ne!(first, second);
            let reply = gated_status_reply(&mut session, second);
            assert!(session.apply_refresh(second, &reply));
            session.drive_refresh(now + Duration::from_millis(406));
            assert_eq!(
                session.live.status_request, None,
                "negotiated cadence was bypassed"
            );
            session.drive_refresh(now + Duration::from_millis(407));
            let third = session
                .live
                .status_request
                .expect("next cadence tick must poll once");
            assert_ne!(second, third);
            let reply = gated_status_reply(&mut session, third);
            assert!(session.apply_refresh(third, &reply));
            assert_eq!(session.live.status_request, None);
            assert_eq!(session.observed_status().unwrap().key, key);
            assert_eq!(session.displayed_key(), key);
            assert!(session.live.expired);
            assert!(!session.disconnected);
        });
        assert!(work.join("checkpoints").is_dir());
    }

    #[test]
    fn status_without_current_key_reports_unavailable_and_retains_valid_display() {
        let mut session = crate::session::test_support::connected_session();
        let key = session.displayed_key();
        session.mode = LocalMode::Live {
            command_run: "work".into(),
        };
        let mut status =
            SessionStatus::query_only(crate::session::test_support::key().session, None);
        status.mode = sc_view::response::SessionMode::Live;
        session.observe(status);
        assert!(
            session.status.contains("accepted state unavailable"),
            "{}",
            session.status
        );
        assert_eq!(session.displayed_key(), key);
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
        assert!(session.inspection_available());
    }
    fn completed_candidate() -> Candidate {
        let key = crate::session::test_support::key();
        let layers = VisibleLayers::default();
        let tile = crate::session::test_support::reply([13, 29, 23, 34], false);
        Candidate {
            lease: Lease {
                lease: sc_view::LeaseId(1),
                key,
                idle_ms: 60000,
            },
            token: DisplayRequest {
                connection: 1,
                lease: sc_view::LeaseId(1),
                generation: 1,
                key,
            },
            die: None,
            bounds_done: true,
            bounds_request: None,
            tile: LatestRequest::default(),
            requested: Some(domain()),
            requested_layers: layers,
            scene: Some(Scene::from_tile(key, tile.clone()).unwrap()),
            proof: Some((RequestId(1), ViewReply::Tile(tile))),
            stable: None,
            retry: Instant::now(),
        }
    }
    fn expected_candidate_layers_without_instances() -> &'static [LayerKind] {
        &[
            LayerKind::Die,
            LayerKind::Core,
            LayerKind::Rows,
            LayerKind::Pins,
            LayerKind::Blockages,
            LayerKind::Labels,
            LayerKind::Routes,
            LayerKind::Vias,
            LayerKind::PowerPins,
            LayerKind::CellObstructions,
        ]
    }
    #[test]
    fn candidate_busy_refusal_preserves_new_intent_and_retry_uses_latest_filter() {
        let mut session = crate::session::test_support::connected_session();
        session.wanted = Some(domain());
        session.live.candidate = Some(completed_candidate());
        session.visibility.set(LayerKind::Instances, false);
        session.refresh_visible_layers();
        let layers = session.visible_layers;
        let candidate = session.live.candidate.as_mut().unwrap();
        let query = candidate
            .next_tile_query(domain(), layers, &session.limits)
            .unwrap();
        assert_eq!(query.rect, domain());
        assert_eq!(query.lease, candidate.lease.lease);
        assert_eq!(query.key, candidate.token.key);
        assert_eq!(
            query.layers.as_slice(),
            expected_candidate_layers_without_instances()
        );
        let error = candidate
            .record_tile_submission(
                Err(sc_view::error::ViewError::new(
                    ErrorKind::Busy,
                    "candidate queue busy",
                )),
                query.rect,
                layers,
            )
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Busy);
        assert_eq!(error.message, "candidate queue busy");
        assert_eq!(candidate.requested, None);
        assert_eq!(candidate.requested_layers, VisibleLayers::default());
        assert_eq!(candidate.tile.0, None);
        assert!(candidate.scene.is_none());
        assert!(candidate.proof.is_none());
        assert_eq!(
            candidate
                .next_tile_query(domain(), layers, &session.limits)
                .unwrap(),
            query
        );
        // Reverse before admission. The old submitted filter must still need fresh data.
        session.visibility.set(LayerKind::Instances, true);
        session.refresh_visible_layers();
        let layers = session.visible_layers;
        let candidate = session.live.candidate.as_mut().unwrap();
        let retry = candidate
            .next_tile_query(domain(), layers, &session.limits)
            .unwrap();
        assert_eq!(
            retry.layers,
            vec![
                LayerKind::Die,
                LayerKind::Core,
                LayerKind::Rows,
                LayerKind::Instances,
                LayerKind::Pins,
                LayerKind::Blockages,
                LayerKind::Labels,
                LayerKind::Routes,
                LayerKind::Vias,
                LayerKind::PowerPins,
                LayerKind::CellObstructions
            ]
        );
        candidate
            .record_tile_submission(Ok(RequestId(9)), retry.rect, layers)
            .unwrap();
        assert_eq!(candidate.tile.0, Some(RequestId(9)));
        assert_eq!(candidate.requested, Some(domain()));
        assert_eq!(candidate.requested_layers, layers);
        assert!(
            candidate
                .next_tile_query(domain(), layers, &session.limits)
                .is_none()
        );
        assert!(!candidate.complete(domain(), layers, Some(candidate.token.key), true, false));
        assert!(!session.apply_refresh(
            RequestId(8),
            &ViewReply::Tile(crate::session::test_support::reply([30, 30, 40, 40], false))
        ));
        for layer in LAYERS {
            session.visibility.set(layer, false);
        }
        session.refresh_visible_layers();
        let candidate = session.live.candidate.as_ref().unwrap();
        assert_eq!(candidate.tile.0, None);
        assert_eq!(
            candidate
                .next_tile_query(domain(), session.visible_layers, &session.limits)
                .unwrap()
                .layers,
            []
        );
    }
    #[test]
    fn candidate_needs_complete_die_scene_current_viewport_and_observed_intent() {
        let key = crate::session::test_support::key();
        let layers = VisibleLayers::default();
        let mut candidate = completed_candidate();
        candidate.bounds_done = false;
        assert!(
            !candidate.complete(domain(), layers, Some(key), true, false),
            "scene promoted before full-domain die/absence completed"
        );
        candidate.bounds_done = true;
        assert!(candidate.complete(domain(), layers, Some(key), true, false));
        assert_eq!(
            candidate.scene.as_ref().unwrap().records()[0].coordinates,
            [13, 29, 23, 34]
        );
        let different = sc_view::ViewKey {
            design: 2,
            epoch: 0,
            ..key
        };
        assert!(!candidate.complete(domain(), layers, Some(different), true, false));
        assert!(!candidate.complete(domain(), layers, Some(key), false, false));
        assert!(!candidate.complete(domain(), layers, Some(key), true, true));
        assert!(!candidate.complete(
            wire_rect(rect([0, 0, 10, 10])),
            layers,
            Some(key),
            true,
            false
        ));
        let mut visibility = sc_render::SceneVisibility::default();
        visibility.set(LayerKind::Instances, false);
        assert!(
            !candidate.complete(
                domain(),
                VisibleLayers::from_visibility(&visibility),
                Some(key),
                true,
                false
            ),
            "completed candidate with an old filter was promotable"
        );
        let mut session = crate::session::test_support::connected_session();
        session.wanted = Some(domain());
        candidate.tile.replace(RequestId(8));
        session.live.candidate = Some(candidate);
        session.visibility = visibility;
        session.refresh_visible_layers();
        let candidate = session.live.candidate.as_ref().unwrap();
        assert_eq!(candidate.requested, None);
        assert_eq!(candidate.tile.0, None);
        assert!(candidate.scene.is_none());
        assert!(candidate.proof.is_none());
        assert_eq!(
            session.scene.as_ref().unwrap().records()[0].coordinates,
            [10, 10, 20, 20]
        );
        assert!(
            !session.apply_refresh(
                RequestId(8),
                &ViewReply::Tile(crate::session::test_support::reply([30, 30, 40, 40], false))
            ),
            "cancelled candidate reply retained a tracked response ID"
        );
        let candidate = session.live.candidate.as_mut().unwrap();
        candidate.scene = None;
        assert!(!candidate.complete(domain(), layers, Some(key), true, false));
    }
}
