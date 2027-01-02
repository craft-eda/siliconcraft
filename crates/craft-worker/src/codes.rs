//! The diagnostic codes of this crate.
//!
//! `WRK00xx` are worker pins, `WRK01xx` are worker runs and `WRK02xx` are offload jobs on
//! another host (`offload`). Cancellation is `KRN0003` of `craft-kernel`.

use craft_api::diag::{Code, CodeInfo};

/// A worker is not pinned.
pub const NOT_PINNED: Code = Code::error("WRK0001");
/// The worker manifest is not valid.
pub const MANIFEST_INVALID: Code = Code::error("WRK0002");
/// A worker binary does not match its pin.
pub const DIGEST_MISMATCH: Code = Code::error("WRK0003");
/// A worker cannot start.
pub const CANNOT_START: Code = Code::error("WRK0101");
/// A worker crashed.
pub const CRASHED: Code = Code::error("WRK0102");
/// The hang guard was reached.
pub const HANG_GUARD: Code = Code::error("WRK0103");
/// A declared output file is missing.
pub const OUTPUT_MISSING: Code = Code::error("WRK0104");
/// The job directory cannot be created, read or removed.
pub const JOB_DIR: Code = Code::error("WRK0105");
/// A request file or task name is not valid.
pub const BAD_NAME: Code = Code::error("WRK0106");
/// A command ran without a scratch folder for worker jobs.
pub const NO_SCRATCH: Code = Code::error("WRK0107");

/// The offload configuration cannot be read or is not valid.
pub const OFFLOAD_CONFIG: Code = Code::error("WRK0201");
/// The offload configuration has no host of this name.
pub const OFFLOAD_UNKNOWN_HOST: Code = Code::error("WRK0202");
/// The host has no engine of this name.
pub const OFFLOAD_UNKNOWN_ENGINE: Code = Code::error("WRK0203");
/// An engine manifest cannot be read or is not valid.
pub const OFFLOAD_ENGINE_MANIFEST: Code = Code::error("WRK0204");
/// A transport command (`ssh`, `rsync`, a copy or a remote shell command) failed.
pub const OFFLOAD_TRANSPORT: Code = Code::error("WRK0205");
/// The host cannot be reached.
pub const OFFLOAD_UNREACHABLE: Code = Code::error("WRK0206");
/// A staged or fetched file does not match its hash.
pub const OFFLOAD_STAGING_MISMATCH: Code = Code::error("WRK0207");
/// The engine on the far side has another version than its manifest.
pub const OFFLOAD_VERSION_MISMATCH: Code = Code::error("WRK0208");
/// The engine ended with state `failed`.
pub const OFFLOAD_ENGINE_FAILED: Code = Code::error("WRK0209");
/// The engine ended without writing `result.json`.
pub const OFFLOAD_ENGINE_DIED: Code = Code::error("WRK0210");
/// The job reached its wall-clock limit.
pub const OFFLOAD_WALL_LIMIT: Code = Code::error("WRK0211");
/// The job was cancelled.
pub const OFFLOAD_CANCELLED: Code = Code::error("WRK0212");
/// The engine found no free GPU.
pub const OFFLOAD_GPU_BUSY: Code = Code::error("WRK0213");
/// A job file (`request.json`, `status.json`, `result.json`) is malformed or too large.
pub const OFFLOAD_BAD_JOB_FILE: Code = Code::error("WRK0214");
/// No job of this id on the host.
pub const OFFLOAD_UNKNOWN_JOB: Code = Code::error("WRK0215");
/// The job still runs, so it cannot be removed.
pub const OFFLOAD_JOB_RUNNING: Code = Code::error("WRK0216");
/// The outputs of a job that is not done were asked for.
pub const OFFLOAD_NOT_DONE: Code = Code::error("WRK0217");
/// An offload request is not valid.
pub const OFFLOAD_BAD_REQUEST: Code = Code::error("WRK0218");
/// An equal request found its finished job: nothing ran.
pub const OFFLOAD_REUSED: Code = Code::note("WRK0219");
/// An equal request found its job still running and attached to it.
pub const OFFLOAD_ATTACHED: Code = Code::note("WRK0220");
/// An equal request found its job failed, cancelled or dead and ran it again.
pub const OFFLOAD_RERUN: Code = Code::note("WRK0221");
/// An input named by hash, or a column an input manifest names, is not in the store.
pub const OFFLOAD_NOT_IN_STORE: Code = Code::error("WRK0222");
/// An input names an output of a job that did not end with `done`.
pub const OFFLOAD_SOURCE_NOT_DONE: Code = Code::error("WRK0223");
/// An input names an output that its job does not have.
pub const OFFLOAD_NO_SUCH_OUTPUT: Code = Code::error("WRK0224");
/// An input document has a format or version the engine does not accept.
pub const OFFLOAD_NOT_ACCEPTED: Code = Code::error("WRK0225");
/// A column file of a local input manifest does not have the hash the manifest names.
pub const OFFLOAD_COLUMN_MISMATCH: Code = Code::error("WRK0226");
/// Inputs of an engine with `accepts` that are not documents of a format were not checked.
pub const OFFLOAD_INPUT_UNCHECKED: Code = Code::note("WRK0227");
/// A host of the offload configuration takes the default of a key it does not give.
pub const OFFLOAD_DEFAULTS: Code = Code::note("WRK0228");
/// No offload configuration file can be found.
pub const OFFLOAD_NO_CONFIG: Code = Code::error("WRK0229");
/// A transport command ran past its time limit.
pub const OFFLOAD_TIMEOUT: Code = Code::error("WRK0230");
/// A program the transport needs is not on `PATH` on this machine.
pub const OFFLOAD_TOOL_MISSING: Code = Code::error("WRK0231");
/// A job id is not 64 lower-case hex digits.
pub const OFFLOAD_BAD_JOB_ID: Code = Code::error("WRK0232");
/// An input looks like a document of a format and is larger than the document cap.
pub const OFFLOAD_DOC_TOO_LARGE: Code = Code::error("WRK0233");
/// The `columns` of a document of a format are not valid.
pub const OFFLOAD_DOC_COLUMNS: Code = Code::error("WRK0234");
/// A prepared request does not match the engine or the files it is submitted with.
pub const OFFLOAD_PREPARED_MISMATCH: Code = Code::error("WRK0235");
/// An object of the store has another size than the result of the job that names it states.
pub const OFFLOAD_OBJECT_SIZE: Code = Code::error("WRK0236");
/// A job to cancel is starting: its engine has no pid yet.
pub const OFFLOAD_STARTING: Code = Code::error("WRK0237");
/// A job folder is locked or was replaced while a command worked on it.
pub const OFFLOAD_FOLDER_CHANGED: Code = Code::error("WRK0238");
/// The job of an equal request was made by another submit and has ended.
pub const OFFLOAD_ENDED_MEANWHILE: Code = Code::note("WRK0239");
/// How each input of a request was classified, when the engine lists no `accepts`.
pub const OFFLOAD_INPUT_KINDS: Code = Code::note("WRK0240");
/// An input starts like a JSON object and is not valid JSON.
pub const OFFLOAD_DOC_NOT_JSON: Code = Code::error("WRK0241");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NOT_PINNED,
        summary: "worker not pinned",
        explanation: "A step needs a worker (an external binary) that the worker manifest does \
                      not list, or no manifest is loaded. The manifest is the file named by the \
                      `SC_WORKERS` environment variable, else the `workers.json` of a release \
                      archive next to the executable. Point `SC_WORKERS` at a `workers.json` \
                      that lists the worker. Severity: error.",
    },
    CodeInfo {
        code: MANIFEST_INVALID,
        summary: "worker manifest not valid",
        explanation: "The worker manifest cannot be read or is not valid. It must be a JSON \
                      object with `format` 1 and a `workers` table. Each worker has a \
                      `path` (absolute, or relative to the directory of the manifest), a `version` and a 64 digit lower-case hex `blake3`. Worker names use only `A-Z a-z 0-9 . _ -` and \
                      are not `.` or `..`. Unknown fields are not allowed. Fix the manifest. Severity: error.",
    },
    CodeInfo {
        code: DIGEST_MISMATCH,
        summary: "worker binary does not match its pin",
        explanation: "The blake3 digest of the worker binary differs from the digest in the \
                      manifest. The worker was not started. Install the pinned binary, or \
                      update the manifest. Severity: error.",
    },
    CodeInfo {
        code: CANNOT_START,
        summary: "worker cannot start",
        explanation: "The pinned worker binary cannot be read or started. The message names \
                      the path. Check that the file exists and is executable. Severity: error.",
    },
    CodeInfo {
        code: CRASHED,
        summary: "worker crashed",
        explanation: "The worker process ended on a signal. The payload holds the signal, the \
                      last 4096 bytes of its standard error and the job directory, which is \
                      kept. This is a bug in the worker or its input. Severity: error.",
    },
    CodeInfo {
        code: HANG_GUARD,
        summary: "hang guard reached",
        explanation: "The worker ran longer than the `worker.hang_guard` knob allows, so it \
                      was killed and the step failed. The guard measures wall-clock time and \
                      never changes a result. Raise the knob if the job is slow. The job \
                      directory is kept. Severity: error.",
    },
    CodeInfo {
        code: OUTPUT_MISSING,
        summary: "declared output file missing",
        explanation: "The worker ended without writing an output file that the request \
                      declared. The message names the file and the payload holds the last 4096 \
                      bytes of standard error. The job directory is kept. Severity: error.",
    },
    CodeInfo {
        code: JOB_DIR,
        summary: "job directory error",
        explanation: "The job directory `<worker>-<task>` in the scratch directory cannot be \
                      created, read or removed, or it already exists. Each task name must be \
                      used once per scratch directory. Severity: error.",
    },
    CodeInfo {
        code: BAD_NAME,
        summary: "request file or task name not valid",
        explanation: "A task, input file or output name is empty, is `.` or `..`, has a \
                      character outside `A-Z a-z 0-9 . _ -`, or is `stdin`, `stdout` or \
                      `stderr` used as a file; or a file or output name is used twice, or an output has \
                      the name of an input file. Nothing was started. Rename it. Severity: error.",
    },
    CodeInfo {
        code: NO_SCRATCH,
        summary: "no scratch folder for worker jobs",
        explanation: "A command that runs a worker found no scratch folder in its environment. \
                      The flow runner gives every step one, so the command ran outside a \
                      session that does. Run it through a session, or set `Env::scratch` to an \
                      existing folder. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_CONFIG,
        summary: "offload configuration not valid",
        explanation: "The offload configuration file cannot be read or is not valid: larger than \
                      1 MiB, not TOML, an unknown key, a host alias or engine name outside \
                      `A-Z a-z 0-9 . _ -`, a `root` that is not absolute, an `ssh` target that \
                      starts with `-` or holds white space, `identity`, `ssh_options` or \
                      `connect_timeout_s` without `ssh`, or a time limit of 0. The message names \
                      the file and the key. Fix the file. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_UNKNOWN_HOST,
        summary: "unknown offload host",
        explanation: "The offload configuration has no `[host.<alias>]` table for the host that was \
                      named. `offload.hosts` lists the hosts. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_UNKNOWN_ENGINE,
        summary: "unknown offload engine",
        explanation: "The host table of the offload configuration has no `engines.<name>` entry for \
                      the engine that was named. `offload.hosts` lists the engines of each host. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_ENGINE_MANIFEST,
        summary: "engine manifest not valid",
        explanation: "The engine manifest (TOML: `name`, `version`, `entry`, `accepts`, \
                      `produces`, `resources`) cannot be read or is not valid: larger than 1 MiB, \
                      an unknown key, an empty `entry` or `version`, or a `name` that differs from \
                      the name of its entry in the host table. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_TRANSPORT,
        summary: "offload transport failed",
        explanation: "A command of the transport could not start or ended with an error: a copy \
                      failed, a shell \
                      command on the far side exited with a status that is not 0, the engine \
                      printed no pid when it was started, or a script printed output that is not \
                      its form. The message has the command and the tail of its standard error; \
                      an engine that printed no pid also has the exit status and the output of \
                      the script that starts it. \
                      A job that was already started goes on. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_UNREACHABLE,
        summary: "offload host unreachable",
        explanation: "`ssh` could not connect to the host or lost the connection: exit status \
                      255 of `ssh`, or exit status 10, 12, 30, 35 or 255 of `rsync` (its socket, \
                      protocol stream and timeout errors). The connection is non-interactive \
                      (`BatchMode`), so a missing key or an unknown host key gives this too. A job \
                      that was already started goes on; `offload.attach` finds it again. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_STAGING_MISMATCH,
        summary: "staged file does not match its hash",
        explanation: "A file copied into the store of the far side, or fetched from it, does not have \
                      the blake3 hash and size it was named by: its content differs, a local file \
                      changed while it was sent, or an output larger than its result states was \
                      not copied. The copy is removed and nothing uses it. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_VERSION_MISMATCH,
        summary: "engine version mismatch",
        explanation: "The engine on the far side reports another version than its manifest pins \
                      (result code `version`, or a `result.json` whose `engine.version` differs from \
                      the request). Install the pinned engine or update the manifest. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_ENGINE_FAILED,
        summary: "offload engine failed",
        explanation: "The engine wrote a `result.json` with state `failed`. The message has its code \
                      and message, the payload the tail of `log.txt`. The job directory is kept. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_ENGINE_DIED,
        summary: "offload engine died without a result",
        explanation: "The engine process is gone and the job directory has no `result.json`: it \
                      crashed, was killed, or never started. The payload has the tail of `log.txt`. \
                      Submit the same request again to run it again. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_WALL_LIMIT,
        summary: "offload job reached its wall-clock limit",
        explanation: "The job ran longer than `limits.wall_s` of its request, so the far side \
                      stopped it. Wall-clock time is a limit, never a budget: it does not change a \
                      result. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_CANCELLED,
        summary: "offload job cancelled",
        explanation: "The job was cancelled (`offload.cancel`): its process group was killed and its \
                      state is `cancelled`, or the engine ended with state `cancelled`. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_GPU_BUSY,
        summary: "no free GPU for the offload job",
        explanation: "The engine found fewer free GPUs than `resources.gpus` asks for: its result \
                      has code `gpu` or `gpu_busy`. Submit again later. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_BAD_JOB_FILE,
        summary: "job file malformed",
        explanation: "A `request.json`, `status.json` or `result.json` of a job is larger than the \
                      cap of 256 KiB, is not JSON of contract `sc.offload.request` v1, or names an \
                      output with a name outside `A-Z a-z 0-9 . _ -`, the name `result.json` or a \
                      name that starts with `.` (the files of a fetch), or a hash that is not 64 \
                      lower-case hex digits. Nothing of it is used. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_UNKNOWN_JOB,
        summary: "unknown offload job",
        explanation: "The host has no job directory for this job id. A job id is 64 lower-case hex \
                      digits, the blake3 hash of the canonical request. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_JOB_RUNNING,
        summary: "offload job still runs or starts",
        explanation: "`offload.clean` was asked to remove a job whose engine still runs or is \
                      starting (its folder has no end and its start timeout has not passed). \
                      Cancel it first (`offload.cancel`), or wait. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_NOT_DONE,
        summary: "offload job not done",
        explanation: "The outputs of a job were asked for, but the job is still queued or running. \
                      Wait for it with `offload.attach`. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_BAD_REQUEST,
        summary: "offload request not valid",
        explanation: "An offload request cannot be built: an input or output name outside \
                      `A-Z a-z 0-9 . _ -` or used twice, an input with not exactly one of `path`, \
                      `blake3` and `from`, a local input or output directory that cannot be read \
                      or written, `params` that is not a JSON object, `poll_s` of 0, or a request \
                      larger than 256 KiB. Nothing was sent. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_REUSED,
        summary: "finished offload job reused",
        explanation: "A job of an equal request (same engine, inputs, params, limits and resources) \
                      is done on the host, so its result is used and nothing ran or was sent. \
                      Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_ATTACHED,
        summary: "running offload job attached",
        explanation: "A job of an equal request is still queued or running on the host, so the \
                      submit waits for that job instead of starting another. Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_RERUN,
        summary: "offload job run again",
        explanation: "A job of an equal request had failed, was cancelled or died, so it was \
                      started again. Its old directory is kept as `<job id>.prev` until the next \
                      run again or `offload.clean`. Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_NOT_IN_STORE,
        summary: "input not in the store",
        explanation: "An input of an offload request is named by its blake3 hash (`blake3`, or \
                      `from` an output of another job), or is a manifest whose `columns` name \
                      files by hash, and the content-addressed store of the host has no object of \
                      that hash. Nothing is sent for such an input, so it must already be there: \
                      put it there with a job that returns it, or give the input as a local \
                      `path`. Nothing was started. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_SOURCE_NOT_DONE,
        summary: "input from a job that is not done",
        explanation: "An input of an offload request is `from` an output of another job \
                      (`<job id>:<output>`), and that job is still queued or running, or ended \
                      failed, cancelled, dead or at its wall-clock limit. Only the outputs of a \
                      done job are inputs. Wait for it with `offload.attach`, or run it again. \
                      Nothing was started. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_NO_SUCH_OUTPUT,
        summary: "job has no output of that name",
        explanation: "An output of a done job was named, as an input `from` that job or for \
                      `offload.fetch`, and the `result.json` of the job has no output of that \
                      name. The message lists the outputs it has. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_NOT_ACCEPTED,
        summary: "input format not accepted by the engine",
        explanation: "An input of an offload request is a document of a format (a JSON object \
                      with `format` and `version`, such as a bundle manifest), the engine \
                      manifest lists `accepts`, and that format and version is not among them. \
                      The engine would refuse it; use an input of an accepted version or an \
                      engine that accepts this one. Nothing was started. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_COLUMN_MISMATCH,
        summary: "column file differs from its manifest",
        explanation: "A local input is a manifest whose `columns` name files next to it by hash, \
                      and one of those files is missing or has another blake3 hash than the \
                      manifest names. The file is not sent, so the store never holds a file \
                      under a wrong hash. Nothing was started. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_INPUT_UNCHECKED,
        summary: "inputs not checked against accepts",
        explanation: "The engine manifest lists `accepts`, and these inputs are not documents of \
                      a format (not a JSON object with `format` and `version`, or larger than \
                      256 KiB), so the runner could not check them; the engine checks them. \
                      Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_DEFAULTS,
        summary: "offload host takes defaults",
        explanation: "A host of the offload configuration does not give `connect_timeout_s` \
                      (with `ssh`, 10 s), `command_timeout_s` (300 s), `copy_timeout_s` \
                      (86400 s) or `start_timeout_s` (120 s), so it takes the value in \
                      parentheses. The message names each \
                      key and value. Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_NO_CONFIG,
        summary: "no offload configuration",
        explanation: "No offload configuration file was found: the file named by \
                      `SC_OFFLOAD_CONFIG`, else `siliconcraft/offload.toml` under \
                      `XDG_CONFIG_HOME`, else under `$HOME/.config`, does not exist, or none of \
                      the three variables is set. The message names the file it looked for. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_TIMEOUT,
        summary: "offload transport command timed out",
        explanation: "A command of the transport ran longer than its time limit \
                      (`command_timeout_s`, or `copy_timeout_s` for a copy) and was stopped. A \
                      job that was already started goes on. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_TOOL_MISSING,
        summary: "offload transport program not found",
        explanation: "A program that the transport runs on this machine (`ssh` and `rsync` for \
                      a host with `ssh`, the first word of a command for this machine) is not \
                      on `PATH`. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_BAD_JOB_ID,
        summary: "offload job id not valid",
        explanation: "A job id is not 64 lower-case hex digits; a job id is the blake3 hash of \
                      the canonical request. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_DOC_TOO_LARGE,
        summary: "offload input document too large",
        explanation: "An input of an offload request starts like a JSON object (its first \
                      two characters that are not white space are `{` and `\"` or `}`) and is larger than the \
                      document cap of 256 MiB, so its format and its columns cannot be checked. \
                      Nothing was sent. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_DOC_COLUMNS,
        summary: "offload input document columns not valid",
        explanation: "An input of an offload request is a document of a format whose `columns` \
                      is not an object, names a column without a `blake3` of 64 lower-case hex \
                      digits, or (for a local document) without a `file` that is a plain file \
                      name. Nothing was sent. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_PREPARED_MISMATCH,
        summary: "prepared offload request does not match",
        explanation: "A request given to submit was prepared for another engine or version than \
                      the engine manifest it is submitted with, or names an input that has \
                      neither a local file nor an object in the store among the prepared files. \
                      Prepare the request again with the engine it is submitted to. Severity: \
                      error.",
    },
    CodeInfo {
        code: OFFLOAD_OBJECT_SIZE,
        summary: "store object size differs from its job",
        explanation: "An input of an offload request is `from` an output of a done job, and the \
                      object of that hash in the store has another size than the result of the \
                      job states. The store or the result is damaged. Nothing was started. \
                      Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_STARTING,
        summary: "offload job is starting",
        explanation: "`offload.cancel` was asked to stop a job whose folder exists but whose \
                      engine has not written its pid yet, so there is no process to signal. Cancel \
                      it again once it runs, or wait until it reads as died after the start \
                      timeout. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_FOLDER_CHANGED,
        summary: "offload job folder busy or replaced",
        explanation: "`offload.clean` found the lock of the job folder held by another command \
                      (a rerun or a clean), or the folder no longer had the token it was looked \
                      at with, because another submit replaced it. Nothing was removed. Look at \
                      the job again and retry. Severity: error.",
    },
    CodeInfo {
        code: OFFLOAD_ENDED_MEANWHILE,
        summary: "offload job made by another submit has ended",
        explanation: "While this submit ran, another submit of an equal request made or replaced \
                      the job folder, and that job has ended. This submit started nothing; the \
                      outcome of that job is used. Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_INPUT_KINDS,
        summary: "offload inputs classified",
        explanation: "The engine manifest lists no `accepts`, so no input is checked against a \
                      format. The note says, for each input, whether it was read as a document \
                      of a format (with its format, version and column count) or as a plain \
                      file. Severity: note.",
    },
    CodeInfo {
        code: OFFLOAD_DOC_NOT_JSON,
        summary: "offload input starts like JSON and does not parse",
        explanation: "An input of an offload request starts like a JSON object (its first two \
                      characters that are not white space are `{` and `\"` or `}`) and is not \
                      valid JSON within the document cap. It is refused rather than sent as a \
                      plain file. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_registered_once_and_end_with_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("WRK"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            let severity = match c.code.severity() {
                Some(craft_api::diag::Severity::Note) => "note",
                Some(craft_api::diag::Severity::Warning) => "warning",
                _ => "error",
            };
            assert!(
                c.explanation.ends_with(&format!("Severity: {severity}.")),
                "{s}"
            );
        }
        assert_eq!(CODES.len(), 51);
    }
}
