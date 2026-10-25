//! Identity, step hashes and the `config.lock` and `config.local` files.
//!
//! The hash of a step covers its input hash, its command, its path and the canonical step
//! key: the declared semantic knobs, `run.seed`, `diag.*`, params, hooks and digests of the
//! declared input files. The chain depends only on inputs, so it is known before any step
//! runs.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read};

use sc_api::diag::Diagnostic;
use sc_api::json::canonical_bytes;
use sc_api::knob::{KnobValue, KnobValues};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::buildid::BuildId;
use crate::codes;
use crate::flow::{Flow, Hook, Step};
use crate::registry::Registry;
use crate::resolve::{Resolution, namespaces, readable};
use sc_db::checkpoint::{CheckpointHash, StepKey};

/// The tuple that, with the inputs, knobs and seed, fixes the deterministic outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Identity {
    /// The tool version, the build id.
    pub tool: String,
    /// The CPU architecture the tool was built for.
    pub arch: String,
    /// The instruction set level the tool was built for.
    pub isa: String,
}

impl Identity {
    /// The identity of this binary.
    #[must_use]
    pub fn new(build: &BuildId) -> Identity {
        Identity {
            tool: build.text.clone(),
            arch: std::env::consts::ARCH.to_owned(),
            isa: isa().to_owned(),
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
    let ns = namespaces(reg, step);
    v.iter()
        .filter(|(n, _)| {
            reg.knob(n)
                .is_some_and(|d| d.class.is_semantic() && readable(n, &ns))
        })
        .map(|(n, x)| (n.clone(), x.clone()))
        .collect()
}

/// A command run by a step: the step command or a hook command, with its key prefix.
struct Part<'a> {
    /// `step`, `pre<i>` or `post<i>`.
    place: String,
    command: &'a str,
    params: Option<&'a Map<String, Value>>,
}

impl<'a> Part<'a> {
    fn param(&self, name: &str) -> Option<&'a Value> {
        self.params.and_then(|m| m.get(name))
    }
}

fn parts(step: &Step) -> Vec<Part<'_>> {
    let mut out = vec![Part {
        place: "step".to_owned(),
        command: &step.command,
        params: step.params.as_object(),
    }];
    for (name, hooks) in [("pre", &step.pre), ("post", &step.post)] {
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
    out
}

/// The strings of a path param: one for a string, all for an array, none if absent.
fn paths(v: Option<&Value>) -> Vec<&str> {
    match v {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// The paths of the declared output params of `step`.
fn outputs<'a>(reg: &Registry, step: &'a Step) -> Vec<&'a str> {
    let mut out = Vec::new();
    for p in parts(step) {
        if let Some(cmd) = reg.command(p.command) {
            for name in cmd.meta().outputs {
                out.extend(paths(p.param(name)));
            }
        }
    }
    out
}

/// The latest enabled step before `i` that declares `path` as an output.
fn producer(reg: &Registry, flow: &Flow, i: usize, path: &str) -> Option<usize> {
    (0..i)
        .rev()
        .find(|&j| flow.steps[j].enabled && outputs(reg, &flow.steps[j]).contains(&path))
}

fn blake3_text(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

/// The digest of one input file: the body digest of a `.sclib`, the blake3 of any other.
fn file_digest(path: &str, step: &str, param: &str) -> Result<String, Diagnostic> {
    let in_step = |d: Diagnostic| Diagnostic {
        step: Some(step.to_owned()),
        ..d
    };
    let mut file = File::open(path).map_err(|e| {
        in_step(if e.kind() == ErrorKind::NotFound {
            Diagnostic::error(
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
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| in_step(read_error(path, &e)))?;
        let digest = sc_db::library::format::body_digest(&bytes)
            .map_err(|e| in_step(Diagnostic::from(e)))?;
        return Ok(blake3_text(&digest));
    }
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(&mut file)
        .map_err(|e| in_step(read_error(path, &e)))?;
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

fn read_error(path: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::error(sc_io::IO0002, format!("cannot read `{path}`: {e}"))
}

/// The input digests of step `i`: a JSON object keyed `<where>.<param>`.
///
/// A path that an earlier enabled step declares as an output is not read: its entry is
/// `step:<producer path>:<producer hash>`, because the hash of the producer covers the
/// file. `hashes` must hold the hash of every such producer; a step without a hash is not
/// a producer. A `.sclib` file gives its body digest, any other file the blake3 of its
/// bytes.
///
/// # Errors
/// `APP0301` for a missing file, `IO0002` for another read error, an `SCL` code for a bad
/// `.sclib` header.
pub fn input_digests(
    reg: &Registry,
    flow: &Flow,
    i: usize,
    hashes: &[Option<CheckpointHash>],
) -> Result<Value, Diagnostic> {
    let step = &flow.steps[i];
    let name = step.path.as_str();
    let entry = |param: &str, path: &str| -> Result<Value, Diagnostic> {
        let made_by = producer(reg, flow, i, path)
            .and_then(|j| hashes.get(j).copied().flatten().map(|h| (j, h)));
        Ok(Value::String(match made_by {
            Some((j, h)) => format!("step:{}:{h}", flow.steps[j].path.as_str()),
            None => file_digest(path, name, param)?,
        }))
    };
    let mut out = Map::new();
    for p in parts(step) {
        let Some(cmd) = reg.command(p.command) else {
            continue;
        };
        for param in cmd.meta().inputs {
            let key = format!("{}.{param}", p.place);
            match p.param(param) {
                Some(Value::String(s)) => {
                    out.insert(key, entry(param, s)?);
                }
                Some(Value::Array(a)) => {
                    let items = a
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| entry(param, s))
                        .collect::<Result<Vec<_>, _>>()?;
                    out.insert(key, Value::Array(items));
                }
                _ => {}
            }
        }
    }
    Ok(Value::Object(out))
}

fn hook_json(h: &Hook) -> Value {
    match h {
        Hook::Command { command, params } => json!({"command": command, "params": params}),
        Hook::Python { python } => json!({"python": python}),
    }
}

/// The canonical bytes of the key of a step: its knobs, params, hooks and input digests.
/// Params, hooks and input files change the outputs too, so they ride along with the knobs.
#[must_use]
pub fn step_key_bytes(step: &Step, knobs: &BTreeMap<String, KnobValue>, inputs: &Value) -> Vec<u8> {
    let knobs = serde_json::to_value(knobs).unwrap_or(Value::Null);
    let key = json!({
        "inputs": inputs,
        "knobs": knobs,
        "params": step.params,
        "post": step.post.iter().map(hook_json).collect::<Vec<_>>(),
        "pre": step.pre.iter().map(hook_json).collect::<Vec<_>>(),
    });
    canonical_bytes(&key)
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

/// The hashes of the `needed` steps, their input chains and the producers of their inputs,
/// in file order. A disabled step keeps the hash of its input and its files are not read,
/// so a child of a disabled step is hashed as if the disabled step were absent.
///
/// # Errors
/// The errors of [`input_digests`].
pub fn step_hashes(
    reg: &Registry,
    flow: &Flow,
    res: &Resolution,
    needed: &[usize],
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
        let step = &flow.steps[i];
        if let Some(p) = step.input {
            marked[p] = true;
        }
        if !step.enabled {
            continue;
        }
        for part in parts(step) {
            let Some(cmd) = reg.command(part.command) else {
                continue;
            };
            for param in cmd.meta().inputs {
                for path in paths(part.param(param)) {
                    if let Some(j) = producer(reg, flow, i, path) {
                        marked[j] = true;
                    }
                }
            }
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
            None => CheckpointHash::root(b"empty"),
        };
        if !step.enabled {
            out.hashes[i] = Some(input);
            continue;
        }
        let knobs = step_knobs(reg, step, &res.for_step(reg, flow, i));
        let inputs = input_digests(reg, flow, i, &out.hashes)?;
        let key = step_key_bytes(step, &knobs, &inputs);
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
    /// The digests of the input files.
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

/// Builds `config.lock` for the selected `steps`. Disabled steps and steps without a hash
/// are left out.
#[must_use]
pub fn config_lock(
    reg: &Registry,
    flow: &Flow,
    steps: &[usize],
    res: &Resolution,
    hashes: &StepHashes,
    identity: &Identity,
) -> ConfigLock {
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
        let (Some(h), Some(inputs), true) = (hashes.hashes[i], &hashes.inputs[i], step.enabled)
        else {
            continue;
        };
        lock.steps.insert(
            step.path.as_str().to_owned(),
            StepLock {
                command: step.command.clone(),
                hash: h.to_string(),
                knobs: step_knobs(reg, step, &res.for_step(reg, flow, i)),
                inputs: inputs.clone(),
            },
        );
    }
    let value = serde_json::to_value(&lock).unwrap_or(Value::Null);
    lock.hash = blake3_text(&canonical_bytes(&value));
    lock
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

    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_api::knob::Knobs;
    use sc_db::library::{DelayKind, Library, Meta, encode};
    use sc_kernel::Ctx;
    use serde::Deserialize;

    use super::*;
    use crate::knobs::{DiagKnobs, RunKnobs};
    use crate::resolve::{parse_set, resolve};

    sc_api::knobs! {
        /// Demo knobs.
        pub struct DemoKnobs in "demo" {
            /// Density.
            density: f64 = 0.7, range(0.0, 1.0), proposed, experimental, semantic;
            /// Threads.
            threads: i64 = 1, range(0, 64), proposed, experimental, non_semantic;
        }
    }

    sc_api::knobs! {
        /// Other knobs.
        pub struct OtherKnobs in "other" {
            /// X.
            x: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct Paths {
        path: Option<String>,
        files: Option<Vec<String>>,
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
            CommandMeta {
                id: self.0,
                doc: "A test command.",
                kind: CommandKind::Query,
                undoable: false,
                cancellable: false,
                stability: Stability::Experimental,
                knobs: if self.0 == "other.run" {
                    &["other"]
                } else if self.0 == "demo.run" {
                    &["demo"]
                } else {
                    &[]
                },
                inputs: self.1,
                outputs: self.2,
            }
        }

        fn run(&self, _: &mut Ctx, p: Paths) -> Result<(), Diagnostic> {
            drop((p.path, p.files, p.out));
            Ok(())
        }
    }

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(DemoKnobs::defs());
        r.add_knobs(OtherKnobs::defs());
        r.add(Box::new(Cmd("demo.run", &[], &[])));
        r.add(Box::new(Cmd("other.run", &[], &[])));
        r.add(Box::new(Cmd("t.read", &["path", "files"], &[])));
        r.add(Box::new(Cmd("t.write", &[], &["out"])));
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

        fn lock(&self) -> String {
            let id = Identity::new(&BuildId::from_parts("0.0.0", None, false));
            let lock = config_lock(
                &self.reg,
                &self.flow,
                &self.all(),
                &self.res,
                &self.hashes(),
                &id,
            );
            toml::to_string(&lock).unwrap()
        }

        fn local(&self) -> String {
            toml::to_string(&config_local(&self.reg, &self.res)).unwrap()
        }
    }

    fn code<T>(r: Result<T, Diagnostic>) -> String {
        r.err().unwrap().code.as_str().to_owned()
    }

    const TWO: &str = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\
                       [[step]]\npath = \"b\"\ncommand = \"demo.run\"\n";

    #[test]
    fn identity_matches_the_build() {
        let id = Identity::new(&BuildId::from_parts(
            "1.2.3",
            Some("0123456789abcdef"),
            false,
        ));
        assert_eq!(id.tool, "1.2.3+0123456789ab");
        assert_eq!(id.arch, std::env::consts::ARCH);
        assert_ne!(id.isa, "");
        if cfg!(target_arch = "x86_64") {
            assert!(id.isa.starts_with("x86-64"));
        } else {
            assert_eq!(id.isa, id.arch);
        }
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
        assert_ne!(a.hash(0), b.hash(0));
    }

    #[test]
    fn missing_input_file() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_with(&read_flow(&dir.path().join("none.txt")), &[]);
        let e = step_hashes(&r.reg, &r.flow, &r.res, &[0]).unwrap_err();
        assert_eq!(e.code.as_str(), "APP0301");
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

    fn sclib(input_hash: u8, tool: &str) -> Vec<u8> {
        let lib = Library {
            name: "t".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay: DelayKind::Liberty,
            ref_slew: None,
            inputs: Vec::new(),
            layers: Vec::new(),
            sites: Vec::new(),
            masters: Vec::new(),
            families: Vec::new(),
            footprints: Vec::new(),
        };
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
        let id = Identity::new(&BuildId::from_parts("0.0.0", None, false));
        let lock = config_lock(&r.reg, &r.flow, &[0, 1], &r.res, &r.hashes(), &id);
        assert_eq!(lock.schema, r.reg.schema_hash());
        assert_eq!(lock.steps.len(), 2);
        assert_eq!(lock.steps["a"].hash, r.hash(0).to_string());
        assert_ne!(lock.hash, "");
        assert!(lock.steps["a"].knobs.contains_key("demo.density"));
        assert!(!lock.steps["a"].knobs.contains_key("other.x"));
        assert!(lock.knobs.contains_key("other.x"));
    }
}
