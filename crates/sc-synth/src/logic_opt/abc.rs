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

/// The current script: structural hashing, then the passes of `resyn2` of ABC
/// (balance, rewrite, refactor, in the order and with the zero-cost variants of Mishchenko et
/// al.), then resubstitution with 6 cut leaves and 2 added nodes. It has no SAT-based command.
pub const RECIPE_A: &str = "strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; \
                            balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2";

/// The SAT sweeping script, run on the result of the current script in the same worker run: the network
/// goes into the gia package of ABC (`&get -n`), SAT sweeping merges the nodes that compute the
/// same function (`&fraig -x`), heavy rewriting of the AIG follows (`&dc2`), and the result goes
/// back to the classic network (`&put`) for the write. The script sets no conflict limit, so
/// `budgets` does not reach the worker.
pub const SAT_SWEEP: &str = "&get -n; &fraig -x; &dc2; &put";

/// The script of `recipes` recipes: the current script ([`RECIPE_A`]) for 1, then also [`SAT_SWEEP`] for 2.
/// `None` for 0 (nothing runs) and for a count above 2 (no such recipe).
#[must_use]
pub fn script_of(recipes: u32) -> Option<String> {
    match recipes {
        1 => Some(RECIPE_A.to_owned()),
        2 => Some(format!("{RECIPE_A}; {SAT_SWEEP}")),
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

/// What the worker wrote: the AIG, or the diagnostics of the AIGER reader.
pub type Answer = Result<Aig, Vec<Diagnostic>>;

/// The kind of job that runs the `abc` worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbcExchange {
    /// The commands between the read and the write, separated by `;`.
    pub script: String,
}

impl AbcExchange {
    /// An exchange that runs [`RECIPE_A`].
    #[must_use]
    pub fn recipe_a() -> AbcExchange {
        AbcExchange {
            script: RECIPE_A.to_owned(),
        }
    }

    /// An exchange that runs the script of `recipes` recipes ([`script_of`]).
    #[must_use]
    pub fn of_recipes(recipes: u32) -> Option<AbcExchange> {
        script_of(recipes).map(|script| AbcExchange { script })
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
    type Output = Answer;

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
            max_output_bytes: max_answer_bytes(input.aig.len()),
        })
    }

    fn response(&self, input: &AbcInput, resp: Response) -> Result<Outcome<Answer>, Diagnostic> {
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
        // The runner gives every declared output or fails with `WRK0104`, so an absent file is
        // read as an empty one, which is not valid AIGER.
        let bytes = resp.files.get(OUT_FILE).map_or(&[][..], Vec::as_slice);
        Ok(Outcome::Done(read(bytes, OUT_FILE)))
    }
}
