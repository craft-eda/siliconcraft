//! Admitted connected console ownership, separate from displayed geometry.
pub(crate) mod worker;
use sc_view::{
    RequestId, SessionId, ViewKey,
    cache::ReplyHandle,
    client::{CallerBuffer, CallerCredit, Client, ClientError, ViewReply},
    error::{ErrorKind, ViewError},
    request::{RegistryDescribe, RegistryList, Request},
    response::{RawCommandResponse, RegistryListResponse},
};
use std::{
    alloc::Layout,
    fmt::Write,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use worker::{Completion, ConsoleWorker, Identity, Intent, Job, Mailbox, Output, Stage};

const DETAILS_UNAVAILABLE: &str = "Console details unavailable (-32004). The input or result exceeds the available byte limit. This submission was refused.";
pub(crate) const HELP_NOTE: &str =
    "CLI-global options in this shared help do not configure the native session.";
const PARSER_FAILED: &str = "Console parser unavailable. Reopen the local session. Any already submitted command still awaits its server result.";
static INCARNATION: AtomicU64 = AtomicU64::new(1);

fn error(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}
fn busy() -> ViewError {
    error(ErrorKind::Busy, "a console operation is already active")
}
fn exhausted() -> ViewError {
    error(
        ErrorKind::ResourceExhausted,
        "console backing admission failed",
    )
}

// Pinned Rust b940084d7 alloc::sync::ArcInner<T>, repr(C, align(2)),
// allocated by Box::new -> Global. Requested layouts, not allocator/RSS sizes.
fn arc_layout<T>() -> Result<Layout, ViewError> {
    Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(Layout::new::<T>())
        .map(|(layout, _)| layout.pad_to_align())
        .map_err(|_| exhausted())
}
fn credit_layout(client: &Client, layout: Layout) -> Result<CallerCredit, ViewError> {
    client.reserve_foreground_resident_bytes(u64::try_from(layout.size()).map_err(|_| exhausted())?)
}

pub(crate) struct Text {
    buffer: CallerBuffer,
    len: usize,
    pub refused: bool,
    replacement: Option<Replacement>,
}
struct Replacement {
    start: usize,
    removed: usize,
    original_len: usize,
}
impl Text {
    fn new(buffer: CallerBuffer) -> Self {
        Self {
            buffer,
            len: 0,
            refused: false,
            replacement: None,
        }
    }
    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buffer.as_slice()[..self.len]).unwrap_or("")
    }
    fn set(&mut self, text: &str) -> bool {
        if text.len() > self.buffer.capacity() {
            return false;
        }
        self.buffer.as_mut_slice()[..text.len()].copy_from_slice(text.as_bytes());
        self.len = text.len();
        self.replacement = None;
        true
    }
    pub(crate) fn finish_edit(&mut self) {
        self.replacement = None;
    }
}
impl std::fmt::Write for Text {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        if value.len() > self.buffer.capacity() - self.len {
            return Err(std::fmt::Error);
        }
        self.buffer.as_mut_slice()[self.len..self.len + value.len()]
            .copy_from_slice(value.as_bytes());
        self.len += value.len();
        Ok(())
    }
}
fn byte_index(bytes: &[u8], len: usize, at: usize) -> usize {
    std::str::from_utf8(&bytes[..len])
        .unwrap_or("")
        .char_indices()
        .nth(at)
        .map_or(len, |(n, _)| n)
}
fn insert(bytes: &mut [u8], len: &mut usize, text: &str, at: usize) -> usize {
    if text.len() > bytes.len() - *len {
        return 0;
    }
    let at = byte_index(bytes, *len, at);
    bytes.copy_within(at..*len, at + text.len());
    bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
    *len += text.len();
    text.chars().count()
}
fn delete(bytes: &mut [u8], len: &mut usize, range: Range<usize>) {
    let start = byte_index(bytes, *len, range.start);
    let end = byte_index(bytes, *len, range.end).max(start);
    bytes.copy_within(end..*len, start);
    *len -= end - start;
}
impl egui::TextBuffer for Text {
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Self>()
    }
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        self.as_str()
    }
    fn insert_text(&mut self, text: &str, at: egui::text::CharIndex) -> usize {
        if let Some(replacement) = self.replacement.take()
            && text.len() > self.buffer.capacity() - self.len
            && byte_index(self.buffer.as_slice(), self.len, at.0) == replacement.start
        {
            self.buffer.as_mut_slice()[replacement.start..replacement.original_len]
                .rotate_right(replacement.removed);
            self.len = replacement.original_len;
            self.refused = true;
            // The deleted selection was logically reinserted. Report its extent
            // so TextEdit keeps the restored preedit inside its composition range.
            return std::str::from_utf8(
                &self.buffer.as_slice()[replacement.start..replacement.start + replacement.removed],
            )
            .unwrap_or("")
            .chars()
            .count();
        }
        let count = insert(self.buffer.as_mut_slice(), &mut self.len, text, at.0);
        self.refused = count == 0 && !text.is_empty();
        count
    }
    fn delete_char_range(&mut self, range: Range<egui::text::CharIndex>) {
        self.replacement = None;
        delete(
            self.buffer.as_mut_slice(),
            &mut self.len,
            range.start.0..range.end.0,
        );
        self.refused = false;
    }
    fn delete_selected(&mut self, range: &egui::text::CCursorRange) -> egui::text::CCursor {
        let [min, max] = range.sorted_cursors();
        let start = byte_index(self.buffer.as_slice(), self.len, min.index.0);
        let end = byte_index(self.buffer.as_slice(), self.len, max.index.0).max(start);
        let removed = end - start;
        self.replacement = (removed > 0).then_some(Replacement {
            start,
            removed,
            original_len: self.len,
        });
        // Keep the removed bytes inside the same admitted backing until the
        // paired insertion succeeds/refuses, or this native edit frame ends.
        self.buffer.as_mut_slice()[start..self.len].rotate_left(removed);
        self.len -= removed;
        self.refused = false;
        egui::text::CCursor {
            index: min.index,
            prefer_next_row: true,
        }
    }
    fn replace_with(&mut self, text: &str) {
        self.refused = !self.set(text);
    }
}

#[derive(Clone, Copy)]
struct Row {
    page: usize,
    row: usize,
}
struct Catalog {
    pages: Vec<ReplyHandle<RegistryListResponse>>,
    rows: Vec<Row>,
    pages_credit: Option<CallerCredit>,
    rows_credit: Option<CallerCredit>,
    owner_credit: Option<CallerCredit>,
    complete: bool,
}
fn validate_page<'a>(
    expected: SessionId,
    actual: SessionId,
    previous: Option<&str>,
    ids: impl Iterator<Item = &'a str>,
) -> Result<(), ViewError> {
    if expected != actual {
        return Err(error(
            ErrorKind::InvalidRequest,
            "console catalog session mismatch",
        ));
    }
    let mut last = previous;
    for id in ids {
        if id.is_empty() || last.is_some_and(|last| last >= id) {
            return Err(error(
                ErrorKind::InvalidRequest,
                "console catalog IDs are not unique and ascending",
            ));
        }
        last = Some(id);
    }
    Ok(())
}
fn reserve_vec<T>(client: &Client, count: usize) -> Result<(Vec<T>, CallerCredit), ViewError> {
    let credit = credit_layout(client, Layout::array::<T>(count).map_err(|_| exhausted())?)?;
    let mut values = Vec::new();
    values.try_reserve_exact(count).map_err(|_| exhausted())?;
    if values.capacity() != count {
        return Err(exhausted());
    }
    Ok((values, credit))
}
impl Catalog {
    fn new() -> Self {
        Self {
            pages: Vec::new(),
            rows: Vec::new(),
            pages_credit: None,
            rows_credit: None,
            owner_credit: None,
            complete: false,
        }
    }
    fn command(&self, index: usize) -> &sc_view::response::RegistryCommand {
        let row = self.rows[index];
        &self.pages[row.page].commands[row.row]
    }
    fn ids(&self) -> impl Iterator<Item = &str> + Clone {
        self.rows
            .iter()
            .map(|row| self.pages[row.page].commands[row.row].registry_id.as_str())
    }
    fn append(
        &mut self,
        client: &Client,
        session: SessionId,
        page: ReplyHandle<RegistryListResponse>,
    ) -> Result<(), ViewError> {
        validate_page(
            session,
            page.session,
            self.rows
                .last()
                .map(|_| self.command(self.rows.len() - 1).registry_id.as_str()),
            page.commands
                .iter()
                .map(|command| command.registry_id.as_str()),
        )?;
        if self.complete
            || page
                .next
                .as_ref()
                .is_some_and(|next| self.pages.iter().any(|old| old.next.as_ref() == Some(next)))
            || page.commands.is_empty() && page.next.is_some()
        {
            return Err(error(
                ErrorKind::InvalidRequest,
                "console catalog cursor made no progress",
            ));
        }
        let count = self
            .rows
            .len()
            .checked_add(page.commands.len())
            .ok_or_else(exhausted)?;
        let (mut rows, rows_credit) = reserve_vec(client, count)?;
        let (mut pages, pages_credit) = reserve_vec(client, self.pages.len() + 1)?;
        rows.extend_from_slice(&self.rows);
        rows.extend((0..page.commands.len()).map(|row| Row {
            page: self.pages.len(),
            row,
        }));
        pages.append(&mut self.pages);
        self.complete = page.next.is_none();
        pages.push(page);
        self.rows = rows;
        self.pages = pages;
        self.rows_credit = Some(rows_credit);
        self.pages_credit = Some(pages_credit);
        Ok(())
    }
}

pub(crate) enum Presentation {
    Fixed(&'static str),
    Text(Text),
    Error(ClientError, Option<(Identity, RequestId)>),
    LocalError {
        kind: ErrorKind,
        session: Option<SessionId>,
        key: Option<ViewKey>,
        retry: Option<sc_view::error::Retry>,
        identity: Option<Identity>,
        request: Option<RequestId>,
    },
    Terminal {
        metrics: crate::metrics::State,
        result: ReplyHandle<RawCommandResponse>,
        identity: Identity,
        request: RequestId,
    },
}
#[expect(
    clippy::large_enum_variant,
    reason = "the Session owns one inline Console without another allocation"
)]
pub(crate) enum Attachment {
    Initializing,
    Finishing,
    Unavailable,
    Ready(Console),
}
type EditorUndoer = egui::util::undoer::Undoer<(egui::text::CCursorRange, String)>;
struct EditorRetention {
    context: Option<(egui::Context, egui::Id)>,
    _credit: CallerCredit,
}
impl EditorRetention {
    fn bytes(capacity: usize) -> Result<u64, ViewError> {
        // Pinned egui 6d518fc: one preedit String <= editor capacity, and
        // three independently bounded surrounding-text slots (baseline and
        // compressed first_before/last_after receipts), each <= 4000 bytes.
        // Clear undo snapshots after paint. Keep active IME composition intact.
        let text = capacity
            .checked_add(3 * egui::output::MAX_IME_SURROUNDING_TEXT_BYTES)
            .ok_or_else(exhausted)?;
        let bytes = text
            .checked_add(Layout::new::<egui::text_edit::TextEditState>().size())
            .and_then(|bytes| {
                bytes.checked_add(
                    arc_layout::<egui::mutex::Mutex<EditorUndoer>>()
                        .ok()?
                        .size(),
                )
            })
            .ok_or_else(exhausted)?;
        u64::try_from(bytes).map_err(|_| exhausted())
    }
    fn clear(&mut self) {
        if let Some((context, id)) = self.context.take() {
            context.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(id));
        }
    }
}
impl Drop for EditorRetention {
    fn drop(&mut self) {
        self.clear();
    }
}
pub(crate) struct Console {
    pub editor: Text,
    pub presentation: Presentation,
    pub last_identity: Option<Identity>,
    editor_retention: EditorRetention,
    mailbox: Arc<Mailbox>,
    wake: std::thread::Thread,
    catalog: Option<Arc<Catalog>>,
    building: Option<Catalog>,
    discovery: Option<RequestId>,
    description: Option<(RequestId, Identity, usize, Intent)>,
    catalog_reply: Option<Result<ViewReply, ClientError>>,
    description_reply: Option<(Identity, usize, Intent, Result<ViewReply, ClientError>)>,
    terminal: Option<(RequestId, Identity)>,
    active: Option<Identity>,
    operation_request: Option<RequestId>,
    incarnation: u64,
    sequence: u64,
    session: SessionId,
    capacity: usize,
    ended: bool,
    failed: bool,
    catalog_failed: bool,
}
/// Fixed, already charged owners for an opening session. No parser is started
/// until the preceding session's parser has retired.
pub(crate) struct PreparedConsole {
    editor: Text,
    editor_retention: EditorRetention,
    mailbox: Arc<Mailbox>,
    incarnation: u64,
    session: SessionId,
    capacity: usize,
}
impl PreparedConsole {
    pub(crate) fn start(
        self,
        workers: &crate::SessionWorkers,
    ) -> Result<Console, (Self, ViewError)> {
        let worker =
            match workers.start_console(|| ConsoleWorker::start_prepared(self.mailbox.clone())) {
                Ok(worker) => worker,
                Err(error) => return Err((self, error)),
            };
        Ok(Console {
            editor: self.editor,
            presentation: Presentation::Fixed("Discovering registry commands…"),
            last_identity: None,
            editor_retention: self.editor_retention,
            mailbox: self.mailbox,
            wake: worker.wake.clone(),
            catalog: None,
            building: Some(Catalog::new()),
            discovery: None,
            description: None,
            catalog_reply: None,
            description_reply: None,
            terminal: None,
            active: None,
            operation_request: None,
            incarnation: self.incarnation,
            sequence: 0,
            session: self.session,
            capacity: self.capacity,
            ended: false,
            failed: false,
            catalog_failed: false,
        })
    }
}
impl Console {
    pub(crate) fn prepare(
        client: &Client,
        session: SessionId,
    ) -> Result<PreparedConsole, ViewError> {
        let incarnation = INCARNATION
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| exhausted())?;
        let limits = client.negotiated_limits()?;
        let capacity =
            usize::try_from(limits.json_bytes.min(limits.frame_bytes)).map_err(|_| exhausted())?;
        let editor = Text::new(client.reserve_caller_buffer(capacity)?);
        let editor_retention = EditorRetention {
            context: None,
            _credit: client.reserve_caller_bytes(EditorRetention::bytes(capacity)?)?,
        };
        let mailbox = ConsoleWorker::prepare(client)?;
        Ok(PreparedConsole {
            editor,
            editor_retention,
            mailbox,
            incarnation,
            session,
            capacity,
        })
    }
    pub(crate) fn start(
        client: &Client,
        session: SessionId,
        workers: &crate::SessionWorkers,
    ) -> Result<Self, ViewError> {
        let incarnation = INCARNATION
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| exhausted())?;
        let capacity = usize::try_from(
            client
                .negotiated_limits()?
                .json_bytes
                .min(client.negotiated_limits()?.frame_bytes),
        )
        .map_err(|_| exhausted())?;
        // start_console rechecks the shared retiring-thread role before this closure.
        let mut editor = None;
        let mut mailbox = None;
        let mut editor_retention = None;
        let worker = workers.start_console(|| {
            editor = Some(Text::new(client.reserve_caller_buffer(capacity)?));
            editor_retention = Some(EditorRetention {
                context: None,
                _credit: client.reserve_caller_bytes(EditorRetention::bytes(capacity)?)?,
            });
            let (started, shared) = ConsoleWorker::start(client)?;
            mailbox = Some(shared);
            Ok(started)
        })?;
        Ok(Self {
            editor: editor.ok_or_else(exhausted)?,
            presentation: Presentation::Fixed("Discovering registry commands…"),
            last_identity: None,
            editor_retention: editor_retention.ok_or_else(exhausted)?,
            mailbox: mailbox.ok_or_else(exhausted)?,
            wake: worker.wake.clone(),
            catalog: None,
            building: Some(Catalog::new()),
            discovery: None,
            description: None,
            catalog_reply: None,
            description_reply: None,
            terminal: None,
            active: None,
            operation_request: None,
            incarnation,
            sequence: 0,
            session,
            capacity,
            ended: false,
            failed: false,
            catalog_failed: false,
        })
    }
    pub(crate) fn available(&self) -> bool {
        self.catalog.is_some() && !self.ended && !self.failed
    }
    pub(crate) fn occupied(&self) -> bool {
        self.active.is_some() || self.terminal.is_some()
    }
    pub(crate) fn parser_failed(&self) -> bool {
        self.failed
    }
    pub(crate) fn editor_state_id(&mut self, context: &egui::Context) -> egui::Id {
        let id = egui::Id::unique(("connected-console-editor", self.incarnation));
        self.editor_retention.context = Some((context.clone(), id));
        id
    }
    pub(crate) fn submit_line(
        &mut self,
        client: &Client,
        expected: ViewKey,
    ) -> Result<(), ViewError> {
        if self.editor.as_str().trim().is_empty() {
            return Ok(());
        }
        if self.occupied() {
            return Err(busy());
        }
        if !self.available() {
            return Err(error(
                ErrorKind::Unavailable,
                "console catalog or connection unavailable",
            ));
        }
        let mut slot = self.mailbox.stage.try_lock().map_err(|_| busy())?;
        if !matches!(*slot, Stage::Idle) {
            return Err(busy());
        }
        let replacement = Text::new(client.reserve_command_buffer(self.capacity)?);
        let completion = client.reserve_command_buffer(self.capacity)?;
        let sequence = self.sequence.checked_add(1).ok_or_else(exhausted)?;
        let identity = Identity {
            incarnation: self.incarnation,
            operation: sequence,
            expected,
        };
        let input = std::mem::replace(&mut self.editor, replacement);
        self.sequence = sequence;
        self.active = Some(identity);
        self.operation_request = None;
        self.last_identity = Some(identity);
        self.mailbox.current.store(sequence, Ordering::Release);
        *slot = Stage::Classify(Job {
            identity,
            input,
            completion,
            catalog: self.catalog.as_ref().ok_or_else(exhausted)?.clone(),
        });
        drop(slot);
        self.wake.unpark();
        Ok(())
    }
    pub(crate) fn show_error(&mut self, buffer: Option<CallerBuffer>, error: &ViewError) {
        // Copy only fixed metadata. Consuming preparation/enqueue failures have
        // already released their backing; never reacquire another completion.
        let fallback = Presentation::LocalError {
            kind: error.kind,
            session: error.session,
            key: error.key,
            retry: error.retry.clone(),
            identity: self.active,
            request: self.operation_request,
        };
        self.presentation = buffer.map_or(fallback, |buffer| {
            let mut text = Text::new(buffer);
            if write!(
                text,
                "Console local {:?} ({})\n{}\nsession: {:?}\nkey: {:?}\nretry: {:?}",
                error.kind,
                error.kind.code(),
                error.message,
                error.session,
                error.key,
                error.retry
            )
            .is_ok()
            {
                Presentation::Text(text)
            } else {
                Presentation::LocalError {
                    kind: error.kind,
                    session: error.session,
                    key: error.key,
                    retry: error.retry.clone(),
                    identity: self.active,
                    request: self.operation_request,
                }
            }
        });
    }
    pub(crate) fn owns_request(&self, request: RequestId) -> bool {
        self.discovery == Some(request)
            || self.description.is_some_and(|(id, ..)| id == request)
            || self.terminal.is_some_and(|(id, _)| id == request)
    }
    pub(crate) fn response(&mut self, request: RequestId, reply: Result<ViewReply, ClientError>) {
        if self.discovery == Some(request) {
            self.discovery = None;
            // Admission requires the Client, so the typed page waits inline in the
            // admitted mailbox until the immediately following bounded poll.
            self.catalog_reply = Some(reply);
            return;
        }
        if let Some((id, identity)) = self.terminal
            && id == request
        {
            self.terminal = None;
            self.presentation = match reply {
                Ok(ViewReply::Command(result)) => Presentation::Terminal {
                    metrics: crate::metrics::State::Pending,
                    result,
                    identity,
                    request,
                },
                Err(error) => Presentation::Error(error, Some((identity, request))),
                _ => Presentation::Fixed(
                    "Unexpected console command response; delivery outcome unavailable.",
                ),
            };
            self.active = None;
            return;
        }
        if let Some((id, identity, index, intent)) = self.description
            && id == request
        {
            self.description = None;
            if self.active != Some(identity) || !self.mailbox.live(identity) {
                return;
            }
            self.description_reply = Some((identity, index, intent, reply));
        }
    }
    pub(crate) fn disconnected(&mut self, error: ClientError) {
        self.presentation = Presentation::Error(error, self.active.zip(self.operation_request));
        self.connection_ended();
    }
    pub(crate) fn project_metrics(&mut self, client: &Client) {
        if let Presentation::Terminal {
            metrics, result, ..
        } = &mut self.presentation
        {
            metrics.project(client, result.raw_metrics());
        }
    }
    pub(crate) fn connection_ended(&mut self) {
        self.ended = true;
        self.invalidate();
        self.editor_retention.clear();
        self.mailbox.stop.store(true, Ordering::Release);
        self.wake.unpark();
    }
    pub(crate) fn invalidate(&mut self) {
        if self.terminal.is_none() {
            self.mailbox.current.store(0, Ordering::Release);
            self.wake.unpark();
        }
    }
    #[allow(
        clippy::too_many_lines,
        reason = "one bounded poll orders catalog admission, identity invalidation and sealed enqueue"
    )]
    pub(crate) fn poll(&mut self, client: &mut Client, displayed: Option<ViewKey>) {
        self.project_metrics(client);
        if self
            .active
            .is_some_and(|active| self.terminal.is_none() && displayed != Some(active.expected))
        {
            self.invalidate();
        }
        if !self.mailbox.current_matches(self.active)
            && let Some((request, ..)) = self.description.take()
        {
            client.cancel(request);
        }
        if let Some(reply) = self.catalog_reply.take() {
            match reply {
                Ok(ViewReply::RegistryList(page)) => {
                    let accepted = self
                        .building
                        .as_mut()
                        .ok_or_else(exhausted)
                        .and_then(|building| building.append(client, self.session, page));
                    if let Err(error) = accepted {
                        self.catalog_failure();
                        self.show_error(None, &error);
                    } else if self
                        .building
                        .as_ref()
                        .is_some_and(|catalog| catalog.complete)
                    {
                        match arc_layout::<Catalog>()
                            .and_then(|layout| credit_layout(client, layout))
                        {
                            Ok(credit) => {
                                let Some(mut catalog) = self.building.take() else {
                                    self.catalog_failure();
                                    return;
                                };
                                catalog.owner_credit = Some(credit);
                                self.catalog = Some(Arc::new(catalog));
                                self.presentation = Presentation::Fixed(
                                    "Enter a registry command, help or commands.",
                                );
                            }
                            Err(error) => {
                                self.catalog_failure();
                                self.show_error(None, &error);
                            }
                        }
                    }
                }
                Err(error) => {
                    self.catalog_failure();
                    self.presentation = Presentation::Error(error, None);
                }
                _ => {
                    self.catalog_failure();
                    self.presentation =
                        Presentation::Fixed("Console catalog unavailable: unexpected response.");
                }
            }
        }
        if !self.ended && !self.catalog_failed && self.catalog.is_none() && self.discovery.is_none()
        {
            let Ok(limits) = client.negotiated_limits() else {
                return;
            };
            let Ok(limit) = u32::try_from(limits.page_client_request) else {
                self.catalog_failure();
                return;
            };
            let cursor = self
                .building
                .as_ref()
                .and_then(|catalog| catalog.pages.last())
                .and_then(|page| page.next.clone());
            match client.submit(&Request::RegistryList(RegistryList {
                session: self.session,
                limit,
                cursor,
            })) {
                Ok(request) => self.discovery = Some(request),
                Err(error) if error.kind == ErrorKind::Busy => {}
                Err(error) => {
                    self.catalog_failure();
                    self.show_error(None, &error);
                }
            }
        }
        if self.mailbox.failed.load(Ordering::Acquire) {
            self.failed = true;
            if self.terminal.is_none() {
                self.active = None;
                if !matches!(
                    self.presentation,
                    Presentation::Terminal { .. } | Presentation::Error(..)
                ) {
                    self.presentation = Presentation::Fixed(PARSER_FAILED);
                }
            }
            return;
        }
        let mailbox = self.mailbox.clone();
        let Ok(mut slot) = mailbox.stage.try_lock() else {
            return;
        };
        if let Some((identity, index, intent, reply)) = self.description_reply.take()
            && mailbox.live(identity)
            && self.active == Some(identity)
            && let Stage::Waiting(job, selected, selected_intent) =
                std::mem::replace(&mut *slot, Stage::Idle)
            && job.identity == identity
            && index == selected
            && intent == selected_intent
        {
            *slot = match reply {
                Ok(ViewReply::RegistryDescription(description)) => {
                    Stage::Description(job, index, intent, description)
                }
                Err(error) => Stage::Done(Completion {
                    identity,
                    output: Output::Error(error),
                }),
                _ => Stage::Done(Completion {
                    identity,
                    output: Output::Fixed(
                        "Selected registry description unavailable; no command was submitted.",
                    ),
                }),
            };
        }
        match std::mem::replace(&mut *slot, Stage::Idle) {
            Stage::Selected(job, index, intent) if mailbox.live(job.identity) => {
                let identity = job.identity;
                let registry_id = job.catalog.command(index).registry_id.clone();
                match client.submit(&Request::RegistryDescribe(RegistryDescribe {
                    session: self.session,
                    registry_id,
                })) {
                    Ok(request) => {
                        self.description = Some((request, identity, index, intent));
                        self.operation_request = Some(request);
                        *slot = Stage::Waiting(job, index, intent);
                    }
                    Err(error) if error.kind == ErrorKind::Busy => {
                        *slot = Stage::Selected(job, index, intent);
                    }
                    Err(error) => {
                        let completion = job.completion;
                        drop(slot);
                        self.show_error(Some(completion), &error);
                        self.active = None;
                    }
                }
            }
            Stage::Description(job, index, intent, description) if mailbox.live(job.identity) => {
                let backing = if intent == Intent::Run {
                    match client.command_preparation(job.identity.expected, job.completion) {
                        Ok(preparation) => worker::Backing::Command(preparation),
                        Err(error) => {
                            drop(slot);
                            self.show_error(None, &error);
                            self.active = None;
                            return;
                        }
                    }
                } else {
                    worker::Backing::Text(job.completion)
                };
                *slot = Stage::Resolve(worker::Resolved {
                    identity: job.identity,
                    input: job.input,
                    catalog: job.catalog,
                    index,
                    intent,
                    description,
                    backing,
                });
                self.wake.unpark();
            }
            Stage::Done(Completion { identity, output }) => {
                if mailbox.live(identity) && self.active == Some(identity) {
                    match output {
                        Output::Text(text) => {
                            self.presentation = Presentation::Text(text);
                            self.active = None;
                        }
                        Output::Fixed(message) => {
                            self.presentation = Presentation::Fixed(message);
                            self.active = None;
                        }
                        Output::Error(error) => {
                            self.presentation = Presentation::Error(
                                error,
                                self.operation_request.map(|request| (identity, request)),
                            );
                            self.active = None;
                        }
                        Output::Prepared(prepared) if displayed == Some(identity.expected) => {
                            match client.submit_prepared_command(prepared) {
                                Ok(request) => {
                                    self.terminal = Some((request, identity));
                                    self.operation_request = Some(request);
                                    self.presentation = Presentation::Fixed(
                                        "Command submitted; awaiting the server result…",
                                    );
                                }
                                Err(error) => {
                                    drop(slot);
                                    self.show_error(None, &error);
                                    self.active = None;
                                }
                            }
                        }
                        Output::Prepared(_) => {
                            self.active = None;
                            self.presentation = Presentation::Fixed(
                                "Displayed identity changed. The prepared command was not submitted.",
                            );
                        }
                    }
                } else {
                    self.active = None;
                    self.presentation = Presentation::Fixed(
                        "Displayed identity changed or operation cancelled. No command was submitted.",
                    );
                }
            }
            Stage::Idle => {
                if self.terminal.is_none()
                    && self.active.is_some()
                    && !mailbox.current_matches(self.active)
                {
                    self.active = None;
                    self.presentation = Presentation::Fixed(
                        "Displayed identity changed or operation cancelled. No command was submitted.",
                    );
                }
            }
            stage => *slot = stage,
        }
    }
    fn catalog_failure(&mut self) {
        self.catalog_failed = true;
        self.building = None;
        self.catalog = None;
    }
}
impl Drop for Console {
    fn drop(&mut self) {
        self.connection_ended();
    }
}

#[cfg(test)]
pub(crate) mod tests;
