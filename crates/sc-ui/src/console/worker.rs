//! One parked parser. Only raw admitted owners and fixed metadata cross its slot.
use super::{Catalog, DETAILS_UNAVAILABLE, Text, arc_layout, credit_layout, error};
use sc_api::command_line::{self, CommandDescriptor, Line, PreparedLine};
use sc_view::{
    ViewKey,
    cache::ReplyHandle,
    client::{
        CallerBuffer, CallerCredit, Client, ClientError, CommandPreparation, PreparedCommand,
        WakeNotifier,
    },
    error::{ErrorKind, ViewError},
    request::CommandRequest,
    response::RawRegistryDescription,
};
use serde::Deserialize;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pub incarnation: u64,
    pub operation: u64,
    pub expected: ViewKey,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Run,
    Help,
}
pub(super) struct Job {
    pub identity: Identity,
    pub input: Text,
    pub completion: CallerBuffer,
    pub catalog: Arc<Catalog>,
}
#[expect(
    clippy::large_enum_variant,
    reason = "move-only preparation remains inline in the admitted fixed mailbox"
)]
pub(super) enum Backing {
    Text(CallerBuffer),
    Command(CommandPreparation),
}
impl Backing {
    fn into_buffer(self) -> CallerBuffer {
        match self {
            Self::Text(buffer) => buffer,
            Self::Command(preparation) => preparation.into_buffer(),
        }
    }
}
pub(super) struct Resolved {
    pub identity: Identity,
    pub input: Text,
    pub catalog: Arc<Catalog>,
    pub index: usize,
    pub intent: Intent,
    pub description: ReplyHandle<RawRegistryDescription>,
    pub backing: Backing,
}
#[expect(
    clippy::large_enum_variant,
    reason = "sealed output remains inline without another heap owner"
)]
pub(super) enum Output {
    Text(Text),
    Fixed(&'static str),
    Error(ClientError),
    Prepared(PreparedCommand),
}
pub(super) struct Completion {
    pub identity: Identity,
    pub output: Output,
}
pub(super) enum Stage {
    Idle,
    Classify(Job),
    Working,
    Selected(Job, usize, Intent),
    Waiting(Job, usize, Intent),
    Description(Job, usize, Intent, ReplyHandle<RawRegistryDescription>),
    Resolve(Resolved),
    Done(Completion),
}
pub(super) struct Mailbox {
    pub stage: Mutex<Stage>,
    pub stop: Arc<AtomicBool>,
    pub current: AtomicU64,
    pub failed: AtomicBool,
    notifier: Option<WakeNotifier>,
    _owner: CallerCredit,
    _stop: Arc<CallerCredit>,
    #[cfg(test)]
    pub gate: Mutex<Option<Arc<super::tests::Gate>>>,
}
impl Mailbox {
    pub fn live(&self, identity: Identity) -> bool {
        !self.stop.load(Ordering::Acquire)
            && self.current.load(Ordering::Acquire) == identity.operation
    }
    pub fn current_matches(&self, identity: Option<Identity>) -> bool {
        identity.is_some_and(|identity| self.live(identity))
    }
    fn notify(&self) {
        if let Some(notifier) = &self.notifier {
            notifier();
        }
    }
}
pub(crate) struct ConsoleWorker {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) thread: Option<std::thread::JoinHandle<()>>,
    pub(crate) wake: std::thread::Thread,
    pub(crate) stop_credit: Option<Arc<CallerCredit>>,
}
impl ConsoleWorker {
    pub(super) fn prepare(client: &Client) -> Result<Arc<Mailbox>, ViewError> {
        let owner = credit_layout(client, arc_layout::<Mailbox>()?)?;
        let stop_credit = client.reserve_caller_bytes(
            u64::try_from(
                arc_layout::<AtomicBool>()?.size() + arc_layout::<CallerCredit>()?.size(),
            )
            .map_err(|_| super::exhausted())?,
        )?;
        let stop_credit = Arc::new(stop_credit);
        let stop = Arc::new(AtomicBool::new(false));
        let mailbox = Arc::new(Mailbox {
            stage: Mutex::new(Stage::Idle),
            stop: stop.clone(),
            current: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            notifier: client.wake_notifier(),
            _owner: owner,
            _stop: stop_credit.clone(),
            #[cfg(test)]
            gate: Mutex::new(None),
        });
        Ok(mailbox)
    }
    pub(super) fn start_prepared(mailbox: Arc<Mailbox>) -> Result<Self, ViewError> {
        let worker = mailbox.clone();
        let thread = std::thread::Builder::new()
            .name("sc-console".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&worker)));
                if result.is_err() {
                    // Drop the actual panic payload here; never format or publish it.
                    drop(result);
                    worker.failed.store(true, Ordering::Release);
                    let mut slot = worker
                        .stage
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *slot = Stage::Idle;
                }
                // This prompts a retirement check. The owner must still observe
                // JoinHandle::is_finished before admitting another parser.
                worker.notify();
            })
            .map_err(|_| {
                error(
                    ErrorKind::Unavailable,
                    "console parser thread could not start",
                )
            })?;
        let wake = thread.thread().clone();
        Ok(Self {
            stop: mailbox.stop.clone(),
            thread: Some(thread),
            wake,
            stop_credit: Some(mailbox._stop.clone()),
        })
    }
    pub(super) fn start(client: &Client) -> Result<(Self, Arc<Mailbox>), ViewError> {
        let mailbox = Self::prepare(client)?;
        let worker = Self::start_prepared(mailbox.clone())?;
        Ok((worker, mailbox))
    }
}
fn run(mailbox: &Mailbox) {
    loop {
        let work = {
            let mut slot = mailbox
                .stage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if mailbox.stop.load(Ordering::Acquire) {
                *slot = Stage::Idle;
                return;
            }
            if matches!(&*slot, Stage::Selected(job, ..) | Stage::Waiting(job, ..) | Stage::Description(job, ..) if !mailbox.live(job.identity))
            {
                *slot = Stage::Idle;
            }
            if matches!(*slot, Stage::Classify(_) | Stage::Resolve(_)) {
                Some(std::mem::replace(&mut *slot, Stage::Working))
            } else {
                None
            }
        };
        let Some(work) = work else {
            std::thread::park();
            continue;
        };
        #[cfg(test)]
        if let Some(gate) = mailbox.gate.lock().unwrap().clone() {
            gate.enter();
        }
        let identity = match &work {
            Stage::Classify(job) => job.identity,
            Stage::Resolve(job) => job.identity,
            _ => unreachable!(),
        };
        let next = if mailbox.live(identity) {
            match work {
                Stage::Classify(job) => classify(mailbox, job),
                Stage::Resolve(job) => resolve(mailbox, job),
                _ => unreachable!(),
            }
        } else {
            Stage::Idle
        };
        let mut slot = mailbox
            .stage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = if mailbox.live(identity) {
            next
        } else {
            Stage::Idle
        };
        drop(slot);
        mailbox.notify();
    }
}
fn done(identity: Identity, output: Output) -> Stage {
    Stage::Done(Completion { identity, output })
}
fn text(buffer: CallerBuffer, message: &str) -> Output {
    let mut text = Text::new(buffer);
    if text.set(message) {
        Output::Text(text)
    } else {
        Output::Fixed(DETAILS_UNAVAILABLE)
    }
}
pub(super) fn selected(
    catalog: &Catalog,
    input: &str,
) -> Result<Selection, command_line::LineError> {
    if !catalog.complete {
        return Err(command_line::LineError(
            "console catalog is incomplete".into(),
        ));
    }
    match command_line::prepare_line(catalog.ids(), input)? {
        PreparedLine::Command { id, .. } => Ok(Selection::Command(
            catalog
                .ids()
                .position(|candidate| candidate == id)
                .ok_or_else(|| {
                    command_line::LineError("selected command is absent from the catalog".into())
                })?,
            Intent::Run,
        )),
        PreparedLine::Action(Line::Help(words)) if !words.is_empty() => {
            let topic = words.join(" ");
            match command_line::prepare_line(catalog.ids(), &topic)? {
                PreparedLine::Command { id, args } if args.is_empty() => Ok(Selection::Command(
                    catalog
                        .ids()
                        .position(|candidate| candidate == id)
                        .ok_or_else(|| {
                            command_line::LineError(
                                "selected command is absent from the catalog".into(),
                            )
                        })?,
                    Intent::Help,
                )),
                _ => Ok(Selection::Action(Line::Text(
                    "Help is available for registry commands. Use help or commands.".into(),
                ))),
            }
        }
        PreparedLine::Action(action) => Ok(Selection::Action(action)),
    }
}
pub(super) enum Selection {
    Command(usize, Intent),
    Action(Line),
}
fn classify(mailbox: &Mailbox, job: Job) -> Stage {
    let selection = selected(&job.catalog, job.input.as_str());
    if !mailbox.live(job.identity) {
        return Stage::Idle;
    }
    match selection {
        Ok(Selection::Command(index, intent)) => Stage::Selected(job, index, intent),
        result => {
            let output = match result {
                Err(error) => text(job.completion, &error.0),
                Ok(Selection::Action(Line::Commands(prefix))) => {
                    use std::fmt::Write;
                    let mut output = Text::new(job.completion);
                    let fits = job
                        .catalog
                        .rows
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| {
                            prefix.as_ref().is_none_or(|prefix| {
                                job.catalog.command(*index).registry_id.starts_with(prefix)
                            })
                        })
                        .try_for_each(|(index, _)| {
                            let command = job.catalog.command(index);
                            writeln!(output, "{}  {}", command.registry_id, command.summary)
                        })
                        .is_ok();
                    if fits {
                        Output::Text(output)
                    } else {
                        Output::Fixed(
                            "Command directory exceeds completion capacity (-32004); no partial list is shown.",
                        )
                    }
                }
                Ok(Selection::Action(action)) => text(
                    job.completion,
                    match action {
                        Line::Empty => "",
                        Line::Help(_) => {
                            "Run a discovered registry command by dotted or space-separated name.\nhelp [COMMAND]  Show schema-backed registry command help.\ncommands [PREFIX]  List discovered registry IDs and summaries."
                        }
                        Line::Knobs(_) => "knobs is unavailable in the connected Console.",
                        Line::Set { .. } => "set is unavailable in the connected Console.",
                        Line::Unset(_) => "unset is unavailable in the connected Console.",
                        Line::Log => "log is unavailable in the connected Console.",
                        Line::Undo => "undo is unavailable in the connected Console.",
                        Line::Redo => "redo is unavailable in the connected Console.",
                        Line::Save(_) => "save is unavailable in the connected Console.",
                        Line::Explain(_) => "explain is unavailable in the connected Console.",
                        Line::Quit => "quit and exit are unavailable in the connected Console.",
                        Line::Text(ref message) => message,
                        Line::Run { .. } | Line::Commands(_) => unreachable!(),
                    },
                ),
                Ok(Selection::Command(..)) => unreachable!(),
            };
            done(job.identity, output)
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Description<'a> {
    session: sc_view::SessionId,
    registry_id: &'a str,
    #[serde(borrow)]
    metadata: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    params_schema: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    output_schema: &'a serde_json::value::RawValue,
}
#[derive(Deserialize)]
struct Metadata<'a> {
    #[serde(borrow)]
    summary: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    description: std::borrow::Cow<'a, str>,
    inputs: Vec<String>,
    outputs: Vec<String>,
}
#[derive(Clone, Copy)]
pub(super) struct ParseInput<'a> {
    pub raw: &'a str,
    pub identity: Identity,
    pub catalog: &'a Catalog,
    pub index: usize,
    pub intent: Intent,
    pub input: &'a str,
}
pub(super) fn parse_description(
    live: impl Fn() -> bool,
    job: ParseInput<'_>,
) -> Result<Line, String> {
    let envelope: Description<'_> =
        serde_json::from_str(job.raw).map_err(|error| error.to_string())?;
    let id = &job.catalog.command(job.index).registry_id;
    if envelope.session != job.identity.expected.session || envelope.registry_id != id {
        return Err("registry description does not match the selected operation".into());
    }
    let _ = envelope.output_schema; // validated outer member, never materialized
    if !live() {
        return Err("Console operation cancelled.".into());
    }
    let metadata: Metadata<'_> =
        serde_json::from_str(envelope.metadata.get()).map_err(|error| error.to_string())?;
    let schema =
        serde_json::from_str(envelope.params_schema.get()).map_err(|error| error.to_string())?;
    if !live() {
        return Err("Console operation cancelled.".into());
    }
    let inputs = metadata
        .inputs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let outputs = metadata
        .outputs
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let root = command_line::registry_path(
        command_line::command_root(),
        CommandDescriptor {
            id,
            summary: &metadata.summary,
            description: &metadata.description,
            params_schema: &schema,
            inputs: &inputs,
            outputs: &outputs,
        },
    );
    if !live() {
        return Err("Console operation cancelled.".into());
    }
    let args = if job.intent == Intent::Help {
        vec!["--help".into()]
    } else {
        match command_line::prepare_line(job.catalog.ids(), job.input).map_err(|error| error.0)? {
            PreparedLine::Command { id: selected, args } if selected == *id => args,
            _ => return Err("selected command changed during preparation".into()),
        }
    };
    command_line::parse_registry_line(&root, id, &schema, &args, None).map_err(|error| error.0)
}
fn resolve(mailbox: &Mailbox, job: Resolved) -> Stage {
    let parsed = parse_description(
        || mailbox.live(job.identity),
        ParseInput {
            raw: job.description.raw(),
            identity: job.identity,
            catalog: &job.catalog,
            index: job.index,
            intent: job.intent,
            input: job.input.as_str(),
        },
    );
    if !mailbox.live(job.identity) {
        return Stage::Idle;
    }
    let output = match parsed {
        Ok(Line::Run { id, params }) => match job.backing {
            Backing::Command(preparation) => {
                if !mailbox.live(job.identity) {
                    return Stage::Idle;
                }
                let request = CommandRequest {
                    registry_id: id,
                    params,
                    knob_overrides: std::collections::BTreeMap::new(),
                    expected: job.identity.expected,
                };
                match preparation.encode(&request) {
                    Ok(prepared) => Output::Prepared(prepared),
                    Err(_) => Output::Fixed(
                        "Command encoding refused; complete local details unavailable. No command was submitted.",
                    ),
                }
            }
            Backing::Text(buffer) => text(
                buffer,
                "Selected help unexpectedly produced a command. No command was submitted.",
            ),
        },
        Ok(Line::Text(message)) => {
            use std::fmt::Write;
            let mut output = Text::new(job.backing.into_buffer());
            if writeln!(output, "{}", super::HELP_NOTE)
                .and_then(|()| output.write_str(&message))
                .is_ok()
            {
                Output::Text(output)
            } else {
                Output::Fixed(DETAILS_UNAVAILABLE)
            }
        }
        Err(message) => text(job.backing.into_buffer(), &message),
        Ok(_) => text(
            job.backing.into_buffer(),
            "Unsupported resolved Console action. No command was submitted.",
        ),
    };
    done(job.identity, output)
}

#[cfg(test)]
pub(crate) fn verify_wake_publication(client: &Client, expected: ViewKey) {
    use std::{sync::mpsc, time::Duration};

    // Removing either publication or exit notification must fail this witness.
    // A callback also records whether the published slot can already be locked.
    let (events, received) = mpsc::channel();
    let mut mailbox = ConsoleWorker::prepare(client).unwrap();
    let target = Arc::new(Mutex::new(None::<std::sync::Weak<Mailbox>>));
    let callback_target = target.clone();
    Arc::get_mut(&mut mailbox).unwrap().notifier = Some(Arc::new(move || {
        let mailbox = callback_target
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .upgrade()
            .unwrap();
        let state = match mailbox.stage.try_lock() {
            Ok(slot) => match &*slot {
                Stage::Done(Completion {
                    output: Output::Text(text),
                    ..
                }) => ("done", Some(text.as_str().to_owned())),
                Stage::Idle => ("idle", None),
                _ => ("other", None),
            },
            Err(_) => ("locked", None),
        };
        events
            .send((state, mailbox.failed.load(Ordering::Acquire)))
            .unwrap();
    }));
    *target.lock().unwrap() = Some(Arc::downgrade(&mailbox));
    let mut worker = ConsoleWorker::start_prepared(mailbox.clone()).unwrap();
    let identity = Identity {
        incarnation: 1,
        operation: 1,
        expected,
    };
    mailbox.current.store(identity.operation, Ordering::Release);
    let mut input = Text::new(client.reserve_caller_buffer(32).unwrap());
    assert!(input.set("knobs"));
    let mut catalog = Catalog::new();
    catalog.complete = true;
    *mailbox.stage.lock().unwrap() = Stage::Classify(Job {
        identity,
        input,
        completion: client.reserve_caller_buffer(256).unwrap(),
        catalog: Arc::new(catalog),
    });
    worker.wake.unpark();
    let published = received.recv_timeout(Duration::from_secs(5));
    // Always release and join our own worker, including a missing-notify mutation.
    worker.stop.store(true, Ordering::Release);
    worker.wake.unpark();
    worker.thread.take().unwrap().join().unwrap();
    assert_eq!(
        published.unwrap(),
        (
            (
                "done",
                Some("knobs is unavailable in the connected Console.".into())
            ),
            false
        )
    );
    assert_eq!(
        received.recv_timeout(Duration::from_secs(5)).unwrap(),
        (("idle", None), false)
    );
    assert!(
        received.try_recv().is_err(),
        "parked worker sent extra wakes"
    );

    verify_wake_failure(client, expected);
}

#[cfg(test)]
fn verify_wake_failure(client: &Client, expected: ViewKey) {
    use std::{sync::mpsc, time::Duration};
    // An invalid internal catalog forces the real parser's unwind cleanup path.
    // No input or panic payload may survive its failure publication.
    let (events, received) = mpsc::channel();
    let mut mailbox = ConsoleWorker::prepare(client).unwrap();
    let target = Arc::new(Mutex::new(None::<std::sync::Weak<Mailbox>>));
    let callback_target = target.clone();
    Arc::get_mut(&mut mailbox).unwrap().notifier = Some(Arc::new(move || {
        let mailbox = callback_target
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .upgrade()
            .unwrap();
        events
            .send((
                mailbox
                    .stage
                    .try_lock()
                    .is_ok_and(|slot| matches!(*slot, Stage::Idle)),
                mailbox.failed.load(Ordering::Acquire),
            ))
            .unwrap();
    }));
    *target.lock().unwrap() = Some(Arc::downgrade(&mailbox));
    let mut input = Text::new(client.reserve_caller_buffer(32).unwrap());
    assert!(input.set("missing.synthetic"));
    let mut catalog = Catalog::new();
    catalog.complete = true;
    catalog.rows.push(super::Row { page: 0, row: 0 });
    let identity = Identity {
        incarnation: 1,
        operation: 1,
        expected,
    };
    mailbox.current.store(identity.operation, Ordering::Release);
    *mailbox.stage.lock().unwrap() = Stage::Classify(Job {
        identity,
        input,
        completion: client.reserve_caller_buffer(256).unwrap(),
        catalog: Arc::new(catalog),
    });
    let mut worker = ConsoleWorker::start_prepared(mailbox.clone()).unwrap();
    worker.thread.take().unwrap().join().unwrap();
    assert_eq!(
        received.recv_timeout(Duration::from_secs(5)).unwrap(),
        (true, true)
    );
    assert!(received.try_recv().is_err(), "failure sent extra wakes");
}
