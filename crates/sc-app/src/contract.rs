//! Step contracts: which design facts hold before and after each step of a flow.
//!
//! The facts are derived from the root of the flow. They are never read from a file, so a
//! run started at a later step still checks the same contracts. Within a step the order is
//! pre hooks, the command, then post hooks.

use sc_api::diag::Diagnostic;
use sc_api::fact::{Fact, FactSet};
use serde_json::json;

use crate::codes;
use crate::config::{ancestors, parts};
use crate::flow::{Flow, Step};
use crate::registry::Registry;

/// The facts that hold after each step of a flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contracts {
    /// The facts after each step, by flow step index. `Some` for the selected steps and
    /// every step on their input chains.
    pub out: Vec<Option<FactSet>>,
}

/// The fact that failed is in the payload of the `APP0701` that [`apply`] returns.
fn missing_fact(d: &Diagnostic) -> Option<Fact> {
    serde_json::from_value(d.payload.get("fact")?.clone()).ok()
}

/// The facts of one command of a step.
struct CommandFacts {
    requires: Vec<Fact>,
    provides: Vec<Fact>,
    invalidates: Vec<Fact>,
}

/// The facts of every command a step runs, in order: pre hooks, the command, post hooks. The
/// command of a step with a `pipeline` key has the facts that `walk` derives from its prologue,
/// the passes of the pipeline and its epilogue; every other command has its declared facts. This
/// one function serves the checks of `prepare`, the facts recorded at the save of a step, and
/// every question the contract answers, so the two cannot differ.
fn metas<'a>(
    reg: &'a Registry,
    step: &'a Step,
) -> impl Iterator<Item = (&'a str, CommandFacts)> + 'a {
    parts(step).into_iter().filter_map(move |p| {
        let meta = reg.meta_for(p.command, &p.params_value())?;
        let named = (p.place == "step")
            .then_some(step.pipeline.as_deref())
            .flatten()
            .and_then(|t| crate::pipeline::check(reg, step.path.as_str(), p.command, t).ok());
        let facts = match named {
            Some(c) if !c.staged() => {
                let d = c.facts(&meta.prologue, &meta.epilogue);
                CommandFacts {
                    requires: d.requires.iter().collect(),
                    provides: d.provides.iter().collect(),
                    invalidates: d.invalidates.iter().collect(),
                }
            }
            _ => CommandFacts {
                requires: meta.requires.to_vec(),
                provides: meta.provides.to_vec(),
                invalidates: meta.invalidates.to_vec(),
            },
        };
        Some((p.command, with_wiring(facts)))
    })
}

/// A command that breaks `global_routed` breaks the wiring of the detailed route with it (the
/// netlist or the placement changed, so the wiring no longer fits), unless the command requires
/// `detailed_routed` itself: such a command starts an ECO and leaves the wiring to `route.eco`.
/// This is the one rule, so a command that edits the design needs no second entry.
fn with_wiring(mut f: CommandFacts) -> CommandFacts {
    if f.invalidates.contains(&Fact::GlobalRouted)
        && !f.requires.contains(&Fact::DetailedRouted)
        && !f.invalidates.contains(&Fact::DetailedRouted)
    {
        f.invalidates.push(Fact::DetailedRouted);
    }
    f
}

/// True if the step is a query: its command and every hook are registered queries, and no
/// hook is Python (Python can change the design). A query does not change the design, so its
/// output is its input.
pub(crate) fn is_query(reg: &Registry, step: &Step) -> bool {
    let python = step
        .pre
        .iter()
        .chain(&step.post)
        .any(|h| matches!(h, crate::flow::Hook::Python { .. }));
    !python
        && parts(step).into_iter().all(|p| {
            reg.command(p.command)
                .is_some_and(|c| c.meta().kind == sc_api::command::CommandKind::Query)
        })
}

/// Runs the contracts of one step over `before`: for each of its pre hooks, its command
/// and its post hooks, in order, the `requires` must hold, then `provides` is added and
/// `invalidates` is removed.
///
/// # Errors
/// `APP0701` if a command or hook of the step requires a fact that does not hold. The
/// payload holds the `fact`. [`check_contracts`] adds where the fact could come from.
pub fn apply(reg: &Registry, step: &Step, before: FactSet) -> Result<FactSet, Diagnostic> {
    let mut now = before;
    for (id, meta) in metas(reg, step) {
        if let Some(f) = meta.requires.iter().find(|f| !now.contains(**f)) {
            return Err(Diagnostic::new(
                codes::FACT_MISSING,
                format!(
                    "step `{}` runs `{id}`, which requires fact `{}`, but it does not hold",
                    step.path.as_str(),
                    f.name()
                ),
            )
            .with_payload(json!({ "fact": f.name() }))
            .with_step(Some(step.path.as_str().to_owned())));
        }
        for f in &meta.provides {
            now.insert(*f);
        }
        for f in &meta.invalidates {
            now.remove(*f);
        }
    }
    Ok(now)
}

/// The facts the step and its hooks would provide, ignoring what they invalidate.
#[must_use]
pub fn provides(reg: &Registry, step: &Step) -> FactSet {
    metas(reg, step).flat_map(|(_, m)| m.provides).collect()
}

/// Whether `fact`, provided before the steps `between` (nearest to the requiring step
/// first), still holds after them. A disabled step changes nothing.
fn survives(reg: &Registry, flow: &Flow, between: &[usize], fact: Fact) -> bool {
    let mut holds = true;
    for &k in between.iter().rev().filter(|&&k| flow.steps[k].enabled) {
        for (_, meta) in metas(reg, &flow.steps[k]) {
            if meta.provides.contains(&fact) {
                holds = true;
            }
            if meta.invalidates.contains(&fact) {
                holds = false;
            }
        }
    }
    holds
}

/// The `APP0702` or `APP0701` error for step `i`, which failed with `d` from [`apply`].
fn explain(reg: &Registry, flow: &Flow, i: usize, d: &Diagnostic) -> Diagnostic {
    let step = &flow.steps[i];
    let name = step.path.as_str();
    let Some(fact) = missing_fact(d) else {
        return d.clone();
    };
    let chain = ancestors(flow, i);
    // A disabled provider on the chain takes precedence: enabling it is the fix. Only a
    // provider whose fact would still hold at step `i` is blamed: an enabled step between
    // them that invalidates the fact (and does not provide it again) would remove it.
    if let Some(&j) = chain.iter().enumerate().find_map(|(pos, j)| {
        let provider = !flow.steps[*j].enabled && provides(reg, &flow.steps[*j]).contains(fact);
        (provider && survives(reg, flow, &chain[..pos], fact)).then_some(j)
    }) {
        let off = flow.steps[j].path.as_str();
        return Diagnostic::new(
                codes::FACT_DISABLED,
                format!(
                    "step `{off}` is disabled but would provide fact `{}`, which step `{name}` requires",
                    fact.name()
                ),
            )
            .with_payload(json!({ "fact": fact.name(), "disabled": off })).with_step(Some(name.to_owned()));
    }
    let near = chain
        .iter()
        .find(|&&j| flow.steps[j].enabled && provides(reg, &flow.steps[j]).contains(fact));
    let hint = if let Some(&j) = near {
        format!(
            "; the nearest step on its input chain that provides it is `{}`, but it does not hold here",
            flow.steps[j].path.as_str()
        )
    } else if flow.steps.iter().enumerate().any(|(j, s)| {
        j != i
            && s.enabled
            && !chain.contains(&j)
            && !ancestors(flow, j).contains(&i)
            && provides(reg, s).contains(fact)
    }) {
        "; provided by a step on another branch".to_owned()
    } else {
        String::new()
    };
    d.clone().with_message(format!("{}{hint}", d.message))
}

/// Checks the contracts of the selected steps and every step on their input chains.
///
/// It starts from the empty set at each root and walks the steps in file order. The facts
/// before a step are the facts after its input step. A disabled step changes nothing and
/// its own `requires` are not checked.
///
/// # Errors
/// `APP0702` if a disabled step on the input chain would provide the missing fact,
/// otherwise `APP0701`.
pub fn check_contracts(
    reg: &Registry,
    flow: &Flow,
    steps: &[usize],
) -> Result<Contracts, Diagnostic> {
    check_contracts_seeded(reg, flow, steps, FactSet::new())
}

pub(crate) fn check_contracts_seeded(
    reg: &Registry,
    flow: &Flow,
    steps: &[usize],
    root: FactSet,
) -> Result<Contracts, Diagnostic> {
    let n = flow.steps.len();
    let mut needed = vec![false; n];
    for &i in steps {
        needed[i] = true;
        for j in ancestors(flow, i) {
            needed[j] = true;
        }
    }
    let mut out: Vec<Option<FactSet>> = vec![None; n];
    for i in (0..n).filter(|&i| needed[i]) {
        let step = &flow.steps[i];
        let before = step.input.and_then(|j| out[j]).unwrap_or(root);
        out[i] = Some(if step.enabled {
            apply(reg, step, before).map_err(|d| explain(reg, flow, i, &d))?
        } else {
            before
        });
    }
    Ok(Contracts { out })
}

#[cfg(test)]
mod tests {
    use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
    use sc_kernel::Ctx;
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize, schemars::JsonSchema)]
    struct NoParams {}

    /// A query: it provides and invalidates nothing.
    struct Ask;

    impl Command<Ctx> for Ask {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "t.ask",
                "A test query.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    struct Cmd {
        id: &'static str,
        requires: &'static [Fact],
        provides: &'static [Fact],
        invalidates: &'static [Fact],
    }

    impl Command<Ctx> for Cmd {
        type Params = NoParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                self.id,
                "A test command.",
                CommandKind::Mutation,
                Stability::Experimental,
                &[],
                &[],
            )
            .with_stub_help()
            .with_facts(self.requires, self.provides, self.invalidates)
        }

        fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
            Ok(())
        }
    }

    fn reg() -> Registry {
        use Fact::{Legal, Netlist, Placed};
        let c = |id, requires, provides, invalidates| {
            Box::new(Cmd {
                id,
                requires,
                provides,
                invalidates,
            })
        };
        let mut r = Registry::new();
        r.add(c("t.load", &[], &[Netlist], &[]));
        r.add(c("t.place", &[Netlist], &[Placed], &[]));
        r.add(c("t.legal", &[Placed], &[Legal], &[]));
        r.add(c("t.size", &[Netlist], &[], &[Legal]));
        r.add(c("t.drop", &[], &[], &[Netlist]));
        r.add(c("t.report", &[], &[], &[]));
        r.add(c(
            "t.route",
            &[],
            &[Fact::GlobalRouted, Fact::DetailedRouted],
            &[],
        ));
        r.add(c("t.edit", &[], &[], &[Fact::GlobalRouted]));
        r.add(c(
            "t.diode",
            &[Fact::DetailedRouted],
            &[],
            &[Fact::GlobalRouted],
        ));
        r.add(c("t.eco", &[Fact::DetailedRouted], &[], &[]));
        r.add(c("t.write", &[Legal], &[], &[]));
        r.add(Box::new(Ask));
        r.finish().unwrap()
    }

    #[test]
    fn python_hook_makes_a_query_step_a_mutation() {
        let reg = reg();
        let is_query = |extra: &str| {
            let flow = Flow::parse(&step("s", "t.ask", extra), "f.toml", &reg).unwrap();
            is_query(&reg, &flow.steps[0])
        };
        assert!(is_query(""));
        assert!(is_query("pre = [{ command = \"t.ask\" }]"));
        assert!(!is_query("pre = [{ python = \"x = 1\" }]"));
        assert!(!is_query("post = [{ python = \"x = 1\" }]"));
        assert!(!is_query("post = [{ command = \"t.load\" }]"));
    }

    fn step(path: &str, cmd: &str, extra: &str) -> String {
        format!("[[step]]\npath = \"{path}\"\ncommand = \"{cmd}\"\n{extra}\n")
    }

    fn check(text: &str, select: Option<&[usize]>) -> Result<Contracts, Diagnostic> {
        let reg = reg();
        let flow = Flow::parse(text, "f.toml", &reg).unwrap();
        let all: Vec<usize> = (0..flow.steps.len()).collect();
        check_contracts(&reg, &flow, select.unwrap_or(&all))
    }

    fn err(text: &str) -> Diagnostic {
        check(text, None).unwrap_err()
    }

    fn facts(fs: &[Fact]) -> FactSet {
        fs.iter().copied().collect()
    }

    #[test]
    fn a_command_that_breaks_the_global_route_breaks_the_wiring_unless_it_requires_it() {
        // An edit drops the wiring with the global route; a command that requires the wiring
        // (it starts an ECO) keeps it, and the ECO still runs after it.
        let ok = [
            step("route", "t.route", ""),
            step("diode", "t.diode", ""),
            step("eco", "t.eco", ""),
        ]
        .concat();
        let c = check(&ok, None).unwrap();
        assert_eq!(
            c.out[1],
            Some(facts(&[Fact::DetailedRouted])),
            "the diode step keeps the wiring and drops the global route"
        );
        let stale = [
            step("route", "t.route", ""),
            step("edit", "t.edit", ""),
            step("eco", "t.eco", ""),
        ]
        .concat();
        let d = err(&stale);
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("eco"));
        assert!(d.message.contains("detailed_routed"), "{}", d.message);
        // The same edit before the route is no harm.
        let fresh = [
            step("edit", "t.edit", ""),
            step("route", "t.route", ""),
            step("eco", "t.eco", ""),
        ]
        .concat();
        check(&fresh, None).unwrap();
    }

    #[test]
    fn chain_ok() {
        let t = [
            step("load", "t.load", ""),
            step("place", "t.place", ""),
            step("legal", "t.legal", ""),
        ]
        .concat();
        let c = check(&t, None).unwrap();
        assert_eq!(
            c.out[2],
            Some(facts(&[Fact::Netlist, Fact::Placed, Fact::Legal]))
        );
    }

    #[test]
    fn missing_fact() {
        let d = err(&step("place", "t.place", ""));
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("place"));
        assert!(d.message.contains("netlist"), "{}", d.message);
        assert!(d.message.contains("`place`"), "{}", d.message);
    }

    #[test]
    fn provider_on_other_branch() {
        let t = [
            step("a", "t.report", ""),
            step("load", "t.load", ""),
            step("place", "t.place", "after = \"a\""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("place"));
        assert!(
            d.message.contains("provided by a step on another branch"),
            "{}",
            d.message
        );
    }

    #[test]
    fn disabled_provider_breaks_later_step() {
        let t = [
            step("load", "t.load", "enabled = false"),
            step("place", "t.place", ""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0702");
        assert_eq!(d.step.as_deref(), Some("place"));
        for part in ["`load`", "`place`", "netlist"] {
            assert!(d.message.contains(part), "{part}: {}", d.message);
        }
    }

    #[test]
    fn disabled_provider_is_blamed_only_if_its_fact_would_survive() {
        // `drop` removes the netlist that disabled `load` would have provided, so enabling
        // `load` would not help: the plain missing-fact error applies.
        let t = [
            step("load", "t.load", "enabled = false"),
            step("drop", "t.drop", ""),
            step("place", "t.place", ""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("place"));
        // An enabled step that provides the fact again after `drop` makes the disabled
        // provider irrelevant too, but a disabled provider after `drop` is blamed.
        let t = [
            step("drop", "t.drop", ""),
            step("load", "t.load", "enabled = false"),
            step("place", "t.place", ""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0702");
        assert!(d.message.contains("`load`"), "{}", d.message);
    }

    #[test]
    fn another_branch_hint_excludes_descendants() {
        // `load` provides the netlist, but it runs after `place` and builds on it.
        let t = [step("place", "t.place", ""), step("load", "t.load", "")].concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0701");
        assert!(!d.message.contains("another branch"), "{}", d.message);
    }

    #[test]
    fn disabled_hook_provider() {
        let t = [
            step(
                "r",
                "t.report",
                "enabled = false\npre = [{ command = \"t.load\" }]",
            ),
            step("place", "t.place", ""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0702");
        assert!(d.message.contains("`r`"), "{}", d.message);
    }

    #[test]
    fn disabled_step_requires_not_checked() {
        let t = step("place", "t.place", "enabled = false");
        assert!(check(&t, None).is_ok());
    }

    #[test]
    fn disabled_optional_step_ok() {
        let t = [
            step("load", "t.load", ""),
            step("report", "t.report", "enabled = false"),
            step("place", "t.place", ""),
        ]
        .concat();
        let c = check(&t, None).unwrap();
        assert_eq!(c.out[1], c.out[0]);
    }

    #[test]
    fn after_branch_uses_branch_point_facts() {
        let t = [
            step("load", "t.load", ""),
            step("place", "t.place", ""),
            step("legal2", "t.legal", "after = \"load\""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("legal2"));
        assert!(d.message.contains("placed"), "{}", d.message);
        let ok = [
            step("load", "t.load", ""),
            step("place", "t.place", ""),
            step("legal", "t.legal", ""),
        ]
        .concat();
        assert!(check(&ok, None).is_ok());
    }

    #[test]
    fn start_facts_derived_from_root() {
        let t = [step("load", "t.load", ""), step("place", "t.place", "")].concat();
        let c = check(&t, Some(&[1])).unwrap();
        assert_eq!(c.out[0], Some(facts(&[Fact::Netlist])));
        assert!(c.out[1].is_some());
    }

    #[test]
    fn unselected_branches_are_not_walked() {
        let t = [
            step("load", "t.load", ""),
            step("bad", "t.legal", ""),
            step("place", "t.place", "after = \"load\""),
        ]
        .concat();
        let c = check(&t, Some(&[2])).unwrap();
        assert_eq!(c.out[1], None);
        assert!(check(&t, None).is_err());
    }

    #[test]
    fn invalidates_removes_fact() {
        let t = [
            step("load", "t.load", ""),
            step("place", "t.place", ""),
            step("legal", "t.legal", ""),
            step("size", "t.size", ""),
            step("out", "t.write", ""),
        ]
        .concat();
        let d = err(&t);
        assert_eq!(d.code().as_str(), "APP0701");
        assert_eq!(d.step.as_deref(), Some("out"));
        assert!(d.message.contains("nearest step"), "{}", d.message);
        assert!(d.message.contains("`legal`"), "{}", d.message);
        let t = [
            step("load", "t.load", ""),
            step("place", "t.place", ""),
            step("legal", "t.legal", ""),
            step("size", "t.size", ""),
            step("report", "t.report", ""),
        ]
        .concat();
        let c = check(&t, None).unwrap();
        assert!(!c.out[4].unwrap().contains(Fact::Legal));
    }

    #[test]
    fn hook_provides_fact() {
        let t = [
            step("r", "t.report", "pre = [{ command = \"t.load\" }]"),
            step("place", "t.place", ""),
        ]
        .concat();
        assert!(check(&t, None).is_ok());
    }

    #[test]
    fn hooks_run_in_order() {
        // A pre hook cannot use what the command provides; a post hook can.
        let pre = step("p", "t.load", "pre = [{ command = \"t.place\" }]");
        assert_eq!(err(&pre).code().as_str(), "APP0701");
        let post = step("p", "t.load", "post = [{ command = \"t.place\" }]");
        assert!(check(&post, None).is_ok());
    }

    #[test]
    fn provides_lists_step_and_hooks() {
        let reg = reg();
        let flow = Flow::parse(
            &step("p", "t.place", "post = [{ command = \"t.load\" }]"),
            "f.toml",
            &reg,
        )
        .unwrap();
        assert_eq!(
            provides(&reg, &flow.steps[0]),
            facts(&[Fact::Netlist, Fact::Placed])
        );
    }
}
