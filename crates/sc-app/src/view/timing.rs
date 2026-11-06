//! Admitted negative timing availability. This module never constructs a timer.

use super::{ViewCatalog, properties::ViewOutput};
use sc_kernel::Job;
use sc_view::{
    ObjectId, ObjectKind, Validate,
    error::{ErrorKind, ViewError},
    limits::Limits,
    response::QueryResult,
    timing::{Digest32, TimingLibrary, TimingQuery, TimingRequest, TimingUnavailable, TimingView},
};

fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}
fn check(job: &Job) -> Result<(), ViewError> {
    job.charge(1).map_err(|_| {
        if job.is_cancelled() {
            error(ErrorKind::Cancelled, "view query cancelled")
        } else {
            error(ErrorKind::ResourceExhausted, "view query work exhausted")
        }
    })
}

fn live(d: &sc_db::Design, object: Option<ObjectId>) -> Result<(), ViewError> {
    let Some(object) = object else { return Ok(()) };
    let raw = object.raw;
    match object.kind {
        ObjectKind::Pin if raw < d.pins.len() && *d.pins.alive.get(raw) => {
            let owner = d.pins.inst.get(raw).raw();
            if owner >= d.insts.len() || !*d.insts.alive.get(owner) {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "timing pin owner is invalid or deleted",
                ));
            }
            if !matches!(d.insts.master.get(owner), sc_db::MasterRef::LibCell(_)) {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "timing pin is not a leaf timing source",
                ));
            }
            Ok(())
        }
        ObjectKind::Port if raw < d.ports.len() && *d.ports.alive.get(raw) => {
            if Some(*d.ports.module.get(raw)) != d.top {
                return Err(error(
                    ErrorKind::InvalidParams,
                    "timing port is not a top port",
                ));
            }
            Ok(())
        }
        ObjectKind::Pin => Err(error(
            ErrorKind::InvalidParams,
            "timing pin is invalid or deleted",
        )),
        ObjectKind::Port => Err(error(
            ErrorKind::InvalidParams,
            "timing port is invalid or deleted",
        )),
        _ => Err(error(
            ErrorKind::InvalidParams,
            "timing filter kind must be pin or port",
        )),
    }
}
fn validate_analysis(
    d: &sc_db::Design,
    q: &TimingQuery,
    configuration: Option<Digest32>,
) -> Result<(), ViewError> {
    if let Some(analysis) = q.query.analysis() {
        if Some(analysis.configuration) != configuration {
            return Err(error(
                ErrorKind::InvalidParams,
                "analysis configuration does not match advertised configuration",
            ));
        }
        match &q.query {
            TimingRequest::Endpoints {
                endpoint, cursor, ..
            }
            | TimingRequest::Paths {
                endpoint, cursor, ..
            } => {
                live(d, *endpoint)?;
                if let TimingRequest::Paths { through, .. } = &q.query {
                    live(d, *through)?;
                }
                if cursor.is_some() {
                    return Err(error(
                        ErrorKind::InvalidParams,
                        "timing cursors are unavailable without bounded analysis",
                    ));
                }
            }
            TimingRequest::PathDetail { selector, .. } => {
                live(d, Some(selector.endpoint))?;
                live(d, selector.filter_endpoint)?;
                live(d, selector.through)?;
            }
            _ => (),
        }
    }
    Ok(())
}
fn configuration_for(view: &super::PublishedView, legacy: Option<Digest32>) -> Option<Digest32> {
    match view.metadata() {
        super::metadata::FrozenMetadataRef::NotCaptured => legacy,
        super::metadata::FrozenMetadataRef::Captured { configuration, .. } => {
            configuration.map(|config| config.digest)
        }
    }
}
pub(super) fn query(
    catalog: &ViewCatalog,
    q: &TimingQuery,
    configuration: Option<Digest32>,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<TimingView>>, ViewError> {
    q.validate(limits)?;
    check(job)?;
    let view = catalog.get(q.lease, q.key)?;
    let configuration = configuration_for(&view, configuration);
    let d = &view.snapshot().design;
    validate_analysis(d, q, configuration)?;
    let library = d.libs.as_ref();
    if library.is_some_and(|l| l.corner.len() as u64 > limits.string_bytes) {
        return Err(error(
            ErrorKind::ResourceExhausted,
            "timing corner exceeds string limit",
        ));
    }
    let (count, name_bytes) = library.map_or((0, 0), |l| (l.libs.len(), l.corner.len()));
    let bytes = count
        .checked_mul(std::mem::size_of::<Digest32>())
        .and_then(|n| n.checked_add(name_bytes))
        .and_then(|n| n.checked_add(std::mem::size_of::<ViewOutput<QueryResult<TimingView>>>()))
        .and_then(|n| n.checked_add(4 * std::mem::size_of::<TimingUnavailable>()))
        .ok_or_else(|| {
            error(
                ErrorKind::ResourceExhausted,
                "timing metadata size overflow",
            )
        })?;
    // Independent JSON admission still applies during encoding. Refuse metadata
    // that cannot fit even its digest strings before allocating its vector.
    if count
        .checked_mul(67)
        .and_then(|n| n.checked_add(name_bytes))
        .is_none_or(|n| n as u64 > limits.json_bytes)
    {
        return Err(error(
            ErrorKind::ResourceExhausted,
            "timing metadata exceeds JSON limit",
        ));
    }
    let credit = catalog.budget().reserve(bytes)?;
    let mut reasons = Vec::new();
    reasons.try_reserve_exact(4).map_err(|_| {
        error(
            ErrorKind::ResourceExhausted,
            "cannot allocate timing reasons",
        )
    })?;
    if d.constraints.cmds.is_empty() {
        reasons.push(TimingUnavailable::MissingConstraints);
    }
    if library.is_none() {
        reasons.push(TimingUnavailable::MissingLibrary);
    }
    if configuration.is_none() {
        reasons.push(TimingUnavailable::MissingConfiguration);
    }
    if reasons.is_empty() {
        reasons.push(TimingUnavailable::BoundedAnalysisUnsupported);
    }
    let library = if let Some(l) = library {
        let mut corner = String::new();
        corner.try_reserve_exact(name_bytes).map_err(|_| {
            error(
                ErrorKind::ResourceExhausted,
                "cannot allocate timing corner",
            )
        })?;
        corner.push_str(&l.corner);
        let mut bodies = Vec::new();
        bodies.try_reserve_exact(count).map_err(|_| {
            error(
                ErrorKind::ResourceExhausted,
                "cannot allocate library digests",
            )
        })?;
        for body in &l.libs {
            check(job)?;
            bodies.push(Digest32(body.digest));
        }
        Some(TimingLibrary { corner, bodies })
    } else {
        None
    };
    check(job)?;
    Ok(ViewOutput {
        data: QueryResult {
            key: q.key,
            data: TimingView {
                report: q.query.kind(),
                analysis: q.query.analysis(),
                configuration,
                scenario: 0,
                library,
                reasons,
            },
            truncated: false,
            next: None,
        },
        _credit: credit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{PublicationKind, PublishOutcome, SystemClock, ViewConfig};
    use std::{sync::Arc, time::Duration};
    #[test]
    fn leased_configuration_wins_and_only_legacy_views_use_the_external_digest() {
        let resolved = crate::view::timing_config::ResolvedTimingConfig::parse(br#"{"timing.grain":4,"timing.delay_calc":"estimate","timing.pd_degree":11,"timing.pd_alpha":0.45,"timing.net_model":"ceff","timing.ceff_iterations":8,"timing.wire":"none","timing.paths_per_endpoint":1,"timing.latch_iterations":16,"timing.exc_states":65536,"timing.check_full":false,"timing.gain_target":4.0,"timing.level_spare":0.125,"timing.overflow_rebuild":0.01,"timing.cone_limit":10000,"timing.preset_clear_arcs":false,"timing.clocks":"sdc","wire.signal_layer_range":[],"wire.clock_layer_range":[],"wire.signal_r_kohm_per_um":-1.0,"wire.signal_c_ff_per_um":-1.0,"wire.clock_r_kohm_per_um":-1.0,"wire.clock_c_ff_per_um":-1.0,"kernel.backend.sta":"cpu"}"#).unwrap();
        let digest = resolved.digest();
        let mut db = sc_db::Db::new();
        db.configure_view_accounting(100_000);
        let limits = Limits::default();
        let config = ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        };
        for metadata in [false, true] {
            let (catalog, mut publisher) = if metadata {
                ViewCatalog::new_with_metadata(
                    &limits,
                    config,
                    Arc::new(SystemClock::default()),
                    crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000)
                        .unwrap(),
                    Some(&resolved),
                )
                .unwrap()
            } else {
                ViewCatalog::new(&limits, config, Arc::new(SystemClock::default())).unwrap()
            };
            let session = sc_view::SessionId([4; 16]);
            let outcome = if metadata {
                publisher.try_publish_metadata(&db, session, 1, PublicationKind::Accepted)
            } else {
                publisher.try_publish(&db, session, 1, PublicationKind::Accepted)
            };
            assert_eq!(outcome, PublishOutcome::Queued);
            catalog.synchronize();
            let lease = catalog
                .acquire_latest(catalog.allocate_client().unwrap())
                .unwrap();
            let q = TimingQuery {
                lease: lease.id,
                key: lease.key,
                query: TimingRequest::Availability,
            };
            let out = query(
                &catalog,
                &q,
                Some(Digest32([9; 32])),
                &limits,
                &Job::new(None),
            )
            .unwrap();
            assert_eq!(
                out.data.data.configuration,
                Some(if metadata { digest } else { Digest32([9; 32]) })
            );
            assert!(
                !out.data
                    .data
                    .reasons
                    .contains(&TimingUnavailable::MissingConfiguration)
            );
            if metadata {
                let error = super::super::server::ReadOnlyServer::new(
                    Arc::new(catalog),
                    session,
                    limits.clone(),
                    super::super::server::ServerConfig {
                        poll_interval: Duration::from_millis(1),
                        cancel_requests: 1,
                    },
                )
                .err()
                .unwrap();
                assert_eq!(error.kind, ErrorKind::InvalidParams);
                assert!(
                    error.message.contains("configuration") && error.message.contains("frozen")
                );
            }
        }
        drop(resolved);
    }
    #[test]
    fn captured_absence_never_uses_legacy_external_configuration_digest() {
        let mut db = sc_db::Db::new();
        db.configure_view_accounting(100_000);
        let limits = Limits::default();
        let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
            &limits,
            ViewConfig {
                handoff_slots: 1,
                anchors: 2,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
            crate::view::metadata::FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(
            publisher.try_publish_metadata(
                &db,
                sc_view::SessionId([3; 16]),
                1,
                PublicationKind::Accepted
            ),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let lease = catalog
            .acquire_latest(catalog.allocate_client().unwrap())
            .unwrap();
        let query_value = TimingQuery {
            lease: lease.id,
            key: lease.key,
            query: TimingRequest::Availability,
        };
        let out = query(
            &catalog,
            &query_value,
            Some(Digest32([9; 32])),
            &limits,
            &Job::new(None),
        )
        .unwrap();
        assert!(
            out.data
                .data
                .reasons
                .contains(&TimingUnavailable::MissingConfiguration)
        );
        assert_eq!(out.data.data.configuration, None);
    }
    #[test]
    fn negative_availability_retains_credit_and_obeys_job_budget_and_cancel() {
        let mut db = sc_db::Db::new();
        db.configure_view_accounting(100_000);
        let limits = Limits::default();
        let (catalog, mut publisher) = ViewCatalog::new(
            &limits,
            ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
        )
        .unwrap();
        assert_eq!(
            publisher.try_publish(
                &db,
                sc_view::SessionId([2; 16]),
                1,
                PublicationKind::InputReset
            ),
            PublishOutcome::Queued
        );
        catalog.synchronize();
        let client = catalog.allocate_client().unwrap();
        let lease = catalog.acquire_latest(client).unwrap();
        let q = TimingQuery {
            lease: lease.id,
            key: lease.key,
            query: TimingRequest::Availability,
        };
        let before = catalog.budget().available_bytes();
        let out = query(&catalog, &q, None, &limits, &Job::new(None)).unwrap();
        assert_eq!(
            out.data.data.reasons,
            vec![
                TimingUnavailable::MissingConstraints,
                TimingUnavailable::MissingLibrary,
                TimingUnavailable::MissingConfiguration
            ]
        );
        assert!(catalog.budget().available_bytes() < before);
        drop(out);
        assert_eq!(catalog.budget().available_bytes(), before);
        let e = query(&catalog, &q, None, &limits, &Job::new(Some(0))).unwrap_err();
        assert_eq!(e.kind, ErrorKind::ResourceExhausted);
        assert_eq!(e.message, "view query work exhausted");
        let job = Job::new(None);
        job.cancel();
        let e = query(&catalog, &q, None, &limits, &job).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Cancelled);
        assert_eq!(e.message, "view query cancelled");
    }
}
