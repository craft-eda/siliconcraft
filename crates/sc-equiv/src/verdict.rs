//! The verdict of a run and its canonical JSON.
//!
//! The status of a run is the highest-precedence fact about its output bits, its internal
//! errors and its refusals (`RunStatus::precedence`). A `Verdict` is built only by
//! `Verdict::new`, which takes the bits as the search left them and writes their effective
//! status. `verdict.json` holds no times, no memory, no floats and no absolute paths, so its
//! bytes do not depend on the job count. Memory and counts go to `stats.json` (`Stats`); the
//! times of the phases go to the `phases.json` of the run.

use sc_api::diag::{Code, Diagnostic};
use sc_api::json::canonical_bytes;
use serde_json::{Value, json};

use crate::codes::{
    EQV0001, EQV0002, EQV0003, EQV0004, EQV0005, EQV0011, EQV0012, EQV0028, EQV0029, EQV0030,
    EQV0042,
};
use crate::runner::ToolIdentity;
use sc_equiv_model::left_out::LeftOutCells;
use sc_equiv_model::miter::{Held, HeldOn};

/// What a run established for one output bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitStatus {
    /// Equal to gold, by an accepted certificate.
    Proved,
    /// Differs from gold, with a checked trace.
    Different,
    /// Has no reachable defined state.
    Vacuous,
    /// Neither proved nor refuted.
    Undecided,
}

impl BitStatus {
    /// The name used in the JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proved => "proved",
            Self::Different => "different",
            Self::Vacuous => "vacuous",
            Self::Undecided => "undecided",
        }
    }
}

/// Whether a checked trace covers the cover target of an output bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverStatus {
    /// A checked trace reaches the cover target.
    Covered,
    /// The cover target is proved unreachable.
    Unreachable,
    /// Neither reached nor proved unreachable.
    Open,
}

impl CoverStatus {
    /// The name used in the JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Covered => "covered",
            Self::Unreachable => "unreachable",
            Self::Open => "open",
        }
    }
}

/// One output bit of the top module, as the search left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputBit {
    /// The port name.
    pub port: String,
    /// The declared index of the bit, empty for a scalar port.
    pub bit: String,
    /// What the search established. `Verdict::new` replaces it by the effective status.
    pub status: BitStatus,
    /// Whether a checked trace covers the cover target.
    pub cover: CoverStatus,
    /// Random simulation steps where the bit is x after reset.
    pub x_steps: u64,
    /// Random simulation steps in total. The x rate is `x_steps / sim_steps`.
    pub sim_steps: u64,
}

impl OutputBit {
    /// `port` for a scalar port, `port[bit]` otherwise.
    #[must_use]
    pub fn name(&self) -> String {
        if self.bit.is_empty() {
            self.port.clone()
        } else {
            format!("{}[{}]", self.port, self.bit)
        }
    }
}

/// The status of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// The run failed inside: a certificate or a trace was rejected.
    InternalError,
    /// An output bit differs.
    Different,
    /// An output bit is vacuous.
    Vacuous,
    /// The run refused its input, or there is no output bit.
    Refused,
    /// Some output bits are undecided.
    Undecided,
    /// Every output bit is proved and covered.
    Equivalent,
}

impl RunStatus {
    /// The rank of the status. A lower rank wins: internal error, then different, vacuous,
    /// refused, undecided and equivalent.
    #[must_use]
    pub const fn precedence(self) -> u8 {
        match self {
            Self::InternalError => 0,
            Self::Different => 1,
            Self::Vacuous => 2,
            Self::Refused => 3,
            Self::Undecided => 4,
            Self::Equivalent => 5,
        }
    }

    /// The name used in the JSON and in the summary message.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InternalError => "internal_error",
            Self::Different => "different",
            Self::Vacuous => "vacuous",
            Self::Refused => "refused",
            Self::Undecided => "undecided",
            Self::Equivalent => "equivalent",
        }
    }

    /// The summary code of the status. An internal error has none: its own codes
    /// (`EQV0006`, `EQV0007`) are raised where it happens.
    #[must_use]
    pub fn summary_code(self) -> Option<Code> {
        match self {
            Self::Equivalent => Some(EQV0001),
            Self::Different => Some(EQV0002),
            Self::Vacuous => Some(EQV0003),
            Self::Undecided => Some(EQV0004),
            Self::Refused => Some(EQV0005),
            Self::InternalError => None,
        }
    }
}

/// The effective status of a bit: what the record says about it.
///
/// A bit is `Different` when the search found a difference, whatever its cover. A cover
/// target proved unreachable makes the bit `Vacuous` (spec 3.5, `EQV0003`). A bit is
/// `Proved` only when it is proved and covered by a checked trace. Anything else is
/// `Undecided`.
#[must_use]
pub fn effective_status(b: &OutputBit) -> BitStatus {
    match (b.status, b.cover) {
        (BitStatus::Different, _) => BitStatus::Different,
        (BitStatus::Vacuous, _) | (_, CoverStatus::Unreachable) => BitStatus::Vacuous,
        (BitStatus::Proved, CoverStatus::Covered) => BitStatus::Proved,
        _ => BitStatus::Undecided,
    }
}

/// The reason an undecided bit is undecided, for the message of `EQV0004`.
fn reason(b: &OutputBit) -> &'static str {
    match b.cover {
        CoverStatus::Covered => "no accepted certificate",
        CoverStatus::Open => "cover open",
        CoverStatus::Unreachable => "cover unreachable",
    }
}

/// The bits as the record keeps them: a partial result has no `Proved` bit (spec 3.5), and
/// every bit gets its effective status.
fn normalised(bits: Vec<OutputBit>, partial: bool) -> Vec<OutputBit> {
    bits.into_iter()
        .map(|mut b| {
            if partial && b.status == BitStatus::Proved {
                b.status = BitStatus::Undecided;
            }
            b.status = effective_status(&b);
            b
        })
        .collect()
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The number of output bits of each class. The classes partition the bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// All output bits.
    pub outputs: u64,
    /// Proved and covered.
    pub proved: u64,
    /// Different.
    pub different: u64,
    /// Vacuous.
    pub vacuous: u64,
    /// Undecided.
    pub undecided: u64,
    /// Internal errors of the run.
    pub internal_errors: u64,
    /// Refusals of the run.
    pub refusals: u64,
}

impl Counts {
    fn of(bits: &[OutputBit], internal_errors: u64, refusals: u64) -> Self {
        let class = |s: BitStatus| count(bits.iter().filter(|b| effective_status(b) == s).count());
        Self {
            outputs: count(bits.len()),
            proved: class(BitStatus::Proved),
            different: class(BitStatus::Different),
            vacuous: class(BitStatus::Vacuous),
            undecided: class(BitStatus::Undecided),
            internal_errors,
            refusals,
        }
    }
}

/// The verdict of one run. Its fields are private: only `Verdict::new` builds one, so no
/// caller can hold an `Equivalent` verdict that the bits do not support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    status: RunStatus,
    bits: Vec<OutputBit>,
    counts: Counts,
    input_hashes: Vec<(String, String)>,
    model_hashes: Vec<(String, String)>,
    tools: Vec<ToolIdentity>,
    held: Held,
    /// The claims that hold for chosen values of undefined bits only.
    chosen: u64,
    /// The clock edges of a run with several, each with the number that the reset phase needs.
    clocks: Vec<(String, u32)>,
}

impl Verdict {
    /// The status of a run from its output bits, its internal errors and its refusals.
    ///
    /// Every fact that holds gives a candidate status, and the candidate of the highest
    /// precedence wins (`RunStatus::precedence`). Zero output bits is `Refused`.
    #[must_use]
    pub fn status_from(bits: &[OutputBit], internal_errors: u64, refusals: u64) -> RunStatus {
        let class = |s: BitStatus| bits.iter().any(|b| effective_status(b) == s);
        let mut facts = vec![RunStatus::Equivalent];
        if internal_errors > 0 {
            facts.push(RunStatus::InternalError);
        }
        if bits.is_empty() || refusals > 0 {
            facts.push(RunStatus::Refused);
        }
        if class(BitStatus::Different) {
            facts.push(RunStatus::Different);
        }
        if class(BitStatus::Vacuous) {
            facts.push(RunStatus::Vacuous);
        }
        if class(BitStatus::Undecided) {
            facts.push(RunStatus::Undecided);
        }
        facts
            .into_iter()
            .min_by_key(|s| s.precedence())
            .unwrap_or(RunStatus::Equivalent)
    }

    /// A verdict with its status, counts and bit classes computed from the bits and the run.
    ///
    /// `partial` marks a result without an accepted certificate (of the full model or of the
    /// bads of a partial proof): its `Proved` bits become `Undecided` (spec 3.5).
    #[must_use]
    pub fn new(
        bits: Vec<OutputBit>,
        internal_errors: u64,
        refusals: u64,
        partial: bool,
        input_hashes: Vec<(String, String)>,
        model_hashes: Vec<(String, String)>,
        tools: Vec<ToolIdentity>,
    ) -> Self {
        let bits = normalised(bits, partial);
        Self {
            status: Self::status_from(&bits, internal_errors, refusals),
            counts: Counts::of(&bits, internal_errors, refusals),
            bits,
            input_hashes,
            model_hashes,
            tools,
            held: Held::default(),
            chosen: 0,
            clocks: Vec::new(),
        }
    }

    /// The same verdict of a run in which `n` claims rest on chosen values of undefined bits of gold,
    /// by the count of the checker. The summary and `verdict.json` say so when there is one.
    #[must_use]
    pub fn with_chosen(mut self, n: u64) -> Self {
        self.chosen = n;
        self
    }

    /// The same verdict of a run with several clocks: their edges, each with the number of times that it
    /// has to come in the reset phase. The result assumes that and no order, so `verdict.json` says it.
    #[must_use]
    pub fn with_clocks(mut self, clocks: Vec<(String, u32)>) -> Self {
        self.clocks = clocks;
        self
    }

    /// The same verdict with the held inputs and the ports left out of the run: the equivalence
    /// it states is under them, so the summary, the notes and `verdict.json` name them.
    #[must_use]
    pub fn with_held(mut self, held: Held) -> Self {
        self.held = held;
        self
    }

    /// The held inputs and the ports left out of the run.
    #[must_use]
    pub fn held(&self) -> &Held {
        &self.held
    }

    /// The status of the run.
    #[must_use]
    pub fn status(&self) -> RunStatus {
        self.status
    }

    /// The output bits with their effective status, in the order the caller gave them.
    #[must_use]
    pub fn bits(&self) -> &[OutputBit] {
        &self.bits
    }

    /// The counts of the bits and of the run.
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Name and BLAKE3 of each input.
    #[must_use]
    pub fn input_hashes(&self) -> &[(String, String)] {
        &self.input_hashes
    }

    /// Name and BLAKE3 of each model.
    #[must_use]
    pub fn model_hashes(&self) -> &[(String, String)] {
        &self.model_hashes
    }

    /// The tools of the run.
    #[must_use]
    pub fn tools(&self) -> &[ToolIdentity] {
        &self.tools
    }

    /// The canonical JSON of the verdict: sorted keys, compact, no floats, no times and no
    /// absolute paths. Hashes are sorted by name, so the bytes do not depend on the order
    /// they were added.
    #[must_use]
    pub fn to_canonical_json(&self) -> String {
        let value = json!({
            "status": self.status.as_str(),
            "bits": self.bits.iter().map(bit_json).collect::<Vec<Value>>(),
            "counts": counts_json(&self.counts),
            "input_hashes": hashes_json(&self.input_hashes),
            "model_hashes": hashes_json(&self.model_hashes),
            "tools": self.tools.iter().map(tool_json).collect::<Vec<Value>>(),
        });
        let mut value = value;
        // Only a run with held inputs has the key, so the bytes of every other run stay.
        if !self.held.is_empty() {
            value["held"] = held_json(&self.held);
        }
        // Likewise only a run that left cells out.
        if !self.held.cells.is_empty() {
            value["left_out_cells"] = self.held.cells.iter().map(left_out_json).collect();
        }
        // Likewise only a run with such claims.
        if self.chosen > 0 {
            value["claims_on_chosen_values"] = json!(self.chosen);
        }
        // And only a run with several clocks.
        if !self.clocks.is_empty() {
            let clock = |(edge, n): &(String, u32)| json!({"edge": edge, "reset_edges": n});
            value["clocks"] = self.clocks.iter().map(clock).collect();
        }
        String::from_utf8_lossy(&canonical_bytes(&value)).into_owned()
    }
}

fn bit_json(b: &OutputBit) -> Value {
    json!({
        "port": b.port,
        "bit": b.bit,
        "status": b.status.as_str(),
        "cover": b.cover.as_str(),
        "x_steps": b.x_steps,
        "sim_steps": b.sim_steps,
    })
}

fn held_json(h: &Held) -> Value {
    json!({
        "constants": h.constants.iter().map(|c| json!({
            "port": c.port,
            "value": u8::from(c.value),
            "on": c.on.as_str(),
        })).collect::<Vec<Value>>(),
        "ignored_outputs": h.ignored_outputs,
        "free_impl_inputs": h.free_impl_inputs,
    })
}

fn left_out_json(c: &LeftOutCells) -> Value {
    json!({
        "side": c.side.as_str(),
        "kind": c.kind.as_str(),
        "cell": &*c.cell,
        "count": c.count,
    })
}

/// `a=1 (both sides), b=0 (impl)`: the held inputs for a message.
fn constants_text(h: &Held) -> String {
    h.constants
        .iter()
        .map(|c| {
            let on = match c.on {
                HeldOn::Both => "both sides",
                HeldOn::GoldOnly => "gold",
                HeldOn::ImplOnly => "impl",
            };
            format!("{}={} ({on})", c.port, u8::from(c.value))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn counts_json(c: &Counts) -> Value {
    json!({
        "outputs": c.outputs,
        "proved": c.proved,
        "different": c.different,
        "vacuous": c.vacuous,
        "undecided": c.undecided,
        "internal_errors": c.internal_errors,
        "refusals": c.refusals,
    })
}

fn hashes_json(pairs: &[(String, String)]) -> Value {
    let mut sorted: Vec<&(String, String)> = pairs.iter().collect();
    sorted.sort();
    Value::Array(
        sorted
            .into_iter()
            .map(|(name, hash)| json!({"name": name, "blake3": hash}))
            .collect(),
    )
}

/// A tool as the record names it: the file name of its pinned binary, its version and its
/// hash. The absolute path stays out of the record.
fn tool_json(t: &ToolIdentity) -> Value {
    let name = t
        .path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    json!({
        "name": name,
        "version": t.version,
        "blake3": t.blake3,
    })
}

/// `1 output bit`, `2 output bits`: the noun agrees with the count.
fn noun(n: u64, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// The bits of a status for the summary, joined with `, `. An undecided bit gives its reason.
fn bit_list(bits: &[OutputBit], status: RunStatus) -> String {
    bits.iter()
        .filter_map(|b| match (status, effective_status(b)) {
            (RunStatus::Different, BitStatus::Different)
            | (RunStatus::Vacuous, BitStatus::Vacuous) => Some(b.name()),
            (RunStatus::Undecided, BitStatus::Undecided) => {
                Some(format!("{} ({})", b.name(), reason(b)))
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The summary message: the status, the counts, and the bits of the status.
fn summary_message(v: &Verdict) -> String {
    let c = v.counts;
    let head = format!(
        "{}: {}, {} proved, {} different, {} vacuous, {} undecided, {}, {}",
        v.status.as_str(),
        noun(c.outputs, "output bit", "output bits"),
        c.proved,
        c.different,
        c.vacuous,
        c.undecided,
        noun(c.internal_errors, "internal error", "internal errors"),
        noun(c.refusals, "refusal", "refusals"),
    );
    let list = bit_list(&v.bits, v.status);
    let head = if list.is_empty() {
        head
    } else {
        format!("{head}: {list}")
    };
    let head = if v.chosen > 0 {
        format!(
            "{head}; {} on chosen values of undefined bits",
            noun(v.chosen, "claim rests", "claims rest")
        )
    } else {
        head
    };
    // The claim holds under the held inputs: the summary says so.
    if v.held.constants.is_empty() {
        head
    } else {
        format!("{head}; held constant: {}", constants_text(&v.held))
    }
}

/// The diagnostics of a verdict.
///
/// `n` and the singular or the plural form of the words that follow it.
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One summary (`EQV0001` to `EQV0005`, by status; none for an internal error), `EQV0012`
/// for zero output bits, and one `EQV0011` per bit whose x rate is above `x_rate_limit`,
/// given as numerator and denominator. A bit with no simulation steps has no rate and gives
/// no hint.
#[must_use]
pub fn diagnostics(verdict: &Verdict, x_rate_limit: (u64, u64)) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if let Some(code) = verdict.status.summary_code() {
        out.push(Diagnostic::new(code, summary_message(verdict)));
    }
    if verdict.bits.is_empty() {
        out.push(Diagnostic::new(
            EQV0012,
            "the top module has no output bit to compare",
        ));
    }
    let h = &verdict.held;
    if !h.constants.is_empty() {
        out.push(Diagnostic::new(
            EQV0028,
            format!(
                "{} held constant in every step: {}",
                counted(h.constants.len(), "input port is", "input ports are"),
                constants_text(h)
            ),
        ));
    }
    if !h.ignored_outputs.is_empty() {
        out.push(Diagnostic::new(
            EQV0029,
            format!(
                "{} not compared: {}",
                counted(
                    h.ignored_outputs.len(),
                    "output of impl only is",
                    "outputs of impl only are"
                ),
                h.ignored_outputs.join(", ")
            ),
        ));
    }
    if !h.free_impl_inputs.is_empty() {
        out.push(Diagnostic::new(
            EQV0030,
            format!(
                "{} and {}: {}",
                counted(
                    h.free_impl_inputs.len(),
                    "input of impl only is free",
                    "inputs of impl only are free"
                ),
                if h.free_impl_inputs.len() == 1 {
                    "no compared output depends on it"
                } else {
                    "no compared output depends on them"
                },
                h.free_impl_inputs.join(", ")
            ),
        ));
    }
    if !h.cells.is_empty() {
        let n: u64 = h.cells.iter().map(|c| c.count).sum();
        let rows: Vec<String> = { h.cells.iter() }
            .map(|c| {
                let (side, kind) = (c.side.as_str(), c.kind.as_str());
                format!("{} {} ({side}, {kind})", c.count, c.cell)
            })
            .collect();
        out.push(Diagnostic::new(
            EQV0042,
            format!(
                "{} left out of the check: {}",
                noun(n, "library cell is", "library cells are"),
                rows.join(", ")
            ),
        ));
    }
    let (num, den) = x_rate_limit;
    for b in &verdict.bits {
        // x / sim > num / den, without division or floats.
        let above = b.sim_steps > 0
            && u128::from(b.x_steps) * u128::from(den) > u128::from(num) * u128::from(b.sim_steps);
        if above {
            out.push(Diagnostic::new(
                EQV0011,
                format!(
                    "{}: x in {} of {} simulation steps, above the limit {}/{}",
                    b.name(),
                    b.x_steps,
                    b.sim_steps,
                    num,
                    den
                ),
            ));
        }
    }
    out
}

/// The resource figures and counts of a run. They go to `equiv/stats.json` only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stats {
    /// Peak resident memory of the run, if known.
    pub peak_rss_bytes: Option<u64>,
    /// SAT calls of the search.
    pub sat_calls: u64,
    /// Named sizes of the search (bads, candidate lemmas, kept lemmas, rounds), in the order
    /// they were measured.
    pub counts: Vec<(String, u64)>,
    /// The load average text of the host at the start of the run.
    pub load_average: String,
}

impl Stats {
    /// The canonical JSON of the stats.
    #[must_use]
    pub fn to_json(&self) -> String {
        let counts: Vec<Value> = self
            .counts
            .iter()
            .map(|(name, n)| json!({"name": name, "n": n}))
            .collect();
        let value = json!({
            "counts": counts,
            "peak_rss_bytes": self.peak_rss_bytes,
            "sat_calls": self.sat_calls,
            "load_average": self.load_average,
        });
        String::from_utf8_lossy(&canonical_bytes(&value)).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::codes::EQV0006;

    #[test]
    fn counts_use_the_singular_for_one() {
        assert_eq!(
            counted(1, "input port is", "input ports are"),
            "1 input port is"
        );
        assert_eq!(
            counted(2, "input port is", "input ports are"),
            "2 input ports are"
        );
        assert_eq!(counted(0, "output is", "outputs are"), "0 outputs are");
    }

    fn bit(port: &str, idx: &str, status: BitStatus, cover: CoverStatus) -> OutputBit {
        OutputBit {
            port: port.into(),
            bit: idx.into(),
            status,
            cover,
            x_steps: 0,
            sim_steps: 10,
        }
    }

    fn proved(port: &str) -> OutputBit {
        bit(port, "0", BitStatus::Proved, CoverStatus::Covered)
    }

    /// A verdict with no hashes, no tools and a full model.
    fn run(bits: Vec<OutputBit>, internal_errors: u64, refusals: u64) -> Verdict {
        Verdict::new(
            bits,
            internal_errors,
            refusals,
            false,
            vec![],
            vec![],
            vec![],
        )
    }

    fn codes_of(ds: &[Diagnostic]) -> Vec<String> {
        ds.iter().map(|d| d.code().as_str().to_owned()).collect()
    }

    #[test]
    fn precedence_order() {
        let order = [
            RunStatus::InternalError,
            RunStatus::Different,
            RunStatus::Vacuous,
            RunStatus::Refused,
            RunStatus::Undecided,
            RunStatus::Equivalent,
        ];
        for w in order.windows(2) {
            assert!(
                w[0].precedence() < w[1].precedence(),
                "{:?} vs {:?}",
                w[0],
                w[1]
            );
        }
        let d = bit("y", "0", BitStatus::Different, CoverStatus::Covered);
        let v = bit("z", "0", BitStatus::Vacuous, CoverStatus::Unreachable);
        let u = bit("w", "0", BitStatus::Undecided, CoverStatus::Open);
        assert_eq!(
            Verdict::status_from(&[d.clone(), v.clone(), u.clone()], 1, 1),
            RunStatus::InternalError
        );
        assert_eq!(
            Verdict::status_from(&[d.clone(), v.clone(), u.clone()], 0, 1),
            RunStatus::Different
        );
        assert_eq!(
            Verdict::status_from(&[v.clone(), u.clone()], 0, 1),
            RunStatus::Vacuous
        );
        assert_eq!(
            Verdict::status_from(std::slice::from_ref(&u), 0, 1),
            RunStatus::Refused
        );
        assert_eq!(Verdict::status_from(&[u], 0, 0), RunStatus::Undecided);
        assert_eq!(
            Verdict::status_from(&[proved("a")], 0, 0),
            RunStatus::Equivalent
        );
    }

    #[test]
    fn zero_output_bits_is_refused() {
        assert_eq!(Verdict::status_from(&[], 0, 0), RunStatus::Refused);
        let v = run(vec![], 0, 0);
        assert_eq!(v.status(), RunStatus::Refused);
        let ds = diagnostics(&v, (1, 4));
        assert_eq!(codes_of(&ds), ["EQV0005", "EQV0012"]);
        assert_eq!(
            ds[0].message,
            "refused: 0 output bits, 0 proved, 0 different, 0 vacuous, 0 undecided, \
             0 internal errors, 0 refusals"
        );
        let no_bits = ds.iter().find(|d| d.code() == EQV0012).unwrap();
        assert_eq!(
            no_bits.message,
            "the top module has no output bit to compare"
        );
    }

    #[test]
    fn x_rate_above_limit_warns() {
        let mut hot = proved("y");
        hot.bit = "3".into();
        hot.x_steps = 5; // 5/10 > 1/4
        let mut edge = proved("z"); // 2/8 == 1/4: not above
        edge.x_steps = 2;
        edge.sim_steps = 8;
        let cold = proved("w");
        let v = run(vec![hot, edge, cold], 0, 0);
        let ds = diagnostics(&v, (1, 4));
        let warns: Vec<&Diagnostic> = ds.iter().filter(|d| d.code() == EQV0011).collect();
        assert_eq!(warns.len(), 1, "{ds:?}");
        assert_eq!(
            warns[0].message,
            "y[3]: x in 5 of 10 simulation steps, above the limit 1/4"
        );
        assert_eq!(codes_of(&ds), ["EQV0001", "EQV0011"]);
    }

    #[test]
    fn x_rate_without_steps_is_silent() {
        let mut b = proved("y");
        b.x_steps = 3;
        b.sim_steps = 0;
        let v = run(vec![b], 0, 0);
        assert_eq!(codes_of(&diagnostics(&v, (0, 1))), ["EQV0001"]);
    }

    #[test]
    fn one_different_bit_makes_different() {
        let bits = vec![
            proved("a"),
            bit("b", "0", BitStatus::Different, CoverStatus::Covered),
            proved("c"),
        ];
        assert_eq!(Verdict::status_from(&bits, 0, 0), RunStatus::Different);
        let v = run(bits, 0, 0);
        assert_eq!(v.counts().proved, 2);
        assert_eq!(v.counts().different, 1);
        let ds = diagnostics(&v, (1, 1));
        assert_eq!(codes_of(&ds), ["EQV0002"]);
        assert_eq!(
            ds[0].message,
            "different: 3 output bits, 2 proved, 1 different, 0 vacuous, 0 undecided, \
             0 internal errors, 0 refusals: b[0]"
        );
    }

    #[test]
    fn uncovered_bit_blocks_equivalent() {
        // A proved bit whose cover target is open is undecided, with its reason.
        let bits = vec![
            proved("a"),
            bit("b", "0", BitStatus::Proved, CoverStatus::Open),
        ];
        assert_eq!(Verdict::status_from(&bits, 0, 0), RunStatus::Undecided);
        let v = run(bits, 0, 0);
        assert_eq!(v.bits()[1].status, BitStatus::Undecided);
        assert_eq!(v.counts().proved, 1);
        assert_eq!(v.counts().undecided, 1);
        let ds = diagnostics(&v, (1, 1));
        assert_eq!(codes_of(&ds), ["EQV0004"]);
        assert_eq!(
            ds[0].message,
            "undecided: 2 output bits, 1 proved, 0 different, 0 vacuous, 1 undecided, \
             0 internal errors, 0 refusals: b[0] (cover open)"
        );
        let all = vec![proved("a"), proved("b")];
        assert_eq!(Verdict::status_from(&all, 0, 0), RunStatus::Equivalent);
    }

    #[test]
    fn unreachable_bit_is_vacuous() {
        // Proved with its cover target proved unreachable is vacuous, not undecided.
        let bits = vec![
            proved("a"),
            bit("c", "0", BitStatus::Proved, CoverStatus::Unreachable),
        ];
        assert_eq!(Verdict::status_from(&bits, 0, 0), RunStatus::Vacuous);
        let v = run(bits, 0, 0);
        assert_eq!(v.bits()[1].status, BitStatus::Vacuous);
        assert_eq!(v.counts().vacuous, 1);
        assert_eq!(v.counts().undecided, 0);
        let ds = diagnostics(&v, (1, 1));
        assert_eq!(codes_of(&ds), ["EQV0003"]);
        assert_eq!(
            ds[0].message,
            "vacuous: 2 output bits, 1 proved, 0 different, 1 vacuous, 0 undecided, \
             0 internal errors, 0 refusals: c[0]"
        );
    }

    #[test]
    fn record_never_says_proved_for_an_unproved_bit() {
        let open = run(
            vec![bit("b", "0", BitStatus::Proved, CoverStatus::Open)],
            0,
            0,
        );
        let text = open.to_canonical_json();
        assert!(text.contains(r#""status":"undecided""#), "{text}");
        assert!(!text.contains(r#""status":"proved""#), "{text}");
        let unreach = run(
            vec![bit("c", "0", BitStatus::Proved, CoverStatus::Unreachable)],
            0,
            0,
        );
        let text = unreach.to_canonical_json();
        assert!(text.contains(r#""status":"vacuous""#), "{text}");
        assert!(!text.contains(r#""status":"proved""#), "{text}");
    }

    #[test]
    fn partial_result_has_no_proved_bits() {
        let v = Verdict::new(
            vec![proved("a"), proved("c")],
            0,
            0,
            true,
            vec![],
            vec![],
            vec![],
        );
        assert!(v.bits().iter().all(|b| b.status != BitStatus::Proved));
        assert_eq!(v.status(), RunStatus::Undecided);

        let mixed = Verdict::new(
            vec![
                proved("a"),
                bit("b", "0", BitStatus::Different, CoverStatus::Covered),
            ],
            0,
            0,
            true,
            vec![],
            vec![],
            vec![],
        );
        assert_eq!(mixed.bits()[0].status, BitStatus::Undecided);
        assert_eq!(mixed.bits()[1].status, BitStatus::Different);
        assert_eq!(mixed.status(), RunStatus::Different);
    }

    #[test]
    fn summary_code_matches_status() {
        let cases: [(Vec<OutputBit>, u64, u64, &str, &str); 5] = [
            (
                vec![proved("a")],
                0,
                0,
                "EQV0001",
                "equivalent: 1 output bit, 1 proved, 0 different, 0 vacuous, 0 undecided, \
                 0 internal errors, 0 refusals",
            ),
            (
                vec![bit("b", "0", BitStatus::Different, CoverStatus::Covered)],
                0,
                0,
                "EQV0002",
                "different: 1 output bit, 0 proved, 1 different, 0 vacuous, 0 undecided, \
                 0 internal errors, 0 refusals: b[0]",
            ),
            (
                vec![bit("v", "0", BitStatus::Vacuous, CoverStatus::Unreachable)],
                0,
                0,
                "EQV0003",
                "vacuous: 1 output bit, 0 proved, 0 different, 1 vacuous, 0 undecided, \
                 0 internal errors, 0 refusals: v[0]",
            ),
            (
                vec![bit("u", "0", BitStatus::Undecided, CoverStatus::Open)],
                0,
                0,
                "EQV0004",
                "undecided: 1 output bit, 0 proved, 0 different, 0 vacuous, 1 undecided, \
                 0 internal errors, 0 refusals: u[0] (cover open)",
            ),
            (
                vec![proved("a")],
                0,
                1,
                "EQV0005",
                "refused: 1 output bit, 1 proved, 0 different, 0 vacuous, 0 undecided, \
                 0 internal errors, 1 refusal",
            ),
        ];
        for (bits, internal, refusals, code, message) in cases {
            let v = run(bits, internal, refusals);
            let ds = diagnostics(&v, (1, 1));
            assert_eq!(ds[0].code().as_str(), code, "{:?}", v.status());
            assert_eq!(ds[0].message, message);
        }
        let v = run(vec![proved("a")], 1, 0);
        assert_eq!(v.status(), RunStatus::InternalError);
        let ds = diagnostics(&v, (1, 1));
        assert!(
            ds.iter()
                .all(|d| d.code() != EQV0001 && d.code() != EQV0005),
            "{ds:?}"
        );
        assert!(
            ds.iter()
                .all(|d| d.code() != EQV0006 && d.code() != EQV0002)
        );
    }

    #[test]
    fn canonical_json_is_stable() {
        let mut b = proved("a");
        b.x_steps = 1;
        let tool = ToolIdentity {
            path: PathBuf::from("/opt/bin/slang"),
            version: "slang 1".into(),
            blake3: "cc".into(),
        };
        let one = Verdict::new(
            vec![b.clone()],
            0,
            0,
            false,
            vec![("rtl".into(), "aa".into()), ("gold".into(), "bb".into())],
            vec![],
            vec![tool.clone()],
        );
        let two = Verdict::new(
            vec![b],
            0,
            0,
            false,
            vec![("gold".into(), "bb".into()), ("rtl".into(), "aa".into())],
            vec![],
            vec![tool],
        );
        let expected = concat!(
            r#"{"bits":[{"bit":"0","cover":"covered","port":"a","sim_steps":10,"status":"proved","x_steps":1}],"#,
            r#""counts":{"different":0,"internal_errors":0,"outputs":1,"proved":1,"refusals":0,"undecided":0,"vacuous":0},"#,
            r#""input_hashes":[{"blake3":"bb","name":"gold"},{"blake3":"aa","name":"rtl"}],"#,
            r#""model_hashes":[],"status":"equivalent","#,
            r#""tools":[{"blake3":"cc","name":"slang","version":"slang 1"}]}"#,
        );
        assert_eq!(one.to_canonical_json(), expected);
        assert_eq!(two.to_canonical_json(), expected);
    }

    #[test]
    fn verdict_json_has_no_times_and_no_paths() {
        let tool = ToolIdentity {
            path: PathBuf::from("/opt/bin/slang"),
            version: "slang 1".into(),
            blake3: "cc".into(),
        };
        let v = Verdict::new(vec![proved("a")], 0, 0, false, vec![], vec![], vec![tool]);
        let text = v.to_canonical_json();
        assert!(!text.contains('.'), "{text}");
        assert!(!text.contains('/'), "absolute path in {text}");
        assert!(!text.contains("/opt"), "{text}");
        assert!(text.contains(r#""name":"slang""#), "{text}");
        let parsed: Value = serde_json::from_str(&text).unwrap();
        let mut keys = Vec::new();
        collect_keys(&parsed, &mut keys);
        for k in &keys {
            for bad in ["time", "ms", "rss", "memory", "wall", "load", "path"] {
                assert!(!k.contains(bad), "key {k} in {text}");
            }
        }
    }

    fn collect_keys(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, val) in m {
                    out.push(k.clone());
                    collect_keys(val, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| collect_keys(x, out)),
            _ => {}
        }
    }

    #[test]
    fn stats_json_holds_counts_and_resources() {
        let s = Stats {
            peak_rss_bytes: None,
            sat_calls: 3,
            counts: vec![("lemmas".into(), 7)],
            load_average: "0.50 0.40 0.30".into(),
        };
        assert_eq!(
            s.to_json(),
            r#"{"counts":[{"n":7,"name":"lemmas"}],"load_average":"0.50 0.40 0.30","peak_rss_bytes":null,"sat_calls":3}"#
        );
    }
}
