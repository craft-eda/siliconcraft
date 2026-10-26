//! The concrete registry of commands, knobs and diagnostic codes.

use std::collections::BTreeMap;

use sc_api::command::{CommandKind, CommandMeta, ErasedCommand, valid_id};
use sc_api::diag::{CodeInfo, Diagnostic};
use sc_api::fact::FactSet;
use sc_api::knob::{KnobDef, Knobs};
use sc_kernel::Ctx;

use crate::buildid::BuildId;
use crate::codes::{self, registered};
use crate::knobs::{DiagKnobs, RunKnobs};
use sc_frontend::FrontendKnobs;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_word::WordKnobs;
use sc_worker::WorkerKnobs;

/// The first segments of a command ID that the CLI uses for its own subcommands.
const RESERVED: [&str; 3] = ["flow", "explain", "help"];

/// The long options every CLI command takes. A parameter may not use one of these names.
pub const RESERVED_OPTIONS: [&str; 7] = [
    "run-dir", "hermetic", "set", "sarif", "color", "help", "version",
];

/// The commands, knobs and codes of the tool, each by name.
///
/// Adding never fails. A problem is recorded and [`Registry::finish`] reports the first one.
pub struct Registry {
    commands: BTreeMap<String, Box<dyn ErasedCommand<Ctx>>>,
    knobs: BTreeMap<String, KnobDef>,
    codes: BTreeMap<String, CodeInfo>,
    problems: Vec<Diagnostic>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Registry {
        Registry {
            commands: BTreeMap::new(),
            knobs: BTreeMap::new(),
            codes: BTreeMap::new(),
            problems: Vec::new(),
        }
    }

    /// A registry with every code table, the app knobs and the built-in commands.
    /// `build` is the build id; `lib.build` records it as the tool version.
    ///
    /// # Errors
    /// The first problem of [`Registry::finish`].
    pub fn standard(build: &BuildId) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        for krate in registered() {
            for table in krate.codes {
                sc_api::command::Registry::add_codes(&mut reg, table);
            }
        }
        sc_api::command::Registry::add_knobs(&mut reg, RunKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, DiagKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, LibFitKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, LibSyntheticKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, WordKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, WorkerKnobs::defs());
        sc_api::command::Registry::add_knobs(&mut reg, FrontendKnobs::defs());
        crate::builtin::add_all(&mut reg, build);
        crate::io::add_all(&mut reg, build);
        crate::synth::add_all(&mut reg);
        reg.finish()
    }

    /// Checks the whole registry and returns it.
    ///
    /// # Errors
    /// The first problem found, as an `APP00xx` diagnostic.
    pub fn finish(self) -> Result<Registry, Diagnostic> {
        if let Some(p) = self.problems.first() {
            return Err(p.clone());
        }
        if let Some(d) = self.check() {
            return Err(d);
        }
        Ok(self)
    }

    fn check(&self) -> Option<Diagnostic> {
        for id in self.commands.keys() {
            if let Some(other) = longer_key(&self.commands, id) {
                return Some(err(
                    codes::COMMAND_PREFIX,
                    format!("command `{id}` is a prefix of command `{other}`"),
                ));
            }
        }
        for (id, cmd) in &self.commands {
            let meta = cmd.meta();
            let schema = cmd.params_schema();
            for name in meta.inputs.iter().chain(meta.outputs) {
                if !is_path(&schema["properties"][*name]) {
                    return Some(err(
                        codes::IO_PARAM,
                        format!(
                            "command `{id}` declares `{name}` as an input or output, which is not a path parameter"
                        ),
                    ));
                }
            }
        }
        for (id, cmd) in &self.commands {
            let meta = cmd.meta();
            let schema = cmd.params_schema();
            let listed = |n: &str| {
                [meta.inputs, meta.outputs, meta.plain_strings]
                    .iter()
                    .any(|l| l.contains(&n))
            };
            for (name, prop) in schema["properties"]
                .as_object()
                .into_iter()
                .flat_map(|p| p.iter())
            {
                if is_path(prop) && !listed(name) {
                    return Some(err(
                        codes::PARAM_UNCLASSIFIED,
                        format!(
                            "command `{id}` has a string parameter `{name}` that is in none of `inputs`, `outputs` and `plain_strings`"
                        ),
                    ));
                }
            }
        }
        for (id, cmd) in &self.commands {
            let schema = cmd.params_schema();
            for name in schema["properties"]
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
            {
                if RESERVED_OPTIONS.contains(&name.replace('_', "-").as_str()) {
                    return Some(err(
                        codes::PARAM_RESERVED,
                        format!(
                            "command `{id}` has a parameter `{name}`, which is the name of a global option"
                        ),
                    ));
                }
            }
        }
        for (id, cmd) in &self.commands {
            if let Some(d) = check_facts(id, &cmd.meta()) {
                return Some(d);
            }
        }
        for name in self.knobs.keys() {
            if let Some(other) = longer_key(&self.knobs, name) {
                return Some(err(
                    codes::KNOB_PREFIX,
                    format!("knob `{name}` is a prefix of knob `{other}`"),
                ));
            }
        }
        for def in self.knobs.values() {
            if let Err(e) = def.check(&def.default) {
                return Some(err(
                    codes::KNOB_DEFAULT,
                    format!(
                        "the default of knob `{}` fails its check: {}",
                        def.name, e.message
                    ),
                ));
            }
        }
        for (id, cmd) in &self.commands {
            for ns in cmd.meta().knobs {
                let prefix = format!("{ns}.");
                if !self.knobs.keys().any(|k| k == ns || k.starts_with(&prefix)) {
                    return Some(err(
                        codes::NAMESPACE_UNKNOWN,
                        format!(
                            "command `{id}` declares knob namespace `{ns}`, which matches no knob"
                        ),
                    ));
                }
            }
        }
        None
    }

    /// The command `id`, if registered.
    #[must_use]
    pub fn command(&self, id: &str) -> Option<&dyn ErasedCommand<Ctx>> {
        self.commands.get(id).map(AsRef::as_ref)
    }

    /// All commands in ID order.
    pub fn commands(&self) -> impl Iterator<Item = &dyn ErasedCommand<Ctx>> {
        self.commands.values().map(AsRef::as_ref)
    }

    /// The knob `name`, if registered.
    #[must_use]
    pub fn knob(&self, name: &str) -> Option<&KnobDef> {
        self.knobs.get(name)
    }

    /// All knobs in name order.
    pub fn knobs(&self) -> impl Iterator<Item = &KnobDef> {
        self.knobs.values()
    }

    /// The hash of the knob schema: `blake3:<hex>` over the canonical JSON array of all
    /// knob definitions in name order. A change to any knob definition changes it.
    #[must_use]
    pub fn schema_hash(&self) -> String {
        let defs: Vec<&KnobDef> = self.knobs.values().collect();
        // A KnobDef always serialises; the fallback only keeps this function total.
        let value = serde_json::to_value(defs).unwrap_or(serde_json::Value::Null);
        let bytes = sc_api::json::canonical_bytes(&value);
        format!("blake3:{}", blake3::hash(&bytes).to_hex())
    }

    /// The description of diagnostic code `code`, if registered.
    #[must_use]
    pub fn code(&self, code: &str) -> Option<&CodeInfo> {
        self.codes.get(code)
    }

    /// All diagnostic codes in code order.
    pub fn codes(&self) -> impl Iterator<Item = &CodeInfo> {
        self.codes.values()
    }
}

impl sc_api::command::Registry<Ctx> for Registry {
    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        let id = cmd.meta().id;
        if !valid_id(id) {
            self.problems.push(err(
                codes::COMMAND_ID,
                format!("command ID `{id}` is not valid"),
            ));
        } else if RESERVED.contains(&id.split('.').next().unwrap_or_default()) {
            self.problems.push(err(
                codes::COMMAND_RESERVED,
                format!("command ID `{id}` starts with a reserved word"),
            ));
        } else if self.commands.contains_key(id) {
            self.problems.push(err(
                codes::COMMAND_DUPLICATE,
                format!("command `{id}` is registered twice"),
            ));
        } else {
            self.commands.insert(id.to_owned(), cmd);
        }
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        for def in defs {
            if !valid_id(&def.name) {
                self.problems.push(err(
                    codes::KNOB_NAME,
                    format!("knob name `{}` is not valid", def.name),
                ));
            } else if self.knobs.contains_key(&def.name) {
                self.problems.push(err(
                    codes::KNOB_DUPLICATE,
                    format!("knob `{}` is registered twice", def.name),
                ));
            } else {
                self.knobs.insert(def.name.clone(), def);
            }
        }
    }

    fn add_codes(&mut self, codes: &[CodeInfo]) {
        for info in codes {
            let s = info.code.as_str();
            if !info.code.is_valid() {
                self.problems.push(err(
                    codes::CODE_INVALID,
                    format!("diagnostic code `{s}` is not valid"),
                ));
            } else if self.codes.contains_key(s) {
                self.problems.push(err(
                    codes::CODE_DUPLICATE,
                    format!("diagnostic code `{s}` is registered twice"),
                ));
            } else {
                self.codes.insert(s.to_owned(), info.clone());
            }
        }
    }
}

fn err(code: sc_api::diag::Code, message: String) -> Diagnostic {
    Diagnostic::error(code, message)
}

/// Checks the fact lists of one command.
fn check_facts(id: &str, meta: &CommandMeta) -> Option<Diagnostic> {
    for (list, facts) in [
        ("requires", meta.requires),
        ("provides", meta.provides),
        ("invalidates", meta.invalidates),
    ] {
        let set: FactSet = facts.iter().copied().collect();
        if set.iter().count() != facts.len() {
            return Some(err(
                codes::FACT_DUPLICATE,
                format!("command `{id}` lists a fact twice in `{list}`"),
            ));
        }
    }
    if let Some(f) = meta.provides.iter().find(|f| meta.invalidates.contains(f)) {
        return Some(err(
            codes::FACT_CONFLICT,
            format!(
                "command `{id}` both provides and invalidates fact `{}`",
                f.name()
            ),
        ));
    }
    if meta.kind == CommandKind::Query && !(meta.provides.is_empty() && meta.invalidates.is_empty())
    {
        return Some(err(
            codes::FACT_QUERY,
            format!("query command `{id}` provides or invalidates a fact"),
        ));
    }
    None
}

/// A key of `map` that starts with `key` plus a dot.
fn longer_key<'a, V>(map: &'a BTreeMap<String, V>, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}.");
    map.range(prefix.clone()..)
        .next()
        .map(|(k, _)| k.as_str())
        .filter(|k| k.starts_with(&prefix))
}

/// True if a property schema is a string, an optional string or a list of strings.
/// Params with a `$ref`, `anyOf` or `flatten` schema are not supported and are not paths.
fn is_path(prop: &serde_json::Value) -> bool {
    let has = |v: &serde_json::Value, t: &str| match v {
        serde_json::Value::String(s) => s == t,
        serde_json::Value::Array(a) => a.iter().any(|x| x == t),
        _ => false,
    };
    let ty = &prop["type"];
    has(ty, "string") || (has(ty, "array") && has(&prop["items"]["type"], "string"))
}

#[cfg(test)]
mod tests {
    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_api::knob::{KnobClass, KnobType, KnobValue, Provenance};
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize, JsonSchema)]
    struct P {
        file: String,
        count: i64,
        opt: Option<String>,
        list: Vec<String>,
        nested: Inner,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Inner {
        x: String,
    }

    struct Cmd(CommandMeta);

    impl Command<Ctx> for Cmd {
        type Params = P;
        type Output = String;

        fn meta(&self) -> CommandMeta {
            self.0
        }

        fn run(&self, _: &mut Ctx, p: P) -> Result<String, Diagnostic> {
            Ok(format!(
                "{} {} {:?} {:?} {}",
                p.file, p.count, p.opt, p.list, p.nested.x
            ))
        }
    }

    fn meta(id: &'static str) -> CommandMeta {
        CommandMeta::new(
            id,
            "A test command.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_plain_strings(&["file", "opt", "list"])
    }

    fn knob(name: &str, default: KnobValue) -> KnobDef {
        KnobDef {
            name: name.into(),
            doc: "A test knob.".into(),
            ty: KnobType::Int { min: 0, max: 10 },
            default,
            provenance: Provenance::Proposed,
            stability: Stability::Experimental,
            class: KnobClass::Semantic,
        }
    }

    fn code_of(r: Result<Registry, Diagnostic>) -> String {
        r.err()
            .map(|d| d.code.as_str().to_owned())
            .unwrap_or_default()
    }

    fn with(cmds: Vec<CommandMeta>) -> Result<Registry, Diagnostic> {
        let mut reg = Registry::new();
        for m in cmds {
            reg.add(Box::new(Cmd(m)));
        }
        reg.finish()
    }

    #[test]
    fn standard_registry_builds() {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
        for krate in registered() {
            for table in krate.codes {
                for c in *table {
                    assert!(reg.code(c.code.as_str()).is_some(), "{}", c.code.as_str());
                }
            }
        }
        for c in [
            "API0001", "DB0001", "DB0106", "SCL0001", "LB0030", "KRN0001", "APP0001", "WRD0101",
            "BIT0201", "WRK0103",
        ] {
            assert!(reg.codes().any(|i| i.code.as_str() == c), "{c}");
        }
        for k in [
            "run.seed",
            "run.threads",
            "run.work_budget",
            "diag.policy",
            "diag.deny_warnings",
            "word.onehot_conflicts",
            "worker.hang_guard",
        ] {
            assert!(reg.knob(k).is_some(), "{k}");
        }
    }

    fn demo_registry(extra: bool) -> Registry {
        let mut reg = Registry::new();
        reg.add_knobs(vec![KnobDef {
            name: "demo.k".into(),
            doc: "Demo.".into(),
            ty: KnobType::Int { min: 0, max: 10 },
            default: KnobValue::Int(5),
            provenance: Provenance::Proposed,
            stability: Stability::Stable,
            class: KnobClass::Semantic,
        }]);
        if extra {
            reg.add_knobs(vec![knob("demo.z", KnobValue::Int(1))]);
        }
        reg.finish().unwrap()
    }

    #[test]
    fn schema_hash_golden() {
        let reg = demo_registry(false);
        let defs: Vec<&KnobDef> = reg.knobs().collect();
        let bytes = sc_api::json::canonical_bytes(&serde_json::to_value(defs).unwrap());
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            r#"[{"class":"semantic","default":5,"doc":"Demo.","name":"demo.k","provenance":"proposed","stability":"stable","ty":{"int":{"max":10,"min":0}}}]"#
        );
        assert_eq!(
            reg.schema_hash(),
            "blake3:e347948d358cc459d1642777ee8fcc20e1e738953722f11bcded6b8921010d51"
        );
    }

    #[test]
    fn schema_hash_is_stable() {
        assert_eq!(
            demo_registry(false).schema_hash(),
            demo_registry(false).schema_hash()
        );
        assert_ne!(
            demo_registry(false).schema_hash(),
            demo_registry(true).schema_hash()
        );
    }

    #[test]
    fn duplicate_command_rejected() {
        let r = with(vec![meta("a.b"), meta("a.b")]);
        assert_eq!(code_of(r), "APP0002");
    }

    #[test]
    fn invalid_command_id_rejected() {
        assert_eq!(code_of(with(vec![meta("nodot")])), "APP0001");
    }

    #[test]
    fn typo_namespace_rejected() {
        let mut m = meta("a.b");
        m.knobs = &["dmeo"];
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("demo.x", KnobValue::Int(1))]);
        reg.add(Box::new(Cmd(m)));
        assert_eq!(code_of(reg.finish()), "APP0008");
        let mut ok = meta("a.b");
        ok.knobs = &["demo"];
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("demo.x", KnobValue::Int(1))]);
        reg.add(Box::new(Cmd(ok)));
        assert!(reg.finish().is_ok());
    }

    #[test]
    fn reserved_id_rejected() {
        assert_eq!(code_of(with(vec![meta("flow.x")])), "APP0003");
    }

    #[test]
    fn prefix_id_rejected() {
        assert_eq!(code_of(with(vec![meta("a.b"), meta("a.b.c")])), "APP0004");
        assert!(with(vec![meta("a.b"), meta("a.bc")]).is_ok());
    }

    #[test]
    fn knob_prefix_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![
            knob("a.b", KnobValue::Int(1)),
            knob("a.b.c", KnobValue::Int(1)),
        ]);
        assert_eq!(code_of(reg.finish()), "APP0007");
    }

    #[test]
    fn knob_name_and_duplicate_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("Bad", KnobValue::Int(1))]);
        assert_eq!(code_of(reg.finish()), "APP0005");
        let mut reg = Registry::new();
        reg.add_knobs(vec![
            knob("a.b", KnobValue::Int(1)),
            knob("a.b", KnobValue::Int(1)),
        ]);
        assert_eq!(code_of(reg.finish()), "APP0006");
    }

    #[test]
    fn bad_knob_default_rejected() {
        let mut reg = Registry::new();
        reg.add_knobs(vec![knob("a.b", KnobValue::Int(11))]);
        assert_eq!(code_of(reg.finish()), "APP0009");
    }

    #[test]
    fn duplicate_code_rejected() {
        let mut reg = Registry::new();
        reg.add_codes(sc_api::diag::CODES);
        reg.add_codes(sc_api::diag::CODES);
        assert_eq!(code_of(reg.finish()), "APP0011");
    }

    #[test]
    fn invalid_code_rejected() {
        let bad = [CodeInfo {
            code: sc_api::diag::Code::new("x1"),
            summary: "s",
            explanation: "e",
        }];
        let mut reg = Registry::new();
        reg.add_codes(&bad);
        assert_eq!(code_of(reg.finish()), "APP0010");
    }

    #[test]
    fn bad_input_param_rejected() {
        let with_inputs = |inputs: &'static [&'static str]| {
            let mut m = meta("a.b");
            m.inputs = inputs;
            code_of(with(vec![m]))
        };
        assert_eq!(with_inputs(&["nope"]), "APP0012");
        assert_eq!(with_inputs(&["count"]), "APP0012");
        assert_eq!(with_inputs(&["nested"]), "APP0012");
        assert_eq!(with_inputs(&["file"]), "");
        assert_eq!(with_inputs(&["opt"]), "");
        assert_eq!(with_inputs(&["list"]), "");
        let mut m = meta("a.b");
        m.outputs = &["file", "opt", "list"];
        assert!(with(vec![m]).is_ok());
    }

    #[test]
    fn unclassified_string_param_rejected() {
        let code = |f: fn(CommandMeta) -> CommandMeta| code_of(with(vec![f(meta("a.b"))]));
        // `file`, `opt` and `list` are strings; each must be an input, an output or plain.
        let bare = |m: CommandMeta| m.with_plain_strings(&[]);
        assert_eq!(code(bare), "APP0017");
        assert_eq!(
            code(|m| m
                .with_plain_strings(&["opt", "list"])
                .with_outputs(&["file"])),
            ""
        );
        assert_eq!(code(|m| m.with_plain_strings(&["opt", "list"])), "APP0017");
        assert_eq!(code(|m| m.with_plain_strings(&["file", "opt", "list"])), "");
        let e = with(vec![bare(meta("a.b"))]).err().unwrap();
        assert!(
            e.message.contains("`a.b`") && e.message.contains("`file`"),
            "{}",
            e.message
        );
    }

    use sc_api::fact::Fact;

    fn mutation(f: impl FnOnce(&mut CommandMeta)) -> String {
        let mut m = meta("a.b");
        m.kind = CommandKind::Mutation;
        f(&mut m);
        code_of(with(vec![m]))
    }

    #[test]
    fn provides_and_invalidates_same_fact() {
        let c = mutation(|m| {
            m.provides = &[Fact::Placed, Fact::Legal];
            m.invalidates = &[Fact::Legal];
        });
        assert_eq!(c, "APP0013");
        let ok = mutation(|m| {
            m.requires = &[Fact::Placed];
            m.provides = &[Fact::Placed];
            m.invalidates = &[Fact::Legal];
        });
        assert_eq!(ok, "");
    }

    #[test]
    fn query_cannot_change_facts() {
        let query = |f: fn(&mut CommandMeta)| {
            let mut m = meta("a.b");
            f(&mut m);
            code_of(with(vec![m]))
        };
        assert_eq!(query(|m| m.provides = &[Fact::Placed]), "APP0014");
        assert_eq!(query(|m| m.invalidates = &[Fact::Placed]), "APP0014");
        assert_eq!(query(|m| m.requires = &[Fact::Placed]), "");
    }

    #[test]
    fn duplicate_fact_rejected() {
        assert_eq!(
            mutation(|m| m.requires = &[Fact::Placed, Fact::Placed]),
            "APP0015"
        );
        assert_eq!(
            mutation(|m| m.provides = &[Fact::Netlist, Fact::Netlist]),
            "APP0015"
        );
        assert_eq!(
            mutation(|m| m.invalidates = &[Fact::Legal, Fact::Legal]),
            "APP0015"
        );
    }
}
