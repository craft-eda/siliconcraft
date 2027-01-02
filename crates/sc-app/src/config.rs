//! Identity, step hashes and the `config.lock` and `config.local` files.
//!
//! The hash of a step covers its input hash, its command, its path and the canonical step
//! key: the declared semantic knobs, `run.seed`, `diag.*`, params, hooks and digests of the
//! declared input files. The chain depends only on inputs, so it is known before any step
//! runs.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::ErrorKind;

use craft_api::diag::Diagnostic;
use craft_api::json::canonical_bytes;
use craft_api::knob::{KnobValue, KnobValues};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::codes;
use crate::flow::{Flow, Hook, Step};
use crate::param_path::values;
use crate::registry::Registry;
use crate::resolve::{Resolution, reads};
use craft_cmd_base::BuildId;
use craft_db::checkpoint::{CheckpointHash, StepKey};
use craft_worker::Workers;

/// The tuple that, with the inputs, knobs and seed, fixes the deterministic outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Identity {
    /// The tool version, the build id.
    pub tool: String,
    /// The CPU architecture the tool was built for.
    pub arch: String,
    /// The instruction set level the tool was built for.
    pub isa: String,
    /// The pinned workers: name to `<version> blake3:<hex>`.
    pub workers: BTreeMap<String, String>,
}

impl Identity {
    /// The identity of this binary with the worker pins of the run.
    #[must_use]
    pub fn new(build: &BuildId, workers: &Workers) -> Identity {
        Identity {
            tool: build.text.clone(),
            arch: std::env::consts::ARCH.to_owned(),
            isa: isa().to_owned(),
            workers: workers.identity(),
        }
    }
}

/// The instruction set level of this build: an x86-64 level, or the architecture name.
fn isa() -> &'static str {
    if !cfg!(target_arch = "x86_64") {
        return std::env::consts::ARCH;
    }
    if cfg!(all(
        target_feature = "avx512f",
        target_feature = "avx512bw",
        target_feature = "avx512cd",
        target_feature = "avx512dq",
        target_feature = "avx512vl"
    )) {
        "x86-64-v4"
    } else if cfg!(all(
        target_feature = "avx2",
        target_feature = "bmi2",
        target_feature = "fma"
    )) {
        "x86-64-v3"
    } else if cfg!(all(target_feature = "sse4.2", target_feature = "popcnt")) {
        "x86-64-v2"
    } else {
        "x86-64"
    }
}

/// The resolved semantic knobs a step can read: those in the namespaces of its command
/// and hook commands, plus `run.seed` and `diag.*`. `v` holds the knob values of the step.
#[must_use]
pub fn step_knobs(reg: &Registry, step: &Step, v: &KnobValues) -> BTreeMap<String, KnobValue> {
    v.iter()
        .filter(|(n, _)| {
            reg.knob(n)
                .is_some_and(|d| d.class.is_semantic() && reads(reg, step, n))
        })
        .map(|(n, x)| (n.clone(), x.clone()))
        .collect()
}

/// The knobs of `knobs` (those of [`step_knobs`] for the values `v`) that were given a value equal
/// to their default, in name order. A command may act on whether a knob was given
/// (`KnobValues::is_given`), and only here do the values not show it: any other given value
/// differs from the default.
#[must_use]
pub fn given_at_default(
    reg: &Registry,
    knobs: &BTreeMap<String, KnobValue>,
    v: &KnobValues,
) -> Vec<String> {
    knobs
        .iter()
        .filter(|(n, x)| v.is_given(n) && reg.knob(n).is_some_and(|d| d.default == **x))
        .map(|(n, _)| n.clone())
        .collect()
}

/// A command run by a step: the step command or a hook command, with its key prefix.
pub(crate) struct Part<'a> {
    /// `step`, `pre<i>` or `post<i>`.
    pub(crate) place: String,
    pub(crate) command: &'a str,
    params: Option<&'a Map<String, Value>>,
}

impl<'a> Part<'a> {
    pub(crate) fn param(&self, name: &str) -> Option<&'a Value> {
        self.params.and_then(|m| m.get(name))
    }

    /// The whole params object of the command; empty when it has none.
    pub(crate) fn params_value(&self) -> Value {
        Value::Object(self.params.cloned().unwrap_or_default())
    }
}

fn hook_parts<'a>(name: &str, hooks: &'a [Hook], out: &mut Vec<Part<'a>>) {
    for (k, h) in hooks.iter().enumerate() {
        if let Hook::Command { command, params } = h {
            out.push(Part {
                place: format!("{name}{k}"),
                command,
                params: Some(params),
            });
        }
    }
}

/// The commands of a step in run order: pre hooks, the step command, post hooks.
pub(crate) fn parts(step: &Step) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    hook_parts("pre", &step.pre, &mut out);
    out.push(Part {
        place: "step".to_owned(),
        command: &step.command,
        params: step.params.as_object(),
    });
    hook_parts("post", &step.post, &mut out);
    out
}

/// The paths of the declared output params of one command run.
fn part_outputs<'a>(reg: &Registry, part: &Part<'a>) -> Vec<&'a str> {
    let mut out = Vec::new();
    if let Some(cmd) = reg.command(part.command) {
        for name in cmd.meta().outputs {
            out.extend(values(part.params, name).map(|d| d.0).unwrap_or_default());
        }
    }
    out
}

/// The paths of the declared output params of `step`.
fn outputs<'a>(reg: &Registry, step: &'a Step) -> Vec<&'a str> {
    parts(step)
        .iter()
        .flat_map(|p| part_outputs(reg, p))
        .collect()
}

/// The steps on the input chain of step `i`, without `i`.
pub(crate) fn ancestors(flow: &Flow, i: usize) -> Vec<usize> {
    std::iter::successors(flow.steps[i].input, |&j| flow.steps[j].input).collect()
}

/// The latest enabled step on the input chain of step `i` that declares `path` as an
/// output. Disabled steps on the chain are passed through and never produce.
///
/// Every other enabled step that declares `path`, earlier or later in the file, is an
/// error, unless it is a descendant of `i` (that is `APP0305`, see
/// [`check_not_rewritten`]).
///
/// # Errors
/// `APP0303` if an enabled step off the chain declares `path` too.
fn producer(
    reg: &Registry,
    flow: &Flow,
    i: usize,
    path: &str,
) -> Result<Option<usize>, Diagnostic> {
    let chain = ancestors(flow, i);
    let mut found = None;
    for j in (0..flow.steps.len()).filter(|&j| {
        j != i && flow.steps[j].enabled && outputs(reg, &flow.steps[j]).contains(&path)
    }) {
        if chain.contains(&j) {
            found = Some(j);
        } else if !ancestors(flow, j).contains(&i) {
            return Err(Diagnostic::new(
                codes::INPUT_OTHER_BRANCH,
                format!(
                    "step `{}` reads `{path}`, which step `{}` on another branch writes",
                    flow.steps[i].path.as_str(),
                    flow.steps[j].path.as_str()
                ),
            )
            .with_step(Some(flow.steps[i].path.as_str().to_owned())));
        }
    }
    Ok(found)
}

fn hex_text(hash: blake3::Hash) -> String {
    craft_core::digest::blake3_text(hash.as_bytes())
}

fn blake3_text(bytes: &[u8]) -> String {
    craft_core::digest::blake3_bytes(bytes)
}

/// The digest of one input file: the body digest of a `.sclib` (read from its header
/// only), the blake3 of the bytes of any other file.
fn file_digest(path: &str, step: &str, param: &str) -> Result<String, Diagnostic> {
    let in_step = |d: Diagnostic| d.with_step(Some(step.to_owned()));
    let mut file = File::open(path).map_err(|e| {
        in_step(if e.kind() == ErrorKind::NotFound {
            Diagnostic::new(
                codes::INPUT_MISSING,
                format!("step `{step}`: input file `{path}` of param `{param}` does not exist"),
            )
        } else {
            read_error(path, &e)
        })
    })?;
    if std::path::Path::new(path)
        .extension()
        .is_some_and(|e| e == "sclib")
    {
        let digest = craft_db::library::format::body_digest(&mut file)
            .map_err(|e| in_step(read_error(path, &e)))?
            .map_err(|e| in_step(Diagnostic::from(e)))?;
        return Ok(hex_text(blake3::Hash::from_bytes(digest)));
    }
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(&mut file)
        .map_err(|e| in_step(read_error(path, &e)))?;
    Ok(hex_text(hasher.finalize()))
}

fn read_error(path: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(craft_format::IO0002, format!("cannot read `{path}`: {e}"))
}

/// Where the content of an input path comes from.
enum Source {
    /// An earlier command of the same step (`step`, `pre<i>` or `post<i>`) writes it.
    SameStep(String),
    /// An enabled step on the input chain writes it.
    Step(usize),
    /// Nobody writes it: the file is read.
    File,
}

/// A file that step `i` reads (a plain input or one made by an earlier step) must not be written by the same step (at or
/// after the reader, given as `from`) or by a later step on its chain: the next run would
/// read other content and get another hash.
///
/// # Errors
/// `APP0305` if `path` is written there.
fn check_not_rewritten(
    reg: &Registry,
    flow: &Flow,
    i: usize,
    from: &[Part<'_>],
    path: &str,
) -> Result<(), Diagnostic> {
    let name = flow.steps[i].path.as_str();
    let later = (i + 1..flow.steps.len()).find(|&j| {
        flow.steps[j].enabled
            && ancestors(flow, j).contains(&i)
            && outputs(reg, &flow.steps[j]).contains(&path)
    });
    let writer = if from.iter().any(|p| part_outputs(reg, p).contains(&path)) {
        Some(name)
    } else {
        later.map(|j| flow.steps[j].path.as_str())
    };
    match writer {
        Some(w) => Err(Diagnostic::new(
            codes::INPUT_REWRITTEN,
            format!("step `{name}` reads `{path}`, which step `{w}` also writes"),
        )
        .with_step(Some(name.to_owned()))),
        None => Ok(()),
    }
}

/// One input param of one command run of a step.
struct InputRef {
    /// `<where>.<param>`.
    key: String,
    param: String,
    /// True if the param is a list.
    list: bool,
    items: Vec<(String, Source)>,
}

/// The input params of step `i` with the source of each path, in run order.
fn input_refs(reg: &Registry, flow: &Flow, i: usize) -> Result<Vec<InputRef>, Diagnostic> {
    let step = &flow.steps[i];
    let all = parts(step);
    let mut refs = Vec::new();
    for (k, part) in all.iter().enumerate() {
        let Some(cmd) = reg.command(part.command) else {
            continue;
        };
        for param in cmd.meta().inputs {
            let Some((found, list)) = values(part.params, param) else {
                continue;
            };
            let mut items = Vec::new();
            for path in found {
                let writer = all[..k]
                    .iter()
                    .rev()
                    .find(|w| part_outputs(reg, w).contains(&path));
                let source = if let Some(w) = writer {
                    Source::SameStep(w.place.clone())
                } else {
                    let made_by = producer(reg, flow, i, path)?;
                    check_not_rewritten(reg, flow, i, &all[k..], path)?;
                    made_by.map_or(Source::File, Source::Step)
                };
                items.push((path.to_owned(), source));
            }
            refs.push(InputRef {
                key: format!("{}.{param}", part.place),
                param: (*param).to_owned(),
                list,
                items,
            });
        }
    }
    Ok(refs)
}

/// The input digests of step `i`: a JSON object keyed `<where>.<param>`.
///
/// A path that an earlier command of the same step writes (pre hooks, then the command,
/// then post hooks) is not read: its entry is `self:<where>` of the writer. A path that an
/// enabled step on the input chain declares as an output is not read either: its entry is
/// `step:<producer path>:<producer hash>`, because the hash of the producer covers the
/// file. `hashes` must hold the hash of every such producer. A `.sclib` file gives its
/// body digest as `blake3:<hex>`, any other file the blake3 of its bytes.
///
/// # Errors
/// `APP0301` for a missing file, `APP0303` for a path that a step off the chain
/// writes (earlier or later), `APP0305` for a path that the step or a later step on its chain
/// writes again, `APP0304` for a producer without a hash, `IO0002` for another read error, an
/// `SCL` code for a bad `.sclib` header.
pub fn input_digests(
    reg: &Registry,
    flow: &Flow,
    i: usize,
    hashes: &[Option<CheckpointHash>],
) -> Result<Value, Diagnostic> {
    let name = flow.steps[i].path.as_str();
    let mut out = Map::new();
    for r in input_refs(reg, flow, i)? {
        let mut items = Vec::new();
        for (path, source) in &r.items {
            items.push(Value::String(match source {
                Source::SameStep(place) => format!("self:{place}"),
                Source::Step(j) => {
                    let h = hashes.get(*j).copied().flatten().ok_or_else(|| {
                        Diagnostic::new(
                            codes::HASH_MISSING,
                            format!(
                                "step `{name}` reads a file made by step `{}`, which has no hash",
                                flow.steps[*j].path.as_str()
                            ),
                        )
                        .with_step(Some(name.to_owned()))
                    })?;
                    format!("step:{}:{h}", flow.steps[*j].path.as_str())
                }
                Source::File => file_digest(path, name, &r.param)?,
            }));
        }
        let value = if r.list {
            Value::Array(items)
        } else {
            items.pop().unwrap_or(Value::Null)
        };
        out.insert(r.key, value);
    }
    Ok(Value::Object(out))
}

/// The params of a command run as the key holds them: without the declared input paths. The
/// content of each of those files is in the input digests, so the key does not depend on where the
/// file is (a checkout, a run folder): the same content at another path is the same input.
fn key_params(reg: &Registry, command: &str, params: &Value) -> Value {
    let mut out = params.clone();
    if let Some(cmd) = reg.command(command) {
        for spec in cmd.meta().inputs {
            crate::param_path::remove(&mut out, spec);
        }
    }
    out
}

fn hook_json(reg: &Registry, h: &Hook) -> Value {
    match h {
        Hook::Command { command, params } => {
            json!({"command": command, "params": key_params(reg, command, &json!(params))})
        }
        Hook::Python { python } => json!({"python": python}),
    }
}

/// The canonical bytes of the key of a step: its knobs, params, hooks and input digests.
/// Params, hooks and input files change the outputs too, so they ride along with the knobs.
/// `given` names the knobs given at their default ([`given_at_default`]).
#[must_use]
pub fn step_key_bytes(
    reg: &Registry,
    step: &Step,
    knobs: &BTreeMap<String, KnobValue>,
    given: &[String],
    inputs: &Value,
) -> Vec<u8> {
    let mut key = json!({
        "inputs": inputs,
        "knobs": knobs,
        "params": key_params(reg, &step.command, &step.params),
        "post": step.post.iter().map(|h| hook_json(reg, h)).collect::<Vec<_>>(),
        "pre": step.pre.iter().map(|h| hook_json(reg, h)).collect::<Vec<_>>(),
    });
    // The field exists only for a step with a `pipeline` key (also one that spells out the
    // default), so a flow without the key keeps its hashes. The text is the canonical one,
    // printed from the checked option values.
    if let (Some(text), Some(map)) = (&step.pipeline, key.as_object_mut()) {
        map.insert("pipeline".to_owned(), Value::String(text.clone()));
    }
    // As above: a flow that gives no knob at its default keeps its hashes.
    if !given.is_empty()
        && let Some(map) = key.as_object_mut()
    {
        map.insert("given".to_owned(), json!(given));
    }
    canonical_bytes(&key)
}

/// The canonical pipeline of a step when it differs from the default pipeline of its command.
/// The record of a run names a pipeline only then, so the records of today stay as they are.
#[must_use]
pub fn non_default_pipeline(step: &Step) -> Option<String> {
    let text = step.pipeline.as_ref()?;
    (crate::pipeline::default_text(&step.command, &step.params).as_deref() != Some(text))
        .then(|| text.clone())
}

/// The checkpoint hash and the input digests of the steps of a flow, by step index.
/// An entry is `None` for a step that was not needed. A disabled step has a hash (that of
/// its input) and no digests.
#[derive(Debug, Clone, PartialEq)]
pub struct StepHashes {
    /// The checkpoint hash of each step.
    pub hashes: Vec<Option<CheckpointHash>>,
    /// The input digests of each enabled step.
    pub inputs: Vec<Option<Value>>,
}

/// The hashes of the `needed` steps and their input chains, in file order. A producer is
/// always on the input chain of its reader. A disabled step keeps the hash of its input
/// and its files are not read, so a child of a disabled step is hashed as if the disabled
/// step were absent.
///
/// # Errors
/// The errors of [`input_digests`].
pub fn step_hashes(
    reg: &Registry,
    flow: &Flow,
    res: &Resolution,
    needed: &[usize],
) -> Result<StepHashes, Diagnostic> {
    step_hashes_seeded(reg, flow, res, needed, CheckpointHash::root(b"empty"))
}

pub(crate) fn step_hashes_seeded(
    reg: &Registry,
    flow: &Flow,
    res: &Resolution,
    needed: &[usize],
    root: CheckpointHash,
) -> Result<StepHashes, Diagnostic> {
    let n = flow.steps.len();
    let mut marked = vec![false; n];
    for &i in needed {
        marked[i] = true;
    }
    for i in (0..n).rev() {
        if !marked[i] {
            continue;
        }
        if let Some(p) = flow.steps[i].input {
            marked[p] = true;
        }
    }
    let mut out = StepHashes {
        hashes: vec![None; n],
        inputs: vec![None; n],
    };
    for i in (0..n).filter(|&i| marked[i]) {
        let step = &flow.steps[i];
        let input = match step.input {
            Some(p) => out.hashes[p].unwrap_or_else(|| CheckpointHash::root(b"empty")),
            None => root,
        };
        if !step.enabled {
            out.hashes[i] = Some(input);
            continue;
        }
        let values = res.for_step(reg, flow, i);
        let knobs = step_knobs(reg, step, &values);
        let given = given_at_default(reg, &knobs, &values);
        let inputs = input_digests(reg, flow, i, &out.hashes)?;
        let key = step_key_bytes(reg, step, &knobs, &given, &inputs);
        out.hashes[i] = Some(CheckpointHash::step(&StepKey {
            input,
            command: &step.command,
            step_path: step.path.as_str(),
            knobs: &key,
        }));
        out.inputs[i] = Some(inputs);
    }
    Ok(out)
}

/// One step in `config.lock`.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct StepLock {
    /// The command of the step.
    pub command: String,
    /// The checkpoint hash of the step.
    pub hash: String,
    /// The resolved semantic knobs of the step.
    pub knobs: BTreeMap<String, KnobValue>,
    /// The knobs of the step that were given a value equal to their default, only when there
    /// are some: the hash of the step differs from that of a step that does not give them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub given: Vec<String>,
    /// The canonical pipeline of the step, only when it differs from the default pipeline of
    /// its command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    /// The digests of the input files: a JSON object keyed `<where>.<param>`. Each value is a
    /// digest string, or a list of them for a list parameter.
    pub inputs: Value,
}

/// The `config.lock` file: what fixes the deterministic outputs of a run.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ConfigLock {
    /// The format version of this file.
    pub format: u32,
    /// The hash of this file with this field empty.
    pub hash: String,
    /// The hash of the knob schema.
    pub schema: String,
    /// The identity of the tool.
    pub identity: Identity,
    /// The semantic knob values of the run.
    pub knobs: BTreeMap<String, KnobValue>,
    /// The enabled selected steps by path.
    pub steps: BTreeMap<String, StepLock>,
}

/// The `config.local` file: knobs that do not change results.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct ConfigLocal {
    /// The non-semantic knob values of the run.
    pub knobs: BTreeMap<String, KnobValue>,
}

/// Builds `config.lock` for the selected `steps`. Disabled steps are left out.
///
/// # Errors
/// `APP0304` if a selected enabled step has no hash in `hashes`.
///
/// # Panics
/// Never: the lock holds only strings, numbers and maps with string keys.
pub fn config_lock(
    reg: &Registry,
    flow: &Flow,
    steps: &[usize],
    res: &Resolution,
    hashes: &StepHashes,
    identity: &Identity,
) -> Result<ConfigLock, Diagnostic> {
    let mut lock = ConfigLock {
        format: 1,
        hash: String::new(),
        schema: reg.schema_hash(),
        identity: identity.clone(),
        knobs: res.semantic(reg, res.global()),
        steps: BTreeMap::new(),
    };
    for &i in steps {
        let step = &flow.steps[i];
        if !step.enabled {
            continue;
        }
        let (Some(h), Some(inputs)) = (hashes.hashes[i], &hashes.inputs[i]) else {
            return Err(Diagnostic::new(
                codes::HASH_MISSING,
                format!(
                    "step `{}` is selected but has no hash for the lock",
                    step.path.as_str()
                ),
            )
            .with_step(Some(step.path.as_str().to_owned())));
        };
        let values = res.for_step(reg, flow, i);
        let knobs = step_knobs(reg, step, &values);
        lock.steps.insert(
            step.path.as_str().to_owned(),
            StepLock {
                command: step.command.clone(),
                hash: h.to_string(),
                given: given_at_default(reg, &knobs, &values),
                knobs,
                pipeline: non_default_pipeline(step),
                inputs: inputs.clone(),
            },
        );
    }
    #[allow(
        clippy::expect_used,
        reason = "the lock holds only strings, numbers and maps with string keys"
    )]
    let value = serde_json::to_value(&lock).expect("config.lock serialises to JSON");
    lock.hash = blake3_text(&canonical_bytes(&value));
    Ok(lock)
}

/// Builds `config.local`: the non-semantic knobs at run level.
#[must_use]
pub fn config_local(reg: &Registry, res: &Resolution) -> ConfigLocal {
    ConfigLocal {
        knobs: res
            .global()
            .iter()
            .filter(|(n, _)| reg.knob(n).is_some_and(|d| !d.class.is_semantic()))
            .map(|(n, x)| (n.clone(), x.clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::knob::Knobs;
    use craft_db::library::{DelayKind, Library, Meta, encode};
    use craft_kernel::Ctx;
    use serde::Deserialize;

    use super::*;
    use crate::knobs::{DiagKnobs, RunKnobs};
    use crate::resolve::resolve;
    use craft_cmd_base::parse_set;

    craft_api::knobs! {
        /// Demo knobs.
        pub struct DemoKnobs in "demo" {
            /// Density.
            density: f64 = 0.7, range(0.0, 1.0), proposed, experimental, semantic;
            /// Threads.
            threads: i64 = 1, range(0, 64), proposed, experimental, non_semantic;
        }
    }

    craft_api::knobs! {
        /// Other knobs.
        pub struct OtherKnobs in "other" {
            /// X.
            x: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// Timing repair knobs.
        pub struct OptTimingKnobs in "opt.repair_timing" {
            /// Margin.
            margin: i64 = 0, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// A knob of the placed restructuring.
        pub struct OptRestructureBand in "opt.restructure" {
            /// Band.
            band: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// A knob of the area recovery.
        pub struct OptRecoveryPasses in "opt.recovery" {
            /// Passes.
            passes: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// A knob that a later build adds to the namespace of the timing repair.
        pub struct OptTimingNew in "opt.repair_timing" {
            /// Fresh.
            fresh: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// Design rule knobs.
        pub struct OptDesignKnobs in "opt.repair_design" {
            /// Slew.
            slew: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// Design rule knobs of a build that changed the default.
        pub struct OptDesignKnobs2 in "opt.repair_design" {
            /// Slew.
            slew: i64 = 2, range(0, 9), proposed, experimental, semantic;
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct Paths {
        /// The phases of an `optimize` step.
        phases: Option<Vec<String>>,
        /// A path.
        path: Option<String>,
        /// Paths.
        files: Option<Vec<String>>,
        /// An output path.
        out: Option<String>,
    }

    struct Cmd(
        &'static str,
        &'static [&'static str],
        &'static [&'static str],
    );

    impl Command<Ctx> for Cmd {
        type Params = Paths;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                self.0,
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                if self.0 == "other.run" {
                    &["other"]
                } else if self.0 == "demo.run" {
                    &["demo"]
                } else if self.0 == "optimize" {
                    &["opt"]
                } else {
                    &[]
                },
                self.1,
            )
            .with_stub_help()
            .with_outputs(self.2)
            .with_plain_strings(&["path", "files", "out", "phases"])
        }

        fn run(&self, _: &mut Ctx, p: Paths) -> Result<(), Diagnostic> {
            drop((p.path, p.files, p.out, p.phases));
            Ok(())
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct Design {
        sdc: Option<String>,
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct Lib {
        path: String,
        corner: String,
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct Dump {
        path: String,
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct NestedParams {
        /// The design.
        design: Option<Design>,
        /// The libraries.
        libs: Option<Vec<Lib>>,
        /// The dumps.
        dumps: Vec<Dump>,
    }

    /// Reads `design.sdc` and `libs[].path`, writes `dumps[].path`.
    struct NestedCmd;

    impl Command<Ctx> for NestedCmd {
        type Params = NestedParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "t.nested",
                "A test command with nested file params.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &["design.sdc", "libs[].path"],
            )
            .with_stub_help()
            .with_outputs(&["dumps[].path"])
            .with_plain_strings(&["libs[].corner"])
        }

        fn run(&self, _: &mut Ctx, p: NestedParams) -> Result<(), Diagnostic> {
            drop((
                p.design.map(|d| d.sdc),
                p.libs
                    .iter()
                    .flatten()
                    .map(|l| l.path.len() + l.corner.len())
                    .sum::<usize>(),
                p.dumps.iter().map(|d| d.path.len()).sum::<usize>(),
            ));
            Ok(())
        }
    }

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add(Box::new(NestedCmd));
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(DemoKnobs::defs());
        r.add_knobs(OtherKnobs::defs());
        r.add(Box::new(Cmd("demo.run", &[], &[])));
        r.add(Box::new(Cmd("other.run", &[], &[])));
        r.add(Box::new(Cmd("t.read", &["path", "files"], &[])));
        r.add(Box::new(Cmd("t.write", &[], &["out"])));
        r.add(Box::new(Cmd("t.rw", &["path"], &["out"])));
        r.finish().unwrap()
    }

    struct Run {
        reg: Registry,
        flow: Flow,
        res: Resolution,
    }

    fn run_with(text: &str, set: &[&str]) -> Run {
        let reg = reg();
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
        let res = resolve(&reg, &flow, &set).unwrap();
        Run { reg, flow, res }
    }

    impl Run {
        fn all(&self) -> Vec<usize> {
            (0..self.flow.steps.len()).collect()
        }

        fn hashes(&self) -> StepHashes {
            step_hashes(&self.reg, &self.flow, &self.res, &self.all()).unwrap()
        }

        fn hash(&self, i: usize) -> CheckpointHash {
            self.hashes().hashes[i].unwrap()
        }

        fn config_lock(&self) -> ConfigLock {
            let id = Identity::new(
                &BuildId::from_parts("0.0.0", None, false),
                &Workers::default(),
            );
            config_lock(
                &self.reg,
                &self.flow,
                &self.all(),
                &self.res,
                &self.hashes(),
                &id,
            )
            .unwrap()
        }

        fn lock(&self) -> String {
            toml::to_string(&self.config_lock()).unwrap()
        }

        fn local(&self) -> String {
            toml::to_string(&config_local(&self.reg, &self.res)).unwrap()
        }
    }

    fn code<T>(r: Result<T, Diagnostic>) -> String {
        r.err().unwrap().code().as_str().to_owned()
    }

    const TWO: &str = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                       [[step]]\npath = \"b\"\ncommand = \"demo.run\"\n";

    #[test]
    fn identity_matches_the_build() {
        let id = Identity::new(
            &BuildId::from_parts("1.2.3", Some("0123456789abcdef"), false),
            &Workers::default(),
        );
        assert_eq!(id.tool, "1.2.3+0123456789ab");
        assert_eq!(id.arch, std::env::consts::ARCH);
        assert_ne!(id.isa, "");
        if cfg!(target_arch = "x86_64") {
            assert!(id.isa.starts_with("x86-64"));
        } else {
            assert_eq!(id.isa, id.arch);
        }
    }

    fn pinned(dir: &std::path::Path, version: &str) -> Workers {
        let manifest = dir.join("workers.json");
        let text = json!({
            "format": 1,
            "workers": {"sat": {"path": "/opt/sat", "version": version, "blake3": "ab".repeat(32)}}
        });
        std::fs::write(&manifest, text.to_string()).unwrap();
        Workers::from_manifest(&manifest).unwrap()
    }

    #[test]
    fn identity_lists_workers() {
        let r = run_with(TWO, &[]);
        let build = BuildId::from_parts("0.0.0", None, false);
        let lock_json = |w: &Workers| {
            let id = Identity::new(&build, w);
            let lock = config_lock(&r.reg, &r.flow, &[0, 1], &r.res, &r.hashes(), &id).unwrap();
            serde_json::to_value(&lock).unwrap()
        };
        let none = lock_json(&Workers::default());
        assert_eq!(none["identity"]["workers"], json!({}));
        let dir = tempfile::tempdir().unwrap();
        let w = pinned(dir.path(), "1.2");
        let with = lock_json(&w);
        assert_eq!(
            with["identity"]["workers"],
            json!({"sat": format!("1.2 blake3:{}", "ab".repeat(32))})
        );
        assert_eq!(with["identity"]["workers"], json!(w.identity()));
        assert_ne!(with["hash"], none["hash"]);
        let other = lock_json(&pinned(dir.path(), "1.3"));
        assert_ne!(with["hash"], other["hash"]);
    }

    #[test]
    fn lock_is_stable() {
        let a = run_with(TWO, &[]).lock();
        let b = run_with(TWO, &[]).lock();
        assert_eq!(a, b);
        assert!(a.contains("format = 1"));
        assert!(a.contains("blake3:"));
    }

    #[test]
    fn non_semantic_not_in_lock() {
        let a = run_with(TWO, &[]);
        let b = run_with(TWO, &["demo.threads=8"]);
        assert_eq!(a.lock(), b.lock());
        assert_ne!(a.local(), b.local());
        assert!(!a.lock().contains("demo.threads"));
        assert!(a.local().contains("demo.threads"));
        assert!(!a.local().contains("demo.density"));
    }

    #[test]
    fn semantic_changes_hash() {
        let a = run_with(TWO, &[]);
        let b = run_with(TWO, &["demo.density=0.5"]);
        assert_ne!(a.lock(), b.lock());
        assert_ne!(a.hash(0), b.hash(0));
        assert_ne!(a.hash(1), b.hash(1));
        assert!(b.lock().contains("demo.density"));
    }

    #[test]
    fn step_hash_covers_path_params_and_hooks() {
        let base = |path: &str, params: &str, hook: &str| {
            format!(
                "[[step]]\npath = \"{path}\"\ncommand = \"demo.run\"\nparams = {params}\n\
                 pre = [{hook}]\n\
                 [[step]]\npath = \"z\"\ncommand = \"demo.run\"\n"
            )
        };
        let h = |t: &str| {
            let r = run_with(t, &[]);
            (r.hash(0), r.hash(1))
        };
        let root = h(&base("a", "{ k = 1 }", "{ command = \"demo.run\" }"));
        for changed in [
            base("b", "{ k = 1 }", "{ command = \"demo.run\" }"),
            base("a", "{ k = 2 }", "{ command = \"demo.run\" }"),
            base("a", "{ k = 1 }", "{ command = \"other.run\" }"),
            base("a", "{ k = 1 }", "{ python = \"x = 1\" }"),
        ] {
            let c = h(&changed);
            assert_ne!(root.0, c.0, "{changed}");
            assert_ne!(root.1, c.1, "{changed}");
        }
        assert_eq!(
            root,
            h(&base("a", "{ k = 1 }", "{ command = \"demo.run\" }"))
        );
    }

    #[test]
    fn params_key_order_keeps_hash() {
        // The TOML reader sorts keys, so set the insertion order on the flow itself.
        let hash_of = |pairs: &[(&str, i64)]| {
            let mut r = run_with(TWO, &[]);
            let mut m = Map::new();
            for (k, v) in pairs {
                m.insert((*k).to_owned(), json!(v));
            }
            r.flow.steps[0].params = Value::Object(m);
            r.hash(0)
        };
        let a = hash_of(&[("a", 1), ("b", 2)]);
        let b = hash_of(&[("b", 2), ("a", 1)]);
        let c = hash_of(&[("a", 1), ("b", 3)]);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn unrelated_knob_keeps_step_hash() {
        let a = run_with(TWO, &[]).hash(1);
        assert_eq!(a, run_with(TWO, &["other.x=5"]).hash(1));
        assert_eq!(a, run_with(TWO, &["demo.threads=8"]).hash(1));
        assert_ne!(a, run_with(TWO, &["demo.density=0.1"]).hash(1));
        assert_ne!(a, run_with(TWO, &["run.seed=7"]).hash(1));
        assert_ne!(a, run_with(TWO, &["diag.deny_warnings=true"]).hash(1));
    }

    /// A command may act on whether a knob was given (#1580), so a knob given at its default has
    /// a hash of its own, for the step that reads it only, and the lock names it.
    #[test]
    fn a_knob_given_at_its_default_changes_the_hash_of_its_readers() {
        let plain = run_with(TWO, &[]);
        let given = run_with(TWO, &["demo.density=0.7"]);
        assert_ne!(plain.hash(0), given.hash(0));
        let lock = given.config_lock();
        assert_eq!(lock.steps["a"].given, ["demo.density"]);
        assert_eq!(lock.steps["a"].knobs, plain.config_lock().steps["a"].knobs);
        // The step table gives it to one step: the other step keeps its key and lock entry.
        let one = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                   [[step]]\npath = \"b\"\ncommand = \"demo.run\"\nknobs = { demo.density = 0.7 }\n";
        let step = run_with(one, &[]);
        assert_eq!(plain.hash(0), step.hash(0));
        assert_ne!(plain.hash(1), step.hash(1));
        // No other flow changes: a knob that no step reads, one that changes no result, and a
        // value other than the default, which the values of the key show.
        assert_eq!(plain.hash(0), run_with(TWO, &["other.x=1"]).hash(0));
        assert_eq!(plain.hash(0), run_with(TWO, &["demo.threads=1"]).hash(0));
        let other = run_with(TWO, &["demo.density=0.5"]);
        assert_eq!(other.config_lock().steps["a"].given, Vec::<String>::new());
        assert!(!other.lock().contains("given"));
    }

    const FROZEN: &str = "[[step]]\npath = \"unbuffer\"\ncommand = \"optimize\"\nparams = { phases = [\"unbuffer\", \"design_rules\"] }\n\
                          [[step]]\npath = \"search\"\ncommand = \"optimize\"\nparams = { phases = [\"setup\"] }\n";

    /// A registry with the `opt` knobs of a build: `new` adds a knob to a namespace that only the
    /// phase `setup` reads, `design2` changes the default of a knob of the phase `design_rules`.
    fn reg_opt(new: bool, design2: bool) -> Registry {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(OptTimingKnobs::defs());
        r.add_knobs(if design2 {
            OptDesignKnobs2::defs()
        } else {
            OptDesignKnobs::defs()
        });
        if new {
            r.add_knobs(OptTimingNew::defs());
        }
        r.add(Box::new(Cmd("optimize", &[], &[])));
        r.finish().unwrap()
    }

    fn opt_hashes(reg: &Registry, set: &[&str]) -> (CheckpointHash, CheckpointHash) {
        let flow = Flow::parse(FROZEN, "f.toml", reg).unwrap();
        let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
        let res = resolve(reg, &flow, &set).unwrap();
        let all: Vec<usize> = (0..flow.steps.len()).collect();
        let h = step_hashes(reg, &flow, &res, &all).unwrap();
        (h.hashes[0].unwrap(), h.hashes[1].unwrap())
    }

    #[test]
    fn a_new_knob_of_a_phase_the_step_does_not_run_keeps_its_hash() {
        let old = opt_hashes(&reg_opt(false, false), &[]);
        let new = opt_hashes(&reg_opt(true, false), &[]);
        // `opt.repair_timing.fresh` is in the namespace `opt` of both steps, but no phase of
        // the first step reads it: its hash stays. The search step can read it.
        assert_eq!(old.0, new.0);
        assert_ne!(old.1, new.1);
        // A value of the timing repair knobs does not reach the step of the other phases either.
        assert_eq!(
            old.0,
            opt_hashes(&reg_opt(false, false), &["opt.repair_timing.margin=3"]).0
        );
        assert_ne!(
            old.1,
            opt_hashes(&reg_opt(false, false), &["opt.repair_timing.margin=3"]).1
        );
    }

    /// The phase `restructure` runs the setup repair in each round, so a step that names it
    /// holds the knobs of `opt.repair_timing`.
    #[test]
    fn a_step_of_the_phase_restructure_holds_the_knobs_of_the_setup_repair() {
        let reg = reg_opt(false, false);
        let text = FROZEN.replace("[\"setup\"]", "[\"restructure\"]");
        assert!(text.contains("restructure"), "{text}");
        let hash = |set: &[&str]| {
            let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
            let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
            let res = resolve(&reg, &flow, &set).unwrap();
            let all: Vec<usize> = (0..flow.steps.len()).collect();
            step_hashes(&reg, &flow, &res, &all).unwrap().hashes[1].unwrap()
        };
        assert_ne!(hash(&[]), hash(&["opt.repair_timing.margin=3"]));
    }

    /// The phase `restructure` alone reads `opt.restructure`: a step that names other phases
    /// keeps its hash when a knob of the namespace changes, a step that names the phase does
    /// not.
    #[test]
    fn a_knob_of_the_restructuring_reaches_only_a_step_of_the_phase_restructure() {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(OptTimingKnobs::defs());
        r.add_knobs(OptDesignKnobs::defs());
        r.add_knobs(OptRestructureBand::defs());
        r.add(Box::new(Cmd("optimize", &[], &[])));
        let reg = r.finish().unwrap();
        let hashes = |text: &str, set: &[&str]| {
            let flow = Flow::parse(text, "f.toml", &reg).unwrap();
            let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
            let res = resolve(&reg, &flow, &set).unwrap();
            let all: Vec<usize> = (0..flow.steps.len()).collect();
            let h = step_hashes(&reg, &flow, &res, &all).unwrap();
            (h.hashes[0].unwrap(), h.hashes[1].unwrap())
        };
        let set = ["opt.restructure.band=3"];
        // Neither `unbuffer, design_rules` nor `setup` reads the namespace.
        assert_eq!(hashes(FROZEN, &[]), hashes(FROZEN, &set));
        let text = FROZEN.replace("[\"setup\"]", "[\"setup\", \"restructure\"]");
        assert!(text.contains("restructure"), "{text}");
        let (a, b) = (hashes(&text, &[]), hashes(&text, &set));
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    /// The phase `recovery` holds the endpoints to the margin of the setup repair, so a step
    /// that names it holds the knobs of `opt.repair_timing`.
    #[test]
    fn a_step_of_the_phase_recovery_holds_the_knobs_of_the_setup_repair() {
        let reg = reg_opt(false, false);
        let text = FROZEN.replace("[\"setup\"]", "[\"recovery\"]");
        assert!(text.contains("recovery"), "{text}");
        let hash = |set: &[&str]| {
            let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
            let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
            let res = resolve(&reg, &flow, &set).unwrap();
            let all: Vec<usize> = (0..flow.steps.len()).collect();
            step_hashes(&reg, &flow, &res, &all).unwrap().hashes[1].unwrap()
        };
        assert_ne!(hash(&[]), hash(&["opt.repair_timing.margin=3"]));
    }

    /// The phase `recovery` alone reads `opt.recovery`: a step that names other phases keeps
    /// its hash when a knob of the namespace changes, a step that names the phase does not.
    #[test]
    fn a_knob_of_the_recovery_reaches_only_a_step_of_the_phase_recovery() {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(OptTimingKnobs::defs());
        r.add_knobs(OptDesignKnobs::defs());
        r.add_knobs(OptRecoveryPasses::defs());
        r.add(Box::new(Cmd("optimize", &[], &[])));
        let reg = r.finish().unwrap();
        let hashes = |text: &str, set: &[&str]| {
            let flow = Flow::parse(text, "f.toml", &reg).unwrap();
            let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
            let res = resolve(&reg, &flow, &set).unwrap();
            let all: Vec<usize> = (0..flow.steps.len()).collect();
            let h = step_hashes(&reg, &flow, &res, &all).unwrap();
            (h.hashes[0].unwrap(), h.hashes[1].unwrap())
        };
        let set = ["opt.recovery.passes=3"];
        // Neither `unbuffer, design_rules` nor `setup` reads the namespace.
        assert_eq!(hashes(FROZEN, &[]), hashes(FROZEN, &set));
        let text = FROZEN.replace("[\"setup\"]", "[\"setup\", \"recovery\"]");
        assert!(text.contains("recovery"), "{text}");
        let (a, b) = (hashes(&text, &[]), hashes(&text, &set));
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    #[test]
    fn a_changed_default_of_a_knob_the_step_reads_changes_its_hash() {
        let a = opt_hashes(&reg_opt(false, false), &[]);
        let b = opt_hashes(&reg_opt(false, true), &[]);
        assert_ne!(
            a.0, b.0,
            "the phase design_rules reads opt.repair_design.slew"
        );
        assert_eq!(
            a.0,
            opt_hashes(&reg_opt(false, true), &["opt.repair_design.slew=1"]).0
        );
    }

    fn read_flow(path: &Path) -> String {
        format!(
            "[[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {:?} }}\n",
            path.display().to_string()
        )
    }

    #[test]
    fn input_file_changes_hash() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("in.txt");
        fs::write(&f, b"abcd").unwrap();
        let before = run_with(&read_flow(&f), &[]);
        let h0 = before.hash(0);
        assert_eq!(h0, run_with(&read_flow(&f), &[]).hash(0));
        fs::write(&f, b"abce").unwrap();
        assert_ne!(h0, run_with(&read_flow(&f), &[]).hash(0));
        // The same bytes at another path: equal digests, another hash through params.
        let g = dir.path().join("copy.txt");
        fs::write(&g, b"abce").unwrap();
        let a = run_with(&read_flow(&f), &[]);
        let b = run_with(&read_flow(&g), &[]);
        assert_eq!(a.hashes().inputs, b.hashes().inputs);
        assert_eq!(a.hash(0), b.hash(0));
        // Other bytes at the other path: another digest, another hash.
        fs::write(&g, b"abcf").unwrap();
        assert_ne!(a.hash(0), run_with(&read_flow(&g), &[]).hash(0));
    }

    #[test]
    fn missing_input_file() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_with(&read_flow(&dir.path().join("none.txt")), &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0301");
        assert_eq!(e.step.as_deref(), Some("r"));
        assert!(e.message.contains("none.txt") && e.message.contains("path"));
    }

    #[test]
    fn unreadable_input_is_io_error() {
        let dir = tempfile::tempdir().unwrap();
        // A directory opens but cannot be read as a file.
        let r = run_with(&read_flow(dir.path()), &[]);
        assert_eq!(code(step_hashes(&r.reg, &r.flow, &r.res, &[0])), "IO0002");
    }

    fn test_lib() -> Library {
        Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: craft_db::library::LibraryExtra::default(),
            route: craft_db::library::RouteRules::default(),
            name: "t".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay: DelayKind::Liberty,
            ref_slew: None,
            thresholds: craft_db::library::Thresholds::default(),
            design_rules: craft_db::library::DesignRules::default(),
            wire_loads: craft_db::library::WireLoads::default(),
            nom_voltage_v: None,
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: None,
            inputs: Vec::new(),
            layers: Vec::new(),
            sites: Vec::new(),
            masters: Vec::new(),
            families: Vec::new(),
            footprints: Vec::new(),
        }
    }

    fn sclib(input_hash: u8, tool: &str) -> Vec<u8> {
        let lib = test_lib();
        let meta = Meta {
            tool_version: tool.into(),
            input_paths: Vec::new(),
        };
        encode(&lib, [input_hash; 32], &meta).unwrap()
    }

    #[test]
    fn sclib_input_uses_body_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.sclib"), dir.path().join("b.sclib"));
        fs::write(&a, sclib(1, "x")).unwrap();
        fs::write(&b, sclib(2, "y")).unwrap();
        assert_ne!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
        let da = file_digest(a.to_str().unwrap(), "s", "p").unwrap();
        let db = file_digest(b.to_str().unwrap(), "s", "p").unwrap();
        assert_eq!(da, db);
        // The entry is the body digest itself, not a hash of it.
        let hex = blake3::Hash::from_bytes(test_lib().digest().unwrap()).to_hex();
        assert_eq!(da, format!("blake3:{hex}"));
        // Only the header is read: a damaged body does not matter.
        let mut damaged = sclib(1, "x");
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        let dm = dir.path().join("damaged.sclib");
        fs::write(&dm, damaged).unwrap();
        assert_eq!(da, file_digest(dm.to_str().unwrap(), "s", "p").unwrap());
        // A plain file of the same bytes gets the blake3 of its content instead.
        let plain = dir.path().join("a.bin");
        fs::write(&plain, sclib(1, "x")).unwrap();
        assert_ne!(da, file_digest(plain.to_str().unwrap(), "s", "p").unwrap());
        // A bad header gives its SCL code.
        let bad = dir.path().join("bad.sclib");
        fs::write(&bad, b"nope").unwrap();
        assert!(code(file_digest(bad.to_str().unwrap(), "s", "p")).starts_with("SCL"));
    }

    #[test]
    fn array_hook_and_absent_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("f"), dir.path().join("g"));
        fs::write(&one, b"1").unwrap();
        fs::write(&two, b"2").unwrap();
        let text = format!(
            "[[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ files = [{:?}, {:?}] }}\n\
             post = [{{ command = \"t.read\", params = {{ path = {:?} }} }}]\n",
            one.display().to_string(),
            two.display().to_string(),
            two.display().to_string()
        );
        let run = run_with(&text, &[]);
        let digests = input_digests(&run.reg, &run.flow, 0, &[None]).unwrap();
        let obj = digests.as_object().unwrap();
        assert_eq!(obj.len(), 2, "{digests}");
        assert_eq!(obj["step.files"].as_array().unwrap().len(), 2);
        assert!(obj["post0.path"].as_str().unwrap().starts_with("blake3:"));
        assert!(!obj.contains_key("step.path"));
    }

    fn producer_flow(dir: &Path, extra_write_param: &str) -> String {
        let p = dir.join("made.txt").display().to_string();
        format!(
            "[[step]]\npath = \"w\"\ncommand = \"t.write\"\nparams = {{ out = {p:?}{extra_write_param} }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {p:?} }}\n"
        )
    }

    #[test]
    fn producer_rule() {
        let dir = tempfile::tempdir().unwrap();
        // The file does not exist: the producer rule means it is never read.
        let r = run_with(&producer_flow(dir.path(), ""), &[]);
        let h = r.hashes();
        let entry = h.inputs[1].as_ref().unwrap()["step.path"].clone();
        assert_eq!(
            entry,
            Value::String(format!("step:w:{}", h.hashes[0].unwrap()))
        );
        // Resuming from `r` alone still sees the producer: same hash, same entry.
        let only = step_hashes(&r.reg, &r.flow, &r.res, &[1]).unwrap();
        assert_eq!(only.hashes[1], h.hashes[1]);
        assert_eq!(only.inputs[1], h.inputs[1]);
        // The hash follows the producer's hash, not the file.
        let r2 = run_with(&producer_flow(dir.path(), ", n = 1"), &[]);
        assert_ne!(r2.hash(1), r.hash(1));
        // A disabled producer does not count: the file is read, and is missing.
        let off = producer_flow(dir.path(), "").replacen(
            "command = \"t.write\"",
            "command = \"t.write\"\nenabled = false",
            1,
        );
        let r3 = run_with(&off, &[]);
        assert_eq!(
            code(step_hashes(&r3.reg, &r3.flow, &r3.res, &[1])),
            "APP0301"
        );
    }

    fn nested_flow(sdc: &Path, libs: &[&Path]) -> String {
        use std::fmt::Write as _;
        let mut items = String::new();
        for (k, l) in libs.iter().enumerate() {
            let p = l.display().to_string();
            let _ = write!(items, "{{ path = {p:?}, corner = \"c{k}\" }}, ");
        }
        format!(
            "[[step]]\npath = \"n\"\ncommand = \"t.nested\"\n\
             params = {{ design = {{ sdc = {:?} }}, libs = [{items}], dumps = [] }}\n",
            sdc.display().to_string()
        )
    }

    #[test]
    fn nested_input_files_change_hash() {
        let dir = tempfile::tempdir().unwrap();
        let (sdc, ss, ff) = (
            dir.path().join("a.sdc"),
            dir.path().join("ss.lib"),
            dir.path().join("ff.lib"),
        );
        for f in [&sdc, &ss, &ff] {
            fs::write(f, b"v1").unwrap();
        }
        let text = nested_flow(&sdc, &[&ss, &ff]);
        let base = run_with(&text, &[]);
        let h0 = base.hash(0);
        assert_eq!(h0, run_with(&text, &[]).hash(0));
        // One digest per file, keyed by the field path, in params order.
        let entries = base.hashes().inputs[0].clone().unwrap();
        let obj = entries.as_object().unwrap();
        assert_eq!(obj.len(), 2, "{entries}");
        assert!(
            obj["step.design.sdc"]
                .as_str()
                .unwrap()
                .starts_with("blake3:")
        );
        assert_eq!(obj["step.libs[].path"].as_array().unwrap().len(), 2);
        // Each nested file changes the hash on its own.
        for f in [&sdc, &ss, &ff] {
            fs::write(f, b"v2").unwrap();
            let h = run_with(&text, &[]).hash(0);
            assert_ne!(h, h0, "{}", f.display());
            fs::write(f, b"v1").unwrap();
            assert_eq!(run_with(&text, &[]).hash(0), h0);
        }
        // A missing nested file is `APP0301`.
        fs::remove_file(&ff).unwrap();
        let r = run_with(&text, &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0301");
        assert!(
            e.message.contains("ff.lib") && e.message.contains("libs[].path"),
            "{}",
            e.message
        );
    }

    #[test]
    fn nested_output_is_seen_by_the_producer_rule() {
        let dir = tempfile::tempdir().unwrap();
        let made = dir.path().join("made.txt").display().to_string();
        let flow = format!(
            "[[step]]\npath = \"w\"\ncommand = \"t.nested\"\n\
             params = {{ libs = [], dumps = [{{ path = {made:?} }}] }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {made:?} }}\n"
        );
        // The file is never read: `r` hashes the hash of `w`, so it need not exist.
        let r = run_with(&flow, &[]);
        let h = r.hashes();
        assert_eq!(
            h.inputs[1].as_ref().unwrap()["step.path"],
            Value::String(format!("step:w:{}", h.hashes[0].unwrap()))
        );
    }

    #[test]
    fn nested_list_order_and_presence_are_in_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let (sdc, ss, ff) = (
            dir.path().join("a.sdc"),
            dir.path().join("ss.lib"),
            dir.path().join("ff.lib"),
        );
        fs::write(&sdc, b"sdc").unwrap();
        fs::write(&ss, b"slow").unwrap();
        fs::write(&ff, b"fast").unwrap();
        let key = "step.libs[].path";
        let digests = |r: &Run| r.hashes().inputs[0].clone().unwrap()[key].clone();
        // Reordering the elements reorders the digests and changes the hash.
        let a = run_with(&nested_flow(&sdc, &[&ss, &ff]), &[]);
        let b = run_with(&nested_flow(&sdc, &[&ff, &ss]), &[]);
        let (da, mut db) = (digests(&a), digests(&b).as_array().unwrap().clone());
        db.reverse();
        assert_eq!(da.as_array().unwrap(), &db);
        assert_ne!(da, digests(&b));
        assert_ne!(a.hash(0), b.hash(0));
        // An empty list has an empty entry; a missing list has no entry; the hashes differ.
        let empty = run_with(&nested_flow(&sdc, &[]), &[]);
        let missing = run_with(
            &format!(
                "[[step]]\npath = \"n\"\ncommand = \"t.nested\"\n\
                 params = {{ design = {{ sdc = {:?} }}, dumps = [] }}\n",
                sdc.display().to_string()
            ),
            &[],
        );
        assert_eq!(digests(&empty), json!([]));
        let none = missing.hashes().inputs[0].clone().unwrap();
        assert!(!none.as_object().unwrap().contains_key(key), "{none}");
        assert!(none.as_object().unwrap().contains_key("step.design.sdc"));
        assert_ne!(empty.hash(0), missing.hash(0));
    }

    #[test]
    fn nested_output_rewriting_a_read_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.lib");
        fs::write(&p, b"x").unwrap();
        let p = p.display().to_string();
        // A step reads a file; a later step on its chain writes it through a nested output.
        let flow = format!(
            "[[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {p:?} }}\n\
             [[step]]\npath = \"w\"\ncommand = \"t.nested\"\n\
             params = {{ libs = [], dumps = [{{ path = {p:?} }}] }}\n"
        );
        let r = run_with(&flow, &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0305");
        assert_eq!(e.step.as_deref(), Some("r"));
    }

    #[test]
    fn disabled_step_passes_input_through() {
        let with_mid = |mid: &str| {
            format!(
                "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                 [[step]]\npath = \"m\"\ncommand = \"demo.run\"\n{mid}\n\
                 [[step]]\npath = \"c\"\ncommand = \"demo.run\"\nafter = \"m\"\n"
            )
        };
        let r = run_with(&with_mid("enabled = false"), &[]);
        let h = r.hashes();
        // A disabled step keeps the hash of its input and reads no files.
        assert_eq!(h.hashes[1], h.hashes[0]);
        assert!(h.inputs[1].is_none());
        // Its child is hashed as if the disabled step were absent: input is step a.
        let absent = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                      [[step]]\npath = \"c\"\ncommand = \"demo.run\"\n";
        assert_eq!(h.hashes[2], run_with(absent, &[]).hashes().hashes[1]);
        // Enabled, the middle step changes the child's hash.
        let on = run_with(&with_mid(""), &[]);
        assert_ne!(on.hash(2), h.hashes[2].unwrap());
        // A disabled root passes the empty root hash on.
        let root_off = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\nenabled = false\n\
                        [[step]]\npath = \"c\"\ncommand = \"demo.run\"\n";
        let alone = "[[step]]\npath = \"c\"\ncommand = \"demo.run\"\n";
        assert_eq!(
            run_with(root_off, &[]).hash(1),
            run_with(alone, &[]).hash(0)
        );
    }

    #[test]
    fn disabled_step_files_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let text = read_flow(&dir.path().join("none")).replace(
            "command = \"t.read\"",
            "command = \"t.read\"\nenabled = false",
        );
        let r = run_with(&text, &[]);
        assert!(step_hashes(&r.reg, &r.flow, &r.res, &[0]).is_ok());
    }

    #[test]
    fn only_needed_steps_are_hashed() {
        let r = run_with(TWO, &[]);
        let h = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap();
        assert!(h.hashes[0].is_some() && h.hashes[1].is_none());
        let both = step_hashes(&r.reg, &r.flow, &r.res, &[1]).unwrap();
        assert!(both.hashes[0].is_some() && both.hashes[1].is_some());
    }

    #[test]
    fn lock_holds_steps_and_schema() {
        let r = run_with(TWO, &[]);
        let id = Identity::new(
            &BuildId::from_parts("0.0.0", None, false),
            &Workers::default(),
        );
        let lock = config_lock(&r.reg, &r.flow, &[0, 1], &r.res, &r.hashes(), &id).unwrap();
        assert_eq!(lock.schema, r.reg.schema_hash());
        assert_eq!(lock.steps.len(), 2);
        assert_eq!(lock.steps["a"].hash, r.hash(0).to_string());
        assert_ne!(lock.hash, "");
        assert!(lock.steps["a"].knobs.contains_key("demo.density"));
        assert!(!lock.steps["a"].knobs.contains_key("other.x"));
        assert!(lock.knobs.contains_key("other.x"));
    }

    fn branch_flow(p: &str, reader_after: &str) -> String {
        format!(
            "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
             [[step]]\npath = \"w1\"\ncommand = \"t.write\"\nafter = \"a\"\nparams = {{ out = {p:?} }}\n\
             [[step]]\npath = \"w2\"\ncommand = \"t.write\"\nafter = \"a\"\nparams = {{ out = {p:?} }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nafter = \"{reader_after}\"\nparams = {{ path = {p:?} }}\n"
        )
    }

    #[test]
    fn producer_on_another_branch_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x").display().to_string();
        let r = run_with(&branch_flow(&p, "w1"), &[]);
        for needed in [vec![3], vec![0, 1, 2, 3]] {
            let e = step_hashes(&r.reg, &r.flow, &r.res, &needed).unwrap_err();
            assert_eq!(e.code().as_str(), "APP0303");
            assert_eq!(e.step.as_deref(), Some("r"));
            assert!(e.message.contains("w2"), "{}", e.message);
        }
    }

    #[test]
    fn branching_flow_hashes_agree_with_to() {
        let dir = tempfile::tempdir().unwrap();
        let (x, y) = (
            dir.path().join("x").display().to_string(),
            dir.path().join("y").display().to_string(),
        );
        let text = format!(
            "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
             [[step]]\npath = \"w1\"\ncommand = \"t.write\"\nafter = \"a\"\nparams = {{ out = {x:?} }}\n\
             [[step]]\npath = \"w2\"\ncommand = \"t.write\"\nafter = \"a\"\nparams = {{ out = {y:?} }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nafter = \"w1\"\nparams = {{ path = {x:?} }}\n\
             [[step]]\npath = \"s\"\ncommand = \"t.read\"\nafter = \"w2\"\nparams = {{ path = {y:?} }}\n"
        );
        let r = run_with(&text, &[]);
        let full = r.hashes();
        let to = r.flow.select(None, Some("r")).unwrap();
        let part = step_hashes(&r.reg, &r.flow, &r.res, &to).unwrap();
        assert_eq!(part.hashes[3], full.hashes[3]);
        assert_eq!(part.inputs[3], full.inputs[3]);
        assert!(part.hashes[4].is_none());
        let to_s = r.flow.select(None, Some("s")).unwrap();
        let part = step_hashes(&r.reg, &r.flow, &r.res, &to_s).unwrap();
        assert_eq!(part.hashes[4], full.hashes[4]);
    }

    #[test]
    fn same_step_writes_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("never-made").display().to_string();
        // The command writes, a post hook reads.
        let post = format!(
            "[[step]]\npath = \"s\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n\
             post = [{{ command = \"t.read\", params = {{ path = {p:?} }} }}]\n"
        );
        let r = run_with(&post, &[]);
        let h = r.hashes();
        assert_eq!(h.inputs[0].as_ref().unwrap()["post0.path"], "self:step");
        // A pre hook writes, the command reads and a later post hook reads.
        let pre = format!(
            "[[step]]\npath = \"s\"\ncommand = \"t.rw\"\nparams = {{ path = {p:?} }}\n\
             pre = [{{ command = \"t.write\", params = {{ out = {p:?} }} }}]\n\
             post = [{{ command = \"t.read\", params = {{ path = {p:?} }} }}]\n"
        );
        let r = run_with(&pre, &[]);
        let inputs = r.hashes().inputs[0].clone().unwrap();
        assert_eq!(inputs["step.path"], "self:pre0");
        assert_eq!(inputs["post0.path"], "self:pre0");
        // A hook that reads before the writer runs reads a file the step then rewrites.
        let late = format!(
            "[[step]]\npath = \"s\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n\
             pre = [{{ command = \"t.read\", params = {{ path = {p:?} }} }}]\n"
        );
        let r = run_with(&late, &[]);
        assert_eq!(code(step_hashes(&r.reg, &r.flow, &r.res, &[0])), "APP0305");
    }

    #[test]
    fn hook_params_change_the_hash() {
        let t = |k: i32| {
            format!(
                "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                 pre = [{{ command = \"demo.run\", params = {{ k = {k} }} }}]\n"
            )
        };
        assert_ne!(run_with(&t(1), &[]).hash(0), run_with(&t(2), &[]).hash(0));
        assert_eq!(run_with(&t(1), &[]).hash(0), run_with(&t(1), &[]).hash(0));
    }

    #[test]
    fn lock_hash_covers_the_lock() {
        let r = run_with(TWO, &[]);
        let id = Identity::new(
            &BuildId::from_parts("0.0.0", None, false),
            &Workers::default(),
        );
        let mut lock = config_lock(&r.reg, &r.flow, &[0, 1], &r.res, &r.hashes(), &id).unwrap();
        let stored = std::mem::take(&mut lock.hash);
        let value = serde_json::to_value(&lock).unwrap();
        assert_eq!(stored, blake3_text(&canonical_bytes(&value)));
    }

    #[test]
    fn lock_needs_every_selected_hash() {
        let r = run_with(TWO, &[]);
        let id = Identity::new(
            &BuildId::from_parts("0.0.0", None, false),
            &Workers::default(),
        );
        let only_first = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap();
        let e = config_lock(&r.reg, &r.flow, &[0, 1], &r.res, &only_first, &id).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0304");
        assert_eq!(e.step.as_deref(), Some("b"));
    }

    #[test]
    fn producer_without_hash_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_with(&producer_flow(dir.path(), ""), &[]);
        let e = input_digests(&r.reg, &r.flow, 1, &[None, None]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0304");
        assert_eq!(e.step.as_deref(), Some("r"));
    }

    #[test]
    fn rewritten_input_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x").display().to_string();
        // One command reads and writes the same file.
        let same = format!(
            "[[step]]\npath = \"s\"\ncommand = \"t.rw\"\nparams = {{ path = {p:?}, out = {p:?} }}\n"
        );
        let r = run_with(&same, &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0305");
        assert_eq!(e.step.as_deref(), Some("s"));
        // A later step on the chain writes a file the first step reads.
        let later = format!(
            "[[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {p:?} }}\n\
             [[step]]\npath = \"w\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n"
        );
        let r = run_with(&later, &[]);
        assert_eq!(code(step_hashes(&r.reg, &r.flow, &r.res, &[0])), "APP0305");
        // A later step on another branch may write the file before or after the reader runs,
        // so the content the reader sees is not fixed.
        fs::write(&p, b"x").unwrap();
        let branch = format!(
            "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nafter = \"a\"\nparams = {{ path = {p:?} }}\n\
             [[step]]\npath = \"w\"\ncommand = \"t.write\"\nafter = \"a\"\nparams = {{ out = {p:?} }}\n"
        );
        let r = run_with(&branch, &[]);
        for needed in [vec![1], vec![0, 1, 2]] {
            let e = step_hashes(&r.reg, &r.flow, &r.res, &needed).unwrap_err();
            assert_eq!(e.code().as_str(), "APP0303");
            assert_eq!(e.step.as_deref(), Some("r"));
        }
    }

    #[test]
    fn produced_input_rewritten_later_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x").display().to_string();
        // `p` writes x, `r` reads it, a later `w` on the same chain writes it again.
        let chain = format!(
            "[[step]]\npath = \"p\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {p:?} }}\n\
             [[step]]\npath = \"w\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n"
        );
        let r = run_with(&chain, &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0, 1, 2]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0305");
        assert_eq!(e.step.as_deref(), Some("r"));
        // The same on a branch of `p`.
        let branch = format!(
            "[[step]]\npath = \"p\"\ncommand = \"t.write\"\nparams = {{ out = {p:?} }}\n\
             [[step]]\npath = \"r\"\ncommand = \"t.read\"\nparams = {{ path = {p:?} }}\n\
             [[step]]\npath = \"w\"\ncommand = \"t.write\"\nafter = \"p\"\nparams = {{ out = {p:?} }}\n"
        );
        let r = run_with(&branch, &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0, 1, 2]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0303");
        assert_eq!(e.step.as_deref(), Some("r"));
        // Without the second writer the produced input is fine.
        let ok = chain.replace(
            "[[step]]\npath = \"w\"",
            "[[step]]\nenabled = false\npath = \"w\"",
        );
        let r = run_with(&ok, &[]);
        assert!(step_hashes(&r.reg, &r.flow, &r.res, &[0, 1, 2]).is_ok());
    }
}
