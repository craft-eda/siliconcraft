//! Bounded borrowed socket waits. The scheduler retains the only wait-buffer pair.
use super::{Client, Shared, State, capacity, error, exhausted, vector};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use sc_view::error::{ErrorKind, ViewError};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    sync::atomic::Ordering,
    sync::{Arc, TryLockError},
    time::Duration,
};

pub(super) struct Wake {
    pub(super) reader: UnixStream,
    pub(super) writer: UnixStream,
}
impl Wake {
    pub(super) fn new() -> Result<Self, ViewError> {
        let (reader, writer) = UnixStream::pair()
            .map_err(|_| error(ErrorKind::Unavailable, "cannot create view wake channel"))?;
        reader
            .set_nonblocking(true)
            .and_then(|()| writer.set_nonblocking(true))
            .map_err(|_| error(ErrorKind::Unavailable, "cannot configure view wake channel"))?;
        Ok(Self { reader, writer })
    }
    pub(super) fn notify(&self) -> Result<(), ()> {
        write_once(|| (&self.writer).write(&[1]))
    }
    fn drain(&self) -> Result<(), ()> {
        let mut bytes = [0; 8192];
        read_once(|| (&self.reader).read(&mut bytes))
    }
}
pub(super) fn write_once(operation: impl FnOnce() -> io::Result<usize>) -> Result<(), ()> {
    match operation() {
        Ok(1) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(())
        }
        _ => Err(()),
    }
}
pub(super) fn read_once(operation: impl FnOnce() -> io::Result<usize>) -> Result<(), ()> {
    match operation() {
        Ok(n) if n > 0 => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(())
        }
        _ => Err(()),
    }
}
pub(super) struct SnapshotEntry {
    pub(super) client: Arc<Client>,
    pub(super) interests: PollFlags,
}
pub(super) fn scratch_bytes(connections: usize) -> Result<usize, ViewError> {
    let count = connections
        .checked_add(1)
        .ok_or_else(|| exhausted("view wait descriptor count overflow"))?;
    let entries = sc_db::accounting::fresh_vec_layout::<SnapshotEntry>(connections)
        .map_err(|_| exhausted("view wait snapshot layout unavailable"))?;
    let descriptors = sc_db::accounting::fresh_vec_layout::<PollFd<'static>>(count)
        .map_err(|_| exhausted("view wait descriptor layout unavailable"))?;
    entries
        .size()
        .checked_add(descriptors.size())
        .ok_or_else(|| exhausted("view wait layout overflow"))
}
pub(super) fn validate_interval(interval: Duration) -> Result<(), ViewError> {
    Timespec::try_from(interval).map(|_| ()).map_err(|_| {
        error(
            ErrorKind::InvalidParams,
            "view poll interval exceeds platform",
        )
    })
}
fn storage<T>(count: usize) -> Result<Vec<T>, ()> {
    let values = vector(count).map_err(|_| ())?;
    if values.capacity() != count {
        return Err(());
    }
    Ok(values)
}
pub(super) fn snapshot(s: &Shared, state: &State) -> Result<Vec<SnapshotEntry>, ()> {
    snapshot_with(s, state, || ())
}
pub(super) fn snapshot_with(
    s: &Shared,
    state: &State,
    after_cut: impl FnOnce(),
) -> Result<Vec<SnapshotEntry>, ()> {
    s.wake.drain()?;
    let mut entries = storage(capacity(s.limits.connections).map_err(|_| ())?)?;
    for client in &state.clients {
        let c = match client.state.try_lock() {
            Ok(c) => c,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => continue,
        };
        if entries.len() == entries.capacity() {
            return Err(());
        }
        let interests = if c.closed {
            PollFlags::empty()
        } else {
            PollFlags::IN
                | if c.output.is_empty() {
                    PollFlags::empty()
                } else {
                    PollFlags::OUT
                }
        };
        entries.push(SnapshotEntry {
            client: Arc::clone(client),
            interests,
        });
    }
    after_cut();
    Ok(entries)
}
pub(super) fn wait(s: &Shared, entries: &[SnapshotEntry]) -> Result<PollFlags, ()> {
    wait_with(s, entries, |fds, timeout| poll(fds, Some(timeout)))
}
pub(super) fn wait_with(
    s: &Shared,
    entries: &[SnapshotEntry],
    operation: impl FnOnce(&mut [PollFd<'_>], &Timespec) -> rustix::io::Result<usize>,
) -> Result<PollFlags, ()> {
    if s.closed.load(Ordering::Acquire)
        || s.readiness_failed.load(Ordering::Acquire)
        || entries.iter().any(|entry| entry.interests.is_empty())
    {
        return Ok(PollFlags::empty());
    }
    let connections = capacity(s.limits.connections).map_err(|_| ())?;
    if entries.len() > connections {
        return Err(());
    }
    let count = connections.checked_add(1).ok_or(())?;
    let mut fds = storage(count)?;
    fds.push(PollFd::new(&s.wake.reader, PollFlags::IN));
    for entry in entries {
        fds.push(PollFd::new(&entry.client.socket, entry.interests));
    }
    let timeout = Timespec::try_from(s.config.poll_interval).map_err(|_| ())?;
    let result = operation(&mut fds, &timeout);
    polled(&fds, result)
}
pub(super) fn polled(
    fds: &[PollFd<'_>],
    result: rustix::io::Result<usize>,
) -> Result<PollFlags, ()> {
    match result {
        Ok(_) => (),
        Err(rustix::io::Errno::INTR) => return Ok(PollFlags::empty()),
        Err(_) => return Err(()),
    }
    if fds
        .iter()
        .enumerate()
        .any(|(index, fd)| bad_events(fd.revents(), index == 0))
    {
        return Err(());
    }
    Ok(fds
        .iter()
        .fold(PollFlags::empty(), |events, fd| events | fd.revents()))
}
pub(super) fn bad_events(events: PollFlags, wake: bool) -> bool {
    events.contains(PollFlags::NVAL) || (wake && events.intersects(PollFlags::HUP | PollFlags::ERR))
}
