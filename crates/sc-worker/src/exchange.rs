//! The exchange between a caller and a worker: what is sent and what comes back.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;

/// The semantic budgets of one worker job.
///
/// The exchange places them in the request (as arguments or in a recipe). `sc-worker` never
/// invents a budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    /// The SAT conflicts allowed per call or job.
    pub conflicts: u64,
}

/// Which budget ran out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetKind {
    /// The conflict budget.
    Conflicts,
}

/// The result of a worker job: an answer, or an exhausted budget. Exhaustion is a result, not
/// an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    /// The job answered.
    Done(T),
    /// The job used up a budget.
    Exhausted(BudgetKind),
}

/// What to send to a worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The command line arguments.
    pub args: Vec<String>,
    /// The bytes on standard input.
    pub stdin: Vec<u8>,
    /// Files written to the job directory before the start, as (name, bytes).
    pub files: Vec<(String, Vec<u8>)>,
    /// Names of files the worker must write to the job directory.
    pub outputs: Vec<String>,
    /// Names of files the worker may write: read like [`Request::outputs`] when present, and
    /// absent from [`Response::files`] when not (no error). For a file that is a by-product of
    /// the main output.
    pub optional_outputs: Vec<String>,
    /// The most bytes the runner reads of one declared output. The runner takes the size of
    /// the file before it reads it, and a larger file is not read: it is in
    /// [`Response::too_large`] instead of [`Response::files`].
    pub max_output_bytes: u64,
}

/// What a worker returned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    /// The exit code.
    pub exit: i32,
    /// The last bytes written to standard output, at most [`STREAM_LIMIT`].
    pub stdout: Vec<u8>,
    /// The last bytes written to standard error, at most [`STREAM_LIMIT`].
    pub stderr: Vec<u8>,
    /// The declared output files by name, each at most [`Request::max_output_bytes`].
    pub files: BTreeMap<String, Vec<u8>>,
    /// The declared output files above [`Request::max_output_bytes`], by name, with their
    /// sizes in bytes. They were not read.
    pub too_large: BTreeMap<String, u64>,
}

/// The most bytes of standard output and of standard error that the runner reads: the last
/// 1 MiB of each. A worker sends a large answer in an output file.
pub const STREAM_LIMIT: u64 = 1 << 20;

/// A kind of worker job: how to build the request and how to read the response.
pub trait Exchange {
    /// The job input.
    type Input: ?Sized;
    /// The answer of a finished job.
    type Output;

    /// The name of the pinned worker to run.
    fn worker(&self) -> &str;

    /// Builds the request for `input`, placing `budgets`.
    ///
    /// # Errors
    ///
    /// A diagnostic when the input cannot be sent.
    fn request(&self, input: &Self::Input, budgets: Budgets) -> Result<Request, Diagnostic>;

    /// Reads the response, and maps a budget stop to [`Outcome::Exhausted`].
    ///
    /// # Errors
    ///
    /// A diagnostic when the response is not valid.
    fn response(
        &self,
        input: &Self::Input,
        resp: Response,
    ) -> Result<Outcome<Self::Output>, Diagnostic>;
}
