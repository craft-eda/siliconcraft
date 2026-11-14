//! The `abc` worker as an [`sc_worker::Exchange`]: the request is a binary AIGER file and a
//! recipe, the response is a binary AIGER file. Pure: no process is started here.
//!
//! The command line is `-q "read_aiger in.aig; <script>; write_aiger out.aig"`, the form that
//! `yosys-abc --help` of the pinned package gives for commands run quietly. The worker is the
//! `yosys-abc` binary of the Yosys 0.70 package.

use sc_api::diag::Diagnostic;
use sc_bit::aiger::{Aig, read};
use sc_worker::{Budgets, Exchange, Outcome, Request, Response};

use crate::codes::SYN0201;

/// The file the worker reads.
pub const IN_FILE: &str = "in.aig";
/// The file the worker writes.
pub const OUT_FILE: &str = "out.aig";
/// The file the worker writes after the current script when the run goes on with the SAT
/// sweeping script: the result of the current script alone, which a job falls back to when the
/// answer of the whole run is refused.
pub const FIRST_FILE: &str = "first.aig";

/// The current script: structural hashing, then the passes of `resyn2` of ABC
/// (balance, rewrite, refactor, in the order and with the zero-cost variants of Mishchenko et
/// al.), then resubstitution with 6 cut leaves and 2 added nodes. It has no SAT-based command.
pub const RECIPE_A: &str = "strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; \
                            balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2";

/// The SAT sweeping script, run on the result of the current script in the same worker run: the network
/// goes into the gia package of ABC (`&get -n`), SAT sweeping merges the nodes that compute the
/// same function (`&fraig -x -C conflicts`), heavy rewriting of the AIG follows (`&dc2`), and the
/// result goes back to the classic network (`&put`) for the write.
///
/// `conflicts` is `logic_opt.conflicts`, the budget of the conflicts of one call of our own check.
/// `&fraig -C` bounds the conflicts that ABC spends on one node pair (its default is 1,000,000,
/// and the command has no bound on the total). The two counts are not the same thing (ABC's own
/// solver, one node pair; ours, one call on the miter of the whole answer against the job), so
/// the tie is a convention, one knob instead of two, and not a derivation. The value hardly
/// matters: on the sweep of 356,000 AND nodes of `cvfpu.full`, `-C 100` gives 333,113 AND nodes
/// in 9 s and `-C 3000` 333,005 in 83 s, while the default does not finish in 1,473 s (design
/// page, "What the worker does on one large job"). A sweep without a bound is what must not run.
#[must_use]
pub fn sat_sweep(conflicts: u64) -> String {
    format!("&get -n; &fraig -x -C {}; &dc2; &put", conflicts.max(1))
}

/// The script of `recipes` recipes: the current script ([`RECIPE_A`]) for 1, then also
/// [`sat_sweep`] with `conflicts` for 2, with the network after the current script written to
/// [`FIRST_FILE`] between them. `None` for 0 (nothing runs) and for a count above 2 (no such
/// recipe).
#[must_use]
pub fn script_of(recipes: u32, conflicts: u64) -> Option<String> {
    match recipes {
        1 => Some(RECIPE_A.to_owned()),
        2 => Some(format!(
            "{RECIPE_A}; write_aiger {FIRST_FILE}; {}",
            sat_sweep(conflicts)
        )),
        _ => None,
    }
}

/// The most bytes of `out.aig` that a job reads, from the size of its request: 64 times the
/// request and at least 1 MiB. An answer above it is not read.
#[must_use]
pub fn max_answer_bytes(request_len: usize) -> u64 {
    (request_len as u64).saturating_mul(64).max(1 << 20)
}

/// The request of a job: the binary AIGER bytes of the exported job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbcInput {
    /// The bytes of `in.aig`.
    pub aig: Vec<u8>,
}

/// What the worker wrote in one file: the AIG, or the diagnostics of the AIGER reader.
pub type Answer = Result<Aig, Vec<Diagnostic>>;

/// The file of the current script alone, as the exchange found it.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "one value for each job, moved once"
)]
pub enum First {
    /// The file was there: its AIG, or the diagnostics of the AIGER reader.
    Answer(Answer),
    /// The worker did not write it.
    Missing,
    /// It is above the answer limit, with its size.
    TooLarge(u64),
}

/// What a run gave: the answer of the whole script and, when the script writes it, the answer
/// after the current script alone.
#[derive(Debug)]
pub struct Answers {
    /// The file `out.aig`: the result of the whole script.
    pub last: Answer,
    /// The file `first.aig`: the result of the current script, present when the script ran the
    /// SAT sweeping script after it.
    pub first: Option<First>,
}

/// The kind of job that runs the `abc` worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbcExchange {
    /// The commands between the read and the write, separated by `;`.
    pub script: String,
    /// The script writes [`FIRST_FILE`], and the exchange reads it.
    pub writes_first: bool,
}

impl AbcExchange {
    /// An exchange that runs [`RECIPE_A`].
    #[must_use]
    pub fn recipe_a() -> AbcExchange {
        AbcExchange {
            script: RECIPE_A.to_owned(),
            writes_first: false,
        }
    }

    /// An exchange that runs the script of `recipes` recipes ([`script_of`]) with the sweep
    /// bounded by `conflicts`.
    #[must_use]
    pub fn of_recipes(recipes: u32, conflicts: u64) -> Option<AbcExchange> {
        script_of(recipes, conflicts).map(|script| AbcExchange {
            script,
            writes_first: recipes >= 2,
        })
    }

    /// The command string that follows `-q`.
    #[must_use]
    pub fn command(&self) -> String {
        format!(
            "read_aiger {IN_FILE}; {}; write_aiger {OUT_FILE}",
            self.script
        )
    }
}

/// The tail of a stream, as text, cut at a character boundary, for a message.
fn tail(bytes: &[u8], n: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut from = text.len().saturating_sub(n);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    text[from..].trim().to_owned()
}

impl Exchange for AbcExchange {
    type Input = AbcInput;
    type Output = Answers;

    #[allow(clippy::unnecessary_literal_bound)]
    fn worker(&self) -> &str {
        "abc"
    }

    /// ABC has no conflict budget in the recipes, so `budgets` is ignored.
    fn request(&self, input: &AbcInput, _budgets: Budgets) -> Result<Request, Diagnostic> {
        Ok(Request {
            args: vec!["-q".to_owned(), self.command()],
            stdin: Vec::new(),
            files: vec![(IN_FILE.to_owned(), input.aig.clone())],
            outputs: vec![OUT_FILE.to_owned()],
            optional_outputs: if self.writes_first {
                vec![FIRST_FILE.to_owned()]
            } else {
                Vec::new()
            },
            max_output_bytes: max_answer_bytes(input.aig.len()),
        })
    }

    fn response(&self, input: &AbcInput, resp: Response) -> Result<Outcome<Answers>, Diagnostic> {
        if resp.exit != 0 {
            return Err(Diagnostic::new(
                SYN0201,
                format!(
                    "the abc worker exited with code {}: {}",
                    resp.exit,
                    tail(&resp.stdout, 400)
                ),
            )
            .with_payload(serde_json::json!({"cause": "exit", "exit": resp.exit})));
        }
        if let Some(size) = resp.too_large.get(OUT_FILE) {
            return Err(Diagnostic::new(
                SYN0201,
                format!(
                    "the abc worker wrote {OUT_FILE} of {size} bytes, above the limit of {} bytes",
                    max_answer_bytes(input.aig.len())
                ),
            )
            .with_payload(serde_json::json!({"cause": "too_large", "bytes": size})));
        }
        // The runner gives the declared output or fails with `WRK0104`, so an absent `out.aig`
        // is read as an empty one, which is not valid AIGER. The intermediate file is optional:
        // its problem is the job's note and never fails the job.
        let bytes = resp.files.get(OUT_FILE).map_or(&[][..], Vec::as_slice);
        let first = self.writes_first.then(|| {
            if let Some(&size) = resp.too_large.get(FIRST_FILE) {
                First::TooLarge(size)
            } else if let Some(b) = resp.files.get(FIRST_FILE) {
                First::Answer(read(b, FIRST_FILE))
            } else {
                First::Missing
            }
        });
        Ok(Outcome::Done(Answers {
            last: read(bytes, OUT_FILE),
            first,
        }))
    }
}
