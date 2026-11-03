//! Output admission independent of the connection lock, including encoding owners.
use super::{Shared, ViewReservation, error, exhausted, lock};
use sc_view::{
    error::{ErrorKind, ViewError},
    limits::Limits,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct Counts {
    normal_bytes: usize,
    control_bytes: usize,
    normal_entries: usize,
    control_entries: usize,
    failed: bool,
}
pub(super) struct Budget {
    counts: Mutex<Counts>,
    normal_bytes: usize,
    control_bytes: usize,
    normal_entries: usize,
    control_entries: usize,
    failure_frame_bytes: usize,
    pub(super) closed: AtomicBool,
    _control_credit: ViewReservation,
    _failure_credit: ViewReservation,
}
pub(super) struct Claim {
    budget: Arc<Budget>,
    bytes: usize,
    control: bool,
    // Declared last: the backing buffer is destroyed before this entire claim,
    // and the normal global credit is retained through accounting release.
    _credit: Option<ViewReservation>,
}
/// Worst-case duplicated escaped message, identities, RPC fields and SCVW header.
fn failure_frame_bytes(limits: &Limits) -> Result<usize, ViewError> {
    let message = usize::try_from(limits.string_bytes)
        .map_err(|_| exhausted("control message bound exceeds platform"))?;
    message
        .checked_mul(12)
        .and_then(|n| n.checked_add(2048 + super::HEADER_BYTES))
        .ok_or_else(|| exhausted("control output size overflow"))
}
pub(super) fn failure_allowance(limits: &Limits) -> Result<(usize, usize), ViewError> {
    let entries = usize::try_from(limits.requests_per_client)
        .map_err(|_| exhausted("output entries exceed platform"))?
        .checked_add(1)
        .ok_or_else(|| exhausted("output entry count overflow"))?;
    let per = failure_frame_bytes(limits)?;
    let total = per
        .checked_mul(entries)
        .ok_or_else(|| exhausted("failure output size overflow"))?;
    Ok((per, total))
}
pub(crate) fn control_bytes(limits: &Limits, cancel_requests: usize) -> Result<usize, ViewError> {
    if cancel_requests == 0 {
        return Err(error(
            ErrorKind::InvalidParams,
            "cancel_requests must be positive",
        ));
    }
    let per = failure_frame_bytes(limits)?;
    let total = per
        .checked_mul(cancel_requests)
        .ok_or_else(|| exhausted("control output size overflow"))?;
    if total as u64 >= limits.output_bytes_per_client || total as u64 > limits.view_bytes {
        return Err(error(
            ErrorKind::InvalidParams,
            "cancel output allowance cannot fit within output_bytes_per_client and view_bytes",
        ));
    }
    Ok(total)
}
impl Budget {
    pub(super) fn new(s: &Shared) -> Result<Arc<Self>, ViewError> {
        let control = control_bytes(&s.limits, s.config.cancel_requests)?;
        let total = usize::try_from(s.limits.output_bytes_per_client)
            .map_err(|_| exhausted("output budget exceeds platform"))?;
        let entries = usize::try_from(s.limits.requests_per_client)
            .map_err(|_| exhausted("output entries exceed platform"))?
            .checked_add(1)
            .ok_or_else(|| exhausted("output entry count overflow"))?;
        let (failure_frame_bytes, failure_total) = failure_allowance(&s.limits)?;
        let credit = s.catalog.budget().reserve(control)?;
        let failure_credit = s.catalog.budget().reserve(failure_total)?;
        Ok(Arc::new(Self {
            counts: Mutex::new(Counts::default()),
            normal_bytes: total - control,
            control_bytes: control,
            normal_entries: entries,
            control_entries: s.config.cancel_requests,
            failure_frame_bytes,
            closed: AtomicBool::new(false),
            _control_credit: credit,
            _failure_credit: failure_credit,
        }))
    }
    pub(super) fn claim(
        self: &Arc<Self>,
        s: &Shared,
        bytes: usize,
        control: bool,
    ) -> Result<Claim, ViewError> {
        self.claim_inner(s, bytes, control, false)
    }
    pub(super) fn claim_failure(
        self: &Arc<Self>,
        s: &Shared,
        bytes: usize,
        control: bool,
    ) -> Result<Claim, ViewError> {
        self.claim_inner(s, bytes, control, true)
    }
    fn claim_inner(
        self: &Arc<Self>,
        s: &Shared,
        bytes: usize,
        control: bool,
        failure: bool,
    ) -> Result<Claim, ViewError> {
        let mut counts = lock(&self.counts);
        if self.closed.load(Ordering::Acquire) {
            return Err(error(ErrorKind::Unavailable, "connection is closed"));
        }
        if counts.failed {
            return Err(error(
                ErrorKind::Internal,
                "output accounting invariant failed",
            ));
        }
        let (used, entries, limit, max_entries) = if control {
            (
                counts.control_bytes,
                counts.control_entries,
                self.control_bytes,
                self.control_entries,
            )
        } else {
            (
                counts.normal_bytes,
                counts.normal_entries,
                self.normal_bytes,
                self.normal_entries,
            )
        };
        let next = used
            .checked_add(bytes)
            .filter(|n| *n <= limit)
            .ok_or_else(|| exhausted("per-client output byte limit reached"))?;
        let next_entries = entries
            .checked_add(1)
            .filter(|n| *n <= max_entries)
            .ok_or_else(|| exhausted("output entry limit reached"))?;
        let credit = if control {
            None
        } else if failure {
            if bytes > self.failure_frame_bytes {
                return Err(exhausted("failure output exceeds prepaid bound"));
            }
            None
        } else {
            Some(s.catalog.budget().reserve(bytes)?)
        };
        if control {
            counts.control_bytes = next;
            counts.control_entries = next_entries;
        } else {
            counts.normal_bytes = next;
            counts.normal_entries = next_entries;
        }
        Ok(Claim {
            budget: Arc::clone(self),
            bytes,
            control,
            _credit: credit,
        })
    }
    #[cfg(test)]
    pub(super) fn retained(&self) -> usize {
        let counts = lock(&self.counts);
        counts.normal_bytes + counts.control_bytes
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        let mut counts = lock(&self.budget.counts);
        let (bytes, entries) = if self.control {
            (counts.control_bytes, counts.control_entries)
        } else {
            (counts.normal_bytes, counts.normal_entries)
        };
        if let Some((bytes, entries)) = bytes.checked_sub(self.bytes).zip(entries.checked_sub(1)) {
            if self.control {
                counts.control_bytes = bytes;
                counts.control_entries = entries;
            } else {
                counts.normal_bytes = bytes;
                counts.normal_entries = entries;
            }
        } else {
            counts.failed = true;
        }
    }
}
