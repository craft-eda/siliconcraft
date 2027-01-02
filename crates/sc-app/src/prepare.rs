//! `prepare`: every check that can run before a step runs.
//!
//! It selects the steps, resolves the knobs, checks the severity policy of every selected
//! step, the Python hooks, the hermetic rules, the step hashes and the step contracts. It
//! runs before any step runs and before a run directory is claimed.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobClass, KnobValue};
use craft_worker::Workers;

use crate::codes;
use crate::config::{Identity, StepHashes, step_hashes_seeded};
use crate::contract::{Contracts, check_contracts_seeded};
use crate::flow::{Flow, Hook};
use crate::policy::Policy;
use crate::registry::Registry;
use crate::resolve::{Resolution, resolve};
use craft_api::fact::FactSet;
use craft_cmd_base::BuildId;
use craft_db::checkpoint::CheckpointHash;

/// The options of one run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Start at this step.
    pub from: Option<String>,
    /// Stop after this step.
    pub to: Option<String>,
    /// The `--set` values, in order.
    pub set: Vec<(String, KnobValue)>,
    /// Reject determinism opt-outs, Python hooks and an unknown build id.
    pub hermetic: bool,
    /// True for a front-end that can run Python hooks. The CLI passes false.
    pub python: bool,
    /// The build id of the tool.
    pub build: BuildId,
    /// The pinned workers. The pins go to the identity and to the tool version of every
    /// checkpoint.
    pub workers: Workers,
}

/// A checked run, ready to start.
#[derive(Debug)]
pub struct Prepared {
    /// The selected steps, in file order.
    pub steps: Vec<usize>,
    /// The resolved knobs.
    pub res: Resolution,
    /// The step hashes.
    pub hashes: StepHashes,
    /// The severity policy of each selected step, aligned with `steps`.
    pub policies: Vec<Policy>,
    /// The identity tuple of the run.
    pub identity: Identity,
    /// The design facts after each step.
    pub contracts: Contracts,
}

/// Rejects every determinism opt-out that is `true` globally or in a selected step.
///
/// # Errors
/// `APP0402`, naming the knob and, for a step, the step.
pub fn check_hermetic(
    reg: &Registry,
    flow: &Flow,
    steps: &[usize],
    res: &Resolution,
) -> Result<(), Diagnostic> {
    let opt_outs = reg
        .knobs()
        .filter(|d| d.class == KnobClass::OptOut)
        .map(|d| d.name.as_str());
    for name in opt_outs {
        let reject = |step: Option<&str>| {
            let place = step.map_or_else(String::new, |s| format!(" in step `{s}`"));
            Diagnostic::new(
                codes::HERMETIC_OPT_OUT,
                format!(
                    "`--hermetic` does not allow the determinism opt-out `{name}`{place}; \
                         set it to false or run without `--hermetic`"
                ),
            )
            .with_step(step.map(str::to_owned))
        };
        if res.global().get(name) == Some(&KnobValue::Bool(true)) {
            return Err(reject(None));
        }
        for &i in steps {
            if res.for_step(reg, flow, i).get(name) == Some(&KnobValue::Bool(true)) {
                return Err(reject(Some(flow.steps[i].path.as_str())));
            }
        }
    }
    Ok(())
}

/// Rejects a `db.migrate` that replaces its input file (no `out`), unless it is the only
/// command of the run: a replaced file breaks the input digests of a flow.
fn check_in_place(reg: &Registry, flow: &Flow, steps: &[usize]) -> Result<(), Diagnostic> {
    let alone =
        flow.steps.len() == 1 && flow.steps[0].pre.is_empty() && flow.steps[0].post.is_empty();
    if alone {
        return Ok(());
    }
    for &i in steps {
        let step = &flow.steps[i];
        for part in crate::config::parts(step) {
            let in_place = part.command == "db.migrate"
                && reg.command(part.command).is_some()
                && part.param("out").is_none_or(serde_json::Value::is_null);
            if in_place {
                let name = step.path.as_str();
                return Err(Diagnostic::new(
                    codes::MIGRATE_IN_PLACE,
                    format!(
                        "step `{name}` runs `db.migrate` without `out`, which replaces its \
                             input file; set `out` to a new path"
                    ),
                )
                .with_step(Some(name.to_owned())));
            }
        }
    }
    Ok(())
}

/// Checks the Python hooks of the selected steps.
fn check_python(flow: &Flow, steps: &[usize], opts: &RunOptions) -> Result<(), Diagnostic> {
    for &i in steps {
        let step = &flow.steps[i];
        let name = step.path.as_str();
        if !step
            .pre
            .iter()
            .chain(&step.post)
            .any(|h| matches!(h, Hook::Python { .. }))
        {
            continue;
        }
        let (code, why) = if opts.hermetic {
            (
                codes::HERMETIC_PYTHON,
                "`--hermetic` does not allow Python hooks",
            )
        } else if !opts.python {
            (
                codes::PYTHON_FRONT_END,
                "this front-end cannot run Python hooks",
            )
        } else {
            continue;
        };
        return Err(
            Diagnostic::new(code, format!("step `{name}` has a Python hook, but {why}"))
                .with_step(Some(name.to_owned())),
        );
    }
    Ok(())
}

/// Runs every check that does not need a step to run.
///
/// A Python hook in a selected step is checked whether the step is enabled or not, so a
/// disabled step with a Python hook is rejected like an enabled one.
///
/// # Errors
/// The errors of [`Flow::select`], [`resolve`], [`Policy::from_knobs`] (for every selected
/// step), `APP0403` and `APP0404` for Python hooks, [`check_hermetic`] and `APP0307` for an
/// unknown build id when hermetic, [`step_hashes`](crate::config::step_hashes) and
/// [`check_contracts`](crate::contract::check_contracts). The contracts
/// are derived from the root of the flow, also with `from`.
pub fn prepare(reg: &Registry, flow: &Flow, opts: &RunOptions) -> Result<Prepared, Diagnostic> {
    prepare_seeded(
        reg,
        flow,
        opts,
        FactSet::new(),
        CheckpointHash::root(b"empty"),
    )
}

pub(crate) fn prepare_seeded(
    reg: &Registry,
    flow: &Flow,
    opts: &RunOptions,
    facts: FactSet,
    hash: CheckpointHash,
) -> Result<Prepared, Diagnostic> {
    let steps = flow.select(opts.from.as_deref(), opts.to.as_deref())?;
    let res = resolve(reg, flow, &opts.set)?;
    let mut policies = Vec::new();
    for &i in &steps {
        let v = res.for_step(reg, flow, i);
        // A step's own `diag.policy` replaces the map whole, so a bad key comes from the
        // step only if the step sets it and `--set` does not override it.
        let p = Policy::from_knobs(&v, reg).map_err(|d| {
            if res.step_owns(i, "diag.policy") {
                d.with_step(Some(flow.steps[i].path.as_str().to_owned()))
            } else {
                d
            }
        })?;
        policies.push(p);
    }
    check_python(flow, &steps, opts)?;
    check_in_place(reg, flow, &steps)?;
    if opts.hermetic {
        check_hermetic(reg, flow, &steps, &res)?;
        if !opts.build.known {
            return Err(Diagnostic::new(
                codes::BUILD_ID_UNKNOWN_HERMETIC,
                format!(
                    "`--hermetic` needs a known build id, but the build id is `{}`; \
                     build with `cargo xtask`, which sets `SC_GIT_COMMIT`",
                    opts.build.text
                ),
            ));
        }
    }
    let hashes = step_hashes_seeded(reg, flow, &res, &steps, hash)?;
    let contracts = check_contracts_seeded(reg, flow, &steps, facts)?;
    Ok(Prepared {
        steps,
        res,
        hashes,
        policies,
        identity: Identity::new(&opts.build, &opts.workers),
        contracts,
    })
}

#[cfg(test)]
mod tests {
    use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use craft_api::fact::Fact;
    use craft_api::knob::Knobs;
    use craft_kernel::Ctx;
    use serde::Deserialize;

    use super::*;
    use crate::knobs::{DiagKnobs, RunKnobs};
    use craft_cmd_base::parse_set;

    craft_api::knobs! {
        /// Demo knobs.
        pub struct DemoKnobs in "demo" {
            /// Density.
            density: f64 = 0.7, range(0.0, 1.0), proposed, experimental, semantic;
        }
    }

    craft_api::knobs! {
        /// Opt-out knobs.
        pub struct KernelKnobs in "kernel.nondeterministic" {
            /// Demo opt-out.
            demo: bool = false, any, proposed, experimental, opt_out;
        }
    }

    #[derive(Deserialize, schemars::JsonSchema)]
    struct NoParams {}

    struct Cmd(&'static str, &'static [Fact], &'static [Fact]);

    impl Cmd {
        fn namespaces(&self) -> &'static [&'static str] {
            if self.0 == "demo.only" {
                &["demo"]
            } else {
                &["demo", "kernel.nondeterministic"]
            }
        }
    }

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                self.0,
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                self.namespaces(),
                &[],
            )
            .with_stub_help()
            .with_facts(self.1, self.2, &[])
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn reg() -> Registry {
        let mut r = Registry::new();
        r.add_codes(craft_api::diag::CODES);
        r.add_knobs(RunKnobs::defs());
        r.add_knobs(DiagKnobs::defs());
        r.add_knobs(DemoKnobs::defs());
        r.add_knobs(KernelKnobs::defs());
        r.add(Box::new(Cmd("demo.run", &[], &[])));
        r.add(Box::new(Cmd("demo.only", &[], &[])));
        r.add(Box::new(Cmd("demo.load", &[], &[Fact::Netlist])));
        r.add(Box::new(Cmd(
            "demo.place",
            &[Fact::Netlist],
            &[Fact::Placed],
        )));
        r.finish().unwrap()
    }

    fn known() -> BuildId {
        BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false)
    }

    fn opts() -> RunOptions {
        RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: known(),
            workers: Workers::default(),
        }
    }

    fn go(text: &str, opts: &RunOptions) -> Result<Prepared, Diagnostic> {
        let reg = reg();
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        prepare(&reg, &flow, opts)
    }

    fn code(r: Result<Prepared, Diagnostic>) -> String {
        r.err().unwrap().code().as_str().to_owned()
    }

    fn step(path: &str, cmd: &str, extra: &str) -> String {
        format!("[[step]]\npath = \"{path}\"\ncommand = \"{cmd}\"\n{extra}\n")
    }

    const PY: &str = "pre = [{ python = \"print(1)\" }]";
    const BAD_POLICY: &str = "knobs = { diag.policy = { ZZ9999 = \"deny\" } }";

    fn two(extra_b: &str) -> String {
        [step("a", "demo.run", ""), step("b", "demo.run", extra_b)].concat()
    }

    #[test]
    fn prepare_checks_every_policy() {
        let p = go(&two(BAD_POLICY), &opts()).err().unwrap();
        assert_eq!(p.code().as_str(), "APP0401");
        assert_eq!(p.step.as_deref(), Some("b"));
    }

    #[test]
    fn hermetic_rejects_opt_out() {
        let hermetic = RunOptions {
            hermetic: true,
            ..opts()
        };
        let flow = [
            "[knobs]\n\"kernel.nondeterministic.demo\" = true\n",
            &two(""),
        ]
        .concat();
        assert_eq!(code(go(&flow, &hermetic)), "APP0402");
        assert!(go(&flow, &opts()).is_ok());
        let by_set = RunOptions {
            set: vec![parse_set("kernel.nondeterministic.demo=true").unwrap()],
            ..hermetic.clone()
        };
        assert_eq!(code(go(&two(""), &by_set)), "APP0402");
        let in_step = two("knobs = { kernel.nondeterministic.demo = true }");
        let d = go(&in_step, &hermetic).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0402");
        assert_eq!(d.step.as_deref(), Some("b"));
    }

    #[test]
    fn hermetic_rejects_python_hook() {
        let hermetic = RunOptions {
            hermetic: true,
            python: true,
            ..opts()
        };
        assert_eq!(code(go(&two(PY), &hermetic)), "APP0403");
    }

    #[test]
    fn prepare_rejects_python_without_front_end() {
        assert_eq!(code(go(&two(PY), &opts())), "APP0404");
        let py = RunOptions {
            python: true,
            ..opts()
        };
        assert!(go(&two(PY), &py).is_ok());
    }

    #[test]
    fn hermetic_accepts_default_flow() {
        let hermetic = RunOptions {
            hermetic: true,
            ..opts()
        };
        let p = go(&two(""), &hermetic).unwrap();
        assert_eq!(p.steps, vec![0, 1]);
        assert_eq!(p.policies.len(), 2);
        assert_eq!(p.identity.tool, "0.0.0+0123456789ab");
    }

    #[test]
    fn hermetic_needs_known_build() {
        let unknown = BuildId::from_parts("0.0.0", None, false);
        let hermetic = RunOptions {
            hermetic: true,
            build: unknown.clone(),
            workers: Workers::default(),
            ..opts()
        };
        let d = go(&two(""), &hermetic).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0307");
        assert_eq!(d.severity(), craft_api::diag::Severity::Error);
        let soft = RunOptions {
            build: unknown,
            workers: Workers::default(),
            ..opts()
        };
        assert!(go(&two(""), &soft).is_ok());
    }

    #[test]
    fn unselected_steps_not_checked() {
        let to_a = RunOptions {
            to: Some("a".into()),
            ..opts()
        };
        assert!(go(&two(PY), &to_a).is_ok());
        assert!(go(&two(BAD_POLICY), &to_a).is_ok());
        let unmet = [step("a", "demo.run", ""), step("b", "demo.place", "")].concat();
        assert!(go(&unmet, &to_a).is_ok());
        assert_eq!(code(go(&unmet, &opts())), "APP0701");
    }

    #[test]
    fn prepare_checks_contracts() {
        let t = [step("a", "demo.run", ""), step("b", "demo.place", "")].concat();
        assert_eq!(code(go(&t, &opts())), "APP0701");
        let from_b = RunOptions {
            from: Some("b".into()),
            ..opts()
        };
        assert_eq!(code(go(&t, &from_b)), "APP0701");
        let ok = [step("a", "demo.load", ""), step("b", "demo.place", "")].concat();
        assert!(go(&ok, &from_b).is_ok());
    }

    #[test]
    fn hermetic_global_opt_out_outside_step_namespaces() {
        let hermetic = RunOptions {
            hermetic: true,
            set: vec![parse_set("kernel.nondeterministic.demo=true").unwrap()],
            ..opts()
        };
        let t = [step("a", "demo.only", ""), step("b", "demo.only", "")].concat();
        let d = go(&t, &hermetic).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0402");
        assert_eq!(d.step, None);
        let flow = ["[knobs]\n\"kernel.nondeterministic.demo\" = true\n", &t].concat();
        let h = RunOptions {
            hermetic: true,
            ..opts()
        };
        let d = go(&flow, &h).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0402");
        assert_eq!(d.step, None);
    }

    #[test]
    fn policy_error_names_step_only_for_step_knobs() {
        let d = go(&two(BAD_POLICY), &opts()).err().unwrap();
        assert_eq!(d.step.as_deref(), Some("b"));
        let flow = ["[knobs]\ndiag.policy = { ZZ9999 = \"deny\" }\n", &two("")].concat();
        let d = go(&flow, &opts()).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0401");
        assert_eq!(d.step, None);
        let by_set = RunOptions {
            set: vec![parse_set("diag.policy={ ZZ9999 = \"deny\" }").unwrap()],
            ..opts()
        };
        let d = go(&two(""), &by_set).err().unwrap();
        assert_eq!(d.code().as_str(), "APP0401");
        assert_eq!(d.step, None);
    }

    #[test]
    fn python_hook_in_disabled_step_rejected() {
        let t = two(&format!("enabled = false\n{PY}"));
        assert_eq!(code(go(&t, &opts())), "APP0404");
    }

    #[test]
    fn hermetic_without_python_front_end_is_app0403() {
        let h = RunOptions {
            hermetic: true,
            python: false,
            ..opts()
        };
        assert_eq!(code(go(&two(PY), &h)), "APP0403");
    }
}
