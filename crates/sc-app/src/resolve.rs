//! Knob resolution: defaults, flow `[knobs]`, step `knobs`, then `--set`.
//!
//! A higher level replaces the value of a lower one whole. A `Map` knob such as
//! `diag.policy` is replaced, never merged. The same rule holds for every knob type.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use serde_json::Value;

use crate::codes;
use crate::flow::{Flow, Hook};
use crate::registry::Registry;

use craft_cmd_base::knob_value;

/// Knobs that are set once for a whole run. A step's `knobs` may not set them.
pub const RUN_SCOPED: &[&str] = &["run.threads"];

/// Walks a knob table into `knob name -> checked value`.
fn flatten(
    reg: &Registry,
    prefix: &str,
    t: &toml::Table,
    out: &mut BTreeMap<String, KnobValue>,
) -> Result<(), Diagnostic> {
    for (k, v) in t {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        let unknown = || {
            Diagnostic::new(
                codes::KNOB_UNKNOWN,
                format!("unknown knob `{path}`; see the knobs reference page"),
            )
        };
        if let Some(def) = reg.knob(&path) {
            let value = def.check(&knob_value(&path, v)?)?;
            if out.insert(path.clone(), value).is_some() {
                return Err(Diagnostic::new(
                    codes::KNOB_TWICE,
                    format!("knob `{path}` is set twice in one table"),
                ));
            }
        } else if let toml::Value::Table(sub) = v {
            if sub.is_empty() {
                return Err(unknown());
            }
            flatten(reg, &path, sub, out)?;
        } else {
            return Err(unknown());
        }
    }
    Ok(())
}

/// The knob namespaces declared by the command of `step` and its hook commands.
pub(crate) fn namespaces<'a>(reg: &'a Registry, step: &'a crate::flow::Step) -> Vec<&'a str> {
    let mut commands = vec![step.command.as_str()];
    for h in step.pre.iter().chain(&step.post) {
        if let Hook::Command { command, .. } = h {
            commands.push(command);
        }
    }
    let mut out: Vec<&str> = commands
        .iter()
        .filter_map(|c| reg.command(c))
        .flat_map(|c| c.meta().knobs.iter().copied())
        .collect();
    // The passes of a named pipeline add their own namespaces to the command's, so the knobs
    // of a generic pass are both visible to the step and in its key.
    if let Some(text) = &step.pipeline
        && let Ok(p) = crate::pipeline::check(reg, step.path.as_str(), &step.command, text)
    {
        out.extend(p.namespaces());
    }
    out
}

/// The indices of the enabled steps of `flow` that can read the semantic knob `name`: those whose
/// command or hooks declare a namespace that holds it. These are the steps whose hash holds the
/// knob. None for a knob that is not semantic or not known.
#[must_use]
pub fn readers(reg: &Registry, flow: &Flow, name: &str) -> Vec<usize> {
    if !reg.knob(name).is_some_and(|d| d.class.is_semantic()) {
        return Vec::new();
    }
    flow.steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && reads(reg, s, name))
        .map(|(i, _)| i)
        .collect()
}

/// The knob namespaces that only some phases of `optimize` read, with the phases that read
/// them. The command declares the whole `opt` tree for all its phases, but the phases `setup`,
/// `restructure` (its rounds run the setup repair and judge by its band), `hold` and `recovery`
/// (it holds the endpoints to the margin of the setup repair and guards hold by its ripple)
/// alone read `opt.repair_timing`, the phase `rebuffer` alone reads `opt.rebuffer`, the phase
/// `restructure` alone reads `opt.restructure` and the phase `recovery` alone reads
/// `opt.recovery`. The presets read `opt.restructure.enabled` and `opt.recovery.enabled`, and a
/// step with no `phases` holds every knob of the tree.
pub const PHASE_READERS: [(&str, &[&str]); 4] = [
    (
        "opt.repair_timing",
        &["setup", "restructure", "hold", "recovery"],
    ),
    ("opt.rebuffer", &["rebuffer"]),
    ("opt.restructure", &["restructure"]),
    ("opt.recovery", &["recovery"]),
];

/// True if `step` is an `optimize` step that names its phases, none of which reads the knob
/// `name` of a namespace in [`PHASE_READERS`]. A step with hooks or a pipeline, or with no `phases`
/// (the preset of its stage), is never hidden from a knob: it may read it.
pub(crate) fn phase_hidden(step: &crate::flow::Step, name: &str) -> bool {
    if step.command != "optimize" || !step.pre.is_empty() || !step.post.is_empty() {
        return false;
    }
    if step.pipeline.is_some() {
        return false;
    }
    let Some(list) = step.params.get("phases").and_then(Value::as_array) else {
        return false;
    };
    PHASE_READERS
        .iter()
        .find(|(ns, _)| craft_api::knob::in_namespace(name, ns))
        .is_some_and(|(_, readers)| {
            !list
                .iter()
                .any(|p| p.as_str().is_some_and(|p| readers.contains(&p)))
        })
}

/// True if `step` can read the semantic knob `name`: a namespace of its command, hooks or
/// pipeline holds it and no phase list rules it out. These are the knobs in its step hash.
pub(crate) fn reads(reg: &Registry, step: &crate::flow::Step, name: &str) -> bool {
    readable(name, &namespaces(reg, step)) && !phase_hidden(step, name)
}

/// True if semantic knob `name` is readable by a command with these namespaces.
pub(crate) fn readable(name: &str, namespaces: &[&str]) -> bool {
    (name.starts_with("run.") && name != "run.effort")
        || name.starts_with("diag.")
        || namespaces
            .iter()
            .any(|ns| craft_api::knob::in_namespace(name, ns))
}

fn in_step(d: Diagnostic, step: &str) -> Diagnostic {
    d.with_step(Some(step.to_owned()))
}

/// The checks of the `pipeline` keys that need the knob values: a `--set` of a knob that a pass
/// option of the step also sets (`APP0122`), and the passes named against their enable knobs
/// (`APP0120`, `APP0121`). `steps` holds the knob tables of the steps.
fn pipelines(
    reg: &Registry,
    flow: &Flow,
    base: &KnobValues,
    steps: &[BTreeMap<String, KnobValue>],
    set: &BTreeMap<String, KnobValue>,
) -> Result<(), Diagnostic> {
    for (st, table) in flow.steps.iter().zip(steps) {
        let Some(text) = &st.pipeline else { continue };
        let step = st.path.as_str();
        let p = crate::pipeline::check(reg, step, &st.command, text)?;
        for knob in p.option_knobs() {
            if set.contains_key(knob) {
                return Err(in_step(
                    Diagnostic::new(
                        codes::PIPELINE_SET_CONFLICT,
                        format!(
                            "knob `{knob}` is set by `--set` and by a pass option of step `{step}`"
                        ),
                    ),
                    step,
                ));
            }
        }
        let mut values = base.clone();
        for (k, v) in table.iter().chain(set) {
            values.insert(k.clone(), v.clone());
        }
        p.check_gates(step, &values)?;
    }
    Ok(())
}

/// The resolved knobs of a flow.
#[derive(Debug)]
pub struct Resolution {
    /// Defaults, then the flow table.
    base: KnobValues,
    /// The names of the flow table.
    base_given: std::collections::BTreeSet<String>,
    /// The knobs of each step's table.
    steps: Vec<BTreeMap<String, KnobValue>>,
    /// The `--set` values.
    set: BTreeMap<String, KnobValue>,
    /// `base` with `set` applied.
    global: KnobValues,
}

/// The `--set` values checked against the knobs of the registry, by name: what `siliconcraft run` and
/// `siliconcraft serve` both do with them.
///
/// # Errors
/// `APP0201` for a name that is no knob, and `API0004` if a value does not fit its knob.
pub fn check_set(
    reg: &Registry,
    set: &[(String, KnobValue)],
) -> Result<BTreeMap<String, KnobValue>, Diagnostic> {
    let mut chosen = BTreeMap::new();
    for (name, v) in set {
        let Some(def) = reg.knob(name) else {
            return Err(Diagnostic::new(
                codes::KNOB_UNKNOWN,
                format!("unknown knob `{name}` in `--set`; see the knobs reference page"),
            ));
        };
        chosen.insert(name.clone(), def.check(v)?);
    }
    Ok(chosen)
}

/// Resolves the knobs of a flow with the `--set` values. Two `--set` values for one
/// knob: the later one wins.
///
/// # Errors
/// `APP0201` to `APP0205`, and `API0004` if a value does not fit its knob. An error in
/// a step's table names the step.
pub fn resolve(
    reg: &Registry,
    flow: &Flow,
    set: &[(String, KnobValue)],
) -> Result<Resolution, Diagnostic> {
    let mut base = KnobValues::new();
    for def in reg.knobs() {
        base.insert(def.name.clone(), def.default.clone());
    }
    let mut table = BTreeMap::new();
    flatten(reg, "", &flow.knobs, &mut table)?;
    let mut base_given = std::collections::BTreeSet::new();
    for (k, v) in table {
        base_given.insert(k.clone());
        base.insert(k, v);
    }
    let mut steps = Vec::new();
    for st in &flow.steps {
        let step = st.path.as_str();
        let mut table = BTreeMap::new();
        flatten(reg, "", &st.knobs, &mut table).map_err(|d| in_step(d, step))?;
        if let Some(name) = RUN_SCOPED.iter().find(|n| table.contains_key(**n)) {
            return Err(in_step(
                Diagnostic::new(
                    codes::KNOB_RUN_SCOPED,
                    format!(
                        "knob `{name}` applies to the whole run and cannot be set in step `{step}`; \
                         set it in the flow `[knobs]` or with `--set`"
                    ),
                ),
                step,
            ));
        }
        let ns = namespaces(reg, st);
        for name in table.keys() {
            if reg.knob(name).is_some_and(|d| d.class.is_semantic()) && !readable(name, &ns) {
                return Err(in_step(
                    Diagnostic::new(
                        codes::KNOB_STEP_NAMESPACE,
                        format!(
                            "knob `{name}` is outside the knob namespaces of step `{step}` \
                             and its hooks, so the step cannot read it"
                        ),
                    ),
                    step,
                ));
            }
        }
        steps.push(table);
    }
    let chosen = check_set(reg, set)?;
    pipelines(reg, flow, &base, &steps, &chosen)?;
    let mut global = base.clone();
    for (k, v) in &chosen {
        global.insert(k.clone(), v.clone());
    }
    for k in chosen.keys().chain(&base_given) {
        global.mark_given(k);
    }
    Ok(Resolution {
        base,
        base_given,
        steps,
        set: chosen,
        global,
    })
}

impl Resolution {
    /// All knobs with their final run-level values: defaults, flow table and `--set`.
    #[must_use]
    pub fn global(&self) -> &KnobValues {
        &self.global
    }

    /// The knobs step `i` of `flow` can read: the global values plus the step's own
    /// table, with `--set` applied last. Semantic knobs are cut to the namespaces
    /// declared by the commands of the step and its hooks. All `run.*`, `diag.*` and
    /// non-semantic knobs stay.
    ///
    /// # Panics
    /// If `i` is not a step of `flow`.
    #[must_use]
    pub fn for_step(&self, reg: &Registry, flow: &Flow, i: usize) -> KnobValues {
        let mut v = self.base.clone();
        for (k, x) in &self.steps[i] {
            v.insert(k.clone(), x.clone());
        }
        for (k, x) in &self.set {
            v.insert(k.clone(), x.clone());
        }
        let step = &flow.steps[i];
        let namespaces = namespaces(reg, step);
        let mut out = KnobValues::new();
        for (name, x) in v.iter() {
            let keep = match reg.knob(name) {
                Some(def) if def.class.is_semantic() => readable(name, &namespaces),
                _ => true,
            };
            if keep {
                out.insert(name.clone(), x.clone());
                if self.base_given.contains(name)
                    || self.steps[i].contains_key(name)
                    || self.set.contains_key(name)
                {
                    out.mark_given(name);
                }
            }
        }
        out
    }

    /// True if the table of step `i` sets knob `name` and `--set` does not override it.
    ///
    /// # Panics
    /// If `i` is not a step of the flow.
    #[must_use]
    pub fn step_owns(&self, i: usize, name: &str) -> bool {
        self.steps[i].contains_key(name) && !self.set.contains_key(name)
    }

    /// The semantic knobs (class `semantic` or `opt_out`) of `v`.
    #[must_use]
    pub fn semantic(&self, reg: &Registry, v: &KnobValues) -> BTreeMap<String, KnobValue> {
        v.iter()
            .filter(|(n, _)| reg.knob(n).is_some_and(|d| d.class.is_semantic()))
            .map(|(n, x)| (n.clone(), x.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::knob::Knobs;
    use craft_cmd_base::parse_set;
    use craft_kernel::Ctx;

    use super::*;
    use crate::knobs::{DiagKnobs, RunKnobs};

    craft_api::knobs! {
        /// Demo knobs.
        pub struct DemoKnobs in "demo" {
            /// Density.
            density: f64 = 0.7, range(0.0, 1.0), proposed, experimental, semantic;
            /// Threads.
            threads: i64 = 1, range(0, 64), proposed, experimental, non_semantic;
            /// Count.
            count: i64 = 1, range(0, 64), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// Other knobs.
        pub struct OtherKnobs in "other" {
            /// X.
            x: i64 = 1, range(0, 9), proposed, experimental, semantic;
        }
    }

    struct Cmd(&'static str, &'static [&'static str]);

    impl Command<Ctx> for Cmd {
        type Params = ();
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                self.0,
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                self.1,
                &[],
            )
            .with_stub_help()
        }

        fn run(&self, _: &mut Ctx, (): ()) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(DemoKnobs::defs());
        r.add_knobs(OtherKnobs::defs());
        r.add(Box::new(Cmd("demo.run", &["demo"])));
        r.add(Box::new(Cmd("other.run", &["other"])));
        r.finish().unwrap()
    }

    fn flow(reg: &Registry, text: &str) -> Flow {
        Flow::parse(text, "f.toml", reg).unwrap()
    }

    fn step(path: &str, extra: &str) -> String {
        format!("[[step]]\npath = \"{path}\"\ncommand = \"demo.run\"\n{extra}\n")
    }

    fn code<T>(r: Result<T, Diagnostic>) -> String {
        r.err().unwrap().code().as_str().to_owned()
    }

    fn global(text: &str, set: &[&str]) -> KnobValues {
        let r = reg();
        let f = flow(&r, text);
        let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
        resolve(&r, &f, &set).unwrap().global().clone()
    }

    fn density(v: &KnobValues) -> Option<&KnobValue> {
        v.get("demo.density")
    }

    fn map(pairs: &[(&str, &str)]) -> KnobValue {
        KnobValue::Map(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }

    #[test]
    fn nested_and_quoted_keys_agree() {
        let a = global("[knobs]\ndemo.density = 0.5\n", &[]);
        let b = global("[knobs]\n\"demo.density\" = 0.5\n", &[]);
        let c = global("[knobs.demo]\ndensity = 0.5\n", &[]);
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(density(&a), Some(&KnobValue::Float(0.5)));
    }

    #[test]
    fn map_knob_takes_table() {
        let g = global("[knobs]\ndiag.policy = { DB0001 = \"deny\" }\n", &[]);
        assert_eq!(g.get("diag.policy"), Some(&map(&[("DB0001", "deny")])));
    }

    #[test]
    fn map_set_replaces() {
        let text = format!(
            "[knobs]\ndiag.policy = {{ DB0001 = \"deny\" }}\n{}",
            step("a", "knobs = { \"diag.policy\" = { DB0003 = \"warn\" } }")
        );
        let r = reg();
        let f = flow(&r, &text);
        let res = resolve(&r, &f, &[]).unwrap();
        assert_eq!(
            res.global().get("diag.policy"),
            Some(&map(&[("DB0001", "deny")]))
        );
        assert_eq!(
            res.for_step(&r, &f, 0).get("diag.policy"),
            Some(&map(&[("DB0003", "warn")]))
        );
        let set = [parse_set("diag.policy={DB0002=\"allow\"}").unwrap()];
        let res = resolve(&r, &f, &set).unwrap();
        assert_eq!(
            res.global().get("diag.policy"),
            Some(&map(&[("DB0002", "allow")]))
        );
        assert_eq!(
            res.for_step(&r, &f, 0).get("diag.policy"),
            Some(&map(&[("DB0002", "allow")]))
        );
    }

    #[test]
    fn unknown_knob_is_an_error() {
        let r = reg();
        let f = flow(&r, "[knobs]\ndemo.densty = 0.5\n");
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0201");
        assert!(d.message.contains("demo.densty"), "{}", d.message);
        let set = [parse_set("demo.densty=0.5").unwrap()];
        let f = flow(&r, "");
        assert_eq!(code(resolve(&r, &f, &set)), "APP0201");
        let f = flow(&r, "[knobs]\nnope = []\n");
        assert_eq!(code(resolve(&r, &f, &[])), "APP0201");
        let f = flow(&r, "[knobs]\nnope = {}\n");
        assert_eq!(code(resolve(&r, &f, &[])), "APP0201");
    }

    #[test]
    fn int_for_float_ok_float_for_int_rejected() {
        let g = global("[knobs]\ndemo.density = 1\n", &[]);
        assert_eq!(density(&g), Some(&KnobValue::Float(1.0)));
        let r = reg();
        let f = flow(&r, "[knobs]\ndemo.count = 2.0\n");
        assert_eq!(code(resolve(&r, &f, &[])), "API0004");
        let f = flow(&r, "[knobs]\ndemo.density = 2\n");
        assert_eq!(code(resolve(&r, &f, &[])), "API0004");
    }

    #[test]
    fn same_knob_twice() {
        let r = reg();
        let f = flow(&r, "[knobs]\ndemo.density = 0.5\n\"demo.density\" = 0.6\n");
        assert_eq!(code(resolve(&r, &f, &[])), "APP0204");
        let f = flow(
            &r,
            "[knobs]\n\"demo.density\" = 0.6\n[knobs.demo]\ndensity = 0.5\n",
        );
        assert_eq!(code(resolve(&r, &f, &[])), "APP0204");
        let f = flow(
            &r,
            &step(
                "a",
                "knobs = { demo.density = 0.5, \"demo.density\" = 0.6 }",
            ),
        );
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0204");
        assert_eq!(d.step.as_deref(), Some("a"));
    }

    #[test]
    fn precedence() {
        let text = format!(
            "[knobs]\ndemo.density = 0.6\n{}",
            step("a", "knobs = { \"demo.density\" = 0.4 }")
        );
        let r = reg();
        let f = flow(&r, &text);
        let res = resolve(&r, &f, &[]).unwrap();
        assert_eq!(density(res.global()), Some(&KnobValue::Float(0.6)));
        assert_eq!(
            density(&res.for_step(&r, &f, 0)),
            Some(&KnobValue::Float(0.4))
        );
        let set = [parse_set("demo.density=0.5").unwrap()];
        let res = resolve(&r, &f, &set).unwrap();
        assert_eq!(density(res.global()), Some(&KnobValue::Float(0.5)));
        assert_eq!(
            density(&res.for_step(&r, &f, 0)),
            Some(&KnobValue::Float(0.5))
        );
        let res = resolve(&r, &flow(&r, &step("a", "")), &[]).unwrap();
        assert_eq!(density(res.global()), Some(&KnobValue::Float(0.7)));
    }

    #[test]
    fn parse_set_forms() {
        assert_eq!(
            parse_set("demo.density=0.5").unwrap(),
            ("demo.density".to_owned(), KnobValue::Float(0.5))
        );
        assert_eq!(
            parse_set("kernel.backend.demo=gpu").unwrap(),
            (
                "kernel.backend.demo".to_owned(),
                KnobValue::Str("gpu".into())
            )
        );
        assert_eq!(
            parse_set("diag.policy={DB0001=\"deny\"}").unwrap(),
            ("diag.policy".to_owned(), map(&[("DB0001", "deny")]))
        );
        assert_eq!(
            parse_set("diag.deny_warnings=true").unwrap().1,
            KnobValue::Bool(true)
        );
        assert_eq!(code(parse_set("nope")), "APP0202");
        let d = parse_set("x={a=1}").unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains('x'), "{}", d.message);
        assert_eq!(code(parse_set("x=nan")), "APP0203");
        assert_eq!(code(parse_set("x=[1]")), "APP0203");
        assert_eq!(code(parse_set("x=[\"a\", 2]")), "APP0203");
        let d = parse_set("x=[\"a\", 2]").unwrap_err();
        assert!(d.message.contains("#1"), "{}", d.message);
        assert_eq!(
            parse_set("synth.dont_use=[\"b*\", \"a?\"]").unwrap(),
            (
                "synth.dont_use".to_owned(),
                KnobValue::List(vec!["b*".into(), "a?".into()])
            )
        );
        assert_eq!(parse_set("x=[]").unwrap().1, KnobValue::List(Vec::new()));
    }

    #[test]
    fn datetime_knob_rejected() {
        let r = reg();
        let f = flow(&r, "[knobs]\n\"run.seed\" = 1979-05-27\n");
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains("run.seed"), "{}", d.message);
        let d = parse_set("run.seed=1979-05-27").unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains("run.seed"), "{}", d.message);
    }

    #[test]
    fn run_threads_is_run_scoped() {
        let r = reg();
        let f = flow(&r, &step("a", "knobs = { \"run.threads\" = 4 }"));
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0205");
        assert_eq!(d.step.as_deref(), Some("a"));
        let f = flow(&r, &step("a", "knobs = { run.threads = 4 }"));
        assert_eq!(code(resolve(&r, &f, &[])), "APP0205");
        let f = flow(&r, &format!("[knobs]\nrun.threads = 4\n{}", step("a", "")));
        let res = resolve(&r, &f, &[]).unwrap();
        assert_eq!(res.global().get("run.threads"), Some(&KnobValue::Int(4)));
        let set = [parse_set("run.threads=2").unwrap()];
        let res = resolve(&r, &flow(&r, &step("a", "")), &set).unwrap();
        assert_eq!(res.global().get("run.threads"), Some(&KnobValue::Int(2)));
    }

    #[test]
    fn undeclared_knob_unreadable() {
        let r = reg();
        let f = flow(&r, &step("a", ""));
        let res = resolve(&r, &f, &[]).unwrap();
        assert!(res.global().get("other.x").is_some());
        let v = res.for_step(&r, &f, 0);
        assert!(v.get("demo.density").is_some());
        assert!(v.get("demo.threads").is_some());
        assert!(v.get("run.seed").is_some());
        assert!(v.get("diag.policy").is_some());
        assert!(v.get("other.x").is_none());
        assert_eq!(code(OtherKnobs::from_values(&v)), "API0003");
        assert!(DemoKnobs::from_values(&v).is_ok());
    }

    #[test]
    fn the_readers_of_a_knob_are_the_steps_that_declare_its_namespace() {
        let r = reg();
        let text = format!(
            "{}{}[[step]]\npath = \"c\"\ncommand = \"other.run\"\n",
            step("a", ""),
            step("b", "enabled = false")
        );
        let f = flow(&r, &text);
        assert_eq!(readers(&r, &f, "demo.density"), vec![0]);
        assert_eq!(readers(&r, &f, "other.x"), vec![2]);
        // A non-semantic knob and an unknown one have no readers.
        assert_eq!(readers(&r, &f, "demo.threads"), Vec::<usize>::new());
        assert_eq!(readers(&r, &f, "demo.nothing"), Vec::<usize>::new());
    }

    #[test]
    fn a_knob_given_a_value_is_marked_also_at_its_default() {
        let r = reg();
        // The flow table, the step table and `--set` each give one knob its default value.
        let f = flow(
            &r,
            &format!(
                "[knobs]\ndemo.density = 0.7\n{}",
                step("a", "knobs = { \"demo.count\" = 1 }")
            ),
        );
        let set = [parse_set("demo.threads=1").unwrap()];
        let res = resolve(&r, &f, &set).unwrap();
        let v = res.for_step(&r, &f, 0);
        for n in ["demo.density", "demo.count", "demo.threads"] {
            assert!(v.is_given(n), "{n}");
        }
        assert!(!v.is_given("run.seed"));
        // The marks are no part of the values.
        let plain = resolve(&r, &flow(&r, &step("a", "")), &[]).unwrap();
        assert_eq!(plain.for_step(&r, &f, 0), v);
        assert!(res.global().is_given("demo.density") && res.global().is_given("demo.threads"));
    }

    #[test]
    fn run_effort_is_read_only_by_the_steps_that_declare_it() {
        let mut r = Registry::new();
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(DemoKnobs::defs());
        r.add(Box::new(Cmd("demo.run", &["demo"])));
        r.add(Box::new(Cmd("eff.run", &["run.effort"])));
        let r = r.finish().unwrap();
        let text = "[[step]]\npath = \"a\"\ncommand = \"demo.run\"\n\n\
                    [[step]]\npath = \"b\"\ncommand = \"eff.run\"\n";
        let f = flow(&r, text);
        let res = resolve(&r, &f, &[parse_set("run.effort=low").unwrap()]).unwrap();
        assert!(res.for_step(&r, &f, 0).get("run.effort").is_none());
        assert!(res.for_step(&r, &f, 1).get("run.effort").is_some());
        // The other run knobs stay readable by every step.
        assert!(res.for_step(&r, &f, 0).get("run.seed").is_some());
    }

    #[test]
    fn step_knob_outside_namespaces() {
        let r = reg();
        let f = flow(&r, &step("a", "knobs = { \"other.x\" = 3 }"));
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0206");
        assert_eq!(d.step.as_deref(), Some("a"));
        // Non-semantic, run.* and declared knobs are fine; so are flow and --set.
        let ok = step(
            "a",
            "knobs = { \"demo.threads\" = 2, \"run.seed\" = 3, \"demo.count\" = 2 }",
        );
        assert!(resolve(&r, &flow(&r, &ok), &[]).is_ok());
        let f = flow(&r, &format!("[knobs]\nother.x = 3\n{}", step("a", "")));
        let set = [parse_set("other.x=4").unwrap()];
        assert!(resolve(&r, &f, &set).is_ok());
        let hook = step(
            "a",
            "knobs = { \"other.x\" = 3 }\n[[step.pre]]\ncommand = \"other.run\"\n",
        );
        assert!(resolve(&r, &flow(&r, &hook), &[]).is_ok());
    }

    #[test]
    fn empty_set_name_is_malformed() {
        assert_eq!(code(parse_set("=5")), "APP0202");
        assert_eq!(code(parse_set("  =5")), "APP0202");
    }

    #[test]
    fn later_set_wins() {
        let r = reg();
        let f = flow(&r, &step("a", ""));
        let set = [
            parse_set("demo.density=0.2").unwrap(),
            parse_set("demo.density=0.3").unwrap(),
        ];
        let res = resolve(&r, &f, &set).unwrap();
        assert_eq!(density(res.global()), Some(&KnobValue::Float(0.3)));
        assert_eq!(
            density(&res.for_step(&r, &f, 0)),
            Some(&KnobValue::Float(0.3))
        );
    }

    #[test]
    fn nan_in_flow_table_rejected() {
        let r = reg();
        let f = flow(&r, "[knobs]\ndemo.density = nan\n");
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(d.code().as_str(), "APP0203");
        assert!(d.message.contains("demo.density"), "{}", d.message);
    }

    #[test]
    fn step_table_errors_name_the_step() {
        let r = reg();
        let f = flow(&r, &step("a", "knobs = { \"demo.densty\" = 0.5 }"));
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(
            (d.code().as_str(), d.step.as_deref()),
            ("APP0201", Some("a"))
        );
        let f = flow(&r, &step("a", "knobs = { \"demo.density\" = 5.0 }"));
        let d = resolve(&r, &f, &[]).unwrap_err();
        assert_eq!(
            (d.code().as_str(), d.step.as_deref()),
            ("API0004", Some("a"))
        );
    }

    #[test]
    fn hook_command_namespaces_are_readable() {
        let r = reg();
        let f = flow(&r, &step("a", "\n[[step.pre]]\ncommand = \"other.run\"\n"));
        let v = resolve(&r, &f, &[]).unwrap().for_step(&r, &f, 0);
        assert!(OtherKnobs::from_values(&v).is_ok());
    }

    #[test]
    fn semantic_lists_semantic_knobs_only() {
        let r = reg();
        let f = flow(&r, &step("a", ""));
        let res = resolve(&r, &f, &[]).unwrap();
        let s = res.semantic(&r, res.global());
        assert!(s.contains_key("demo.density") && s.contains_key("run.seed"));
        assert!(!s.contains_key("demo.threads") && !s.contains_key("run.threads"));
    }
}
