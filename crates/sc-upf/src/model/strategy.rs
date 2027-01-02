//! Isolation, level shifter, repeater and retention strategies (6.45, 6.46, 6.49, 6.50), the
//! retention element lists (6.51), the mappings (6.36, 6.37, 6.59), `name_format` (6.38) and
//! `set_partial_on_translation` (6.47).
//!
//! A strategy is kept as a candidate: the options as written, with the granularity class of
//! each element (5.7.4.2, 5.7.3, 5.7.9). Nothing is resolved per port here. The filters
//! (`-source`, `-sink`, `-diff_supply_only`, `-applies_to`, ...) and the precedence need the
//! connectivity of the design; the connectivity step applies them later and raises the 5.7.9
//! error there.
//!
//! An option that no command gave is `None`; the default of the standard is in an accessor.
//! `-update` commands (5.10) are folded by [`strategies`] with the same [`Strategy::merge`]
//! the reader used to check them.

use std::collections::BTreeMap;

use craft_core::hier_name::HierPath;

use super::supply::{Real, Ref};
use super::{CommandKind, Model};
use crate::expr::Expr;

/// The four kinds of strategy.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum StrategyKind {
    /// `set_isolation` (6.45).
    Isolation,
    /// `set_level_shifter` (6.46).
    LevelShifter,
    /// `set_repeater` (6.49).
    Repeater,
    /// `set_retention` (6.50).
    Retention,
}

impl StrategyKind {
    /// The name of the command.
    #[must_use]
    pub fn command(self) -> &'static str {
        match self {
            StrategyKind::Isolation => "set_isolation",
            StrategyKind::LevelShifter => "set_level_shifter",
            StrategyKind::Repeater => "set_repeater",
            StrategyKind::Retention => "set_retention",
        }
    }
}

/// The granularity class of an element, for the precedence of 5.7.4.2 (isolation, level
/// shifter, repeater: part, whole port, instance, domain) and 5.7.3 (retention: part of a
/// signal, signal, process, instance, domain). The class is of the expanded name (5.7.9), so a
/// name made by `find_objects` has the class of the object it found.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum Granularity {
    /// A part of a multi-bit port or signal (`a[3]`, `a[3:0]`).
    Part,
    /// A whole port, a pin of an instance, or a whole signal.
    Whole,
    /// A named process (retention only).
    Process,
    /// All ports (or all sequential elements) of an explicitly specified instance, `.` for the
    /// current scope: 5.7.4.2 c) and 5.7.3 d).
    Instance,
    /// The sequential elements of the instances included transitively, below an explicitly
    /// specified instance (retention only): 5.7.3 e). It ranks below [`Granularity::Instance`].
    /// [`Strategy::candidates`] gives it for each hierarchical instance element, as a candidate
    /// of its own.
    Transitive,
    /// The name of a `set_retention_elements` list (6.51); the class of its members is the class
    /// they have in that list.
    List,
    /// No `-elements`: every port on the interface of the domain (5.9, 6.45).
    Domain,
}

/// A rooted name, from the top of the design, with an optional bit or range select.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    /// The path of the port, pin, net, process or instance.
    pub path: HierPath,
    /// The select as written, `[3]` or `[3:0]`; `None` for the whole object.
    pub part: Option<String>,
}

/// One element of an `-elements` or `-exclude_elements` list, with its class.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// The name.
    pub target: Target,
    /// The granularity class of the name.
    pub class: Granularity,
    /// The name is an instance that has instances below it (it is no leaf cell), so a retention
    /// strategy also applies to the instances below it with the class
    /// [`Granularity::Transitive`] (5.9.1 j, 5.7.3 e).
    pub hierarchical: bool,
}

/// An element list: `None` if no command gave the option, `Some` of an empty list for `{}`
/// (5.9.1 i, m: the two differ).
pub type ElementList = Option<Vec<Element>>;

/// A `-source` or `-sink`: a power domain (its primary supply set) or a supply set.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A power domain made earlier.
    Domain(HierPath),
    /// A supply set, or a handle.
    Supply(Ref),
}

/// `-applies_to <inputs | outputs | both>`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppliesTo {
    /// Input ports.
    Inputs,
    /// Output ports.
    Outputs,
    /// Both; the default is both only for `-applies_to_boundary`, `-applies_to` has no default
    /// in 6.45 and means no filter when absent.
    Both,
}

/// `-applies_to_boundary <lower | upper | both>`; the default is both.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boundary {
    /// The lower boundary.
    Lower,
    /// The upper boundary.
    Upper,
    /// Both.
    Both,
}

/// `-location <self | other | parent | fanout>`; the default is `self`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    /// `self`.
    SelfDomain,
    /// `other`.
    Other,
    /// `parent`.
    Parent,
    /// `fanout`.
    Fanout,
}

/// `-rule <low_to_high | high_to_low | both>`; the default is both.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// `low_to_high`.
    LowToHigh,
    /// `high_to_low`.
    HighToLow,
    /// `both`.
    Both,
}

/// The active level of an isolation signal; the default is high.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sense {
    /// `high`.
    High,
    /// `low`.
    Low,
}

/// The level or edge of a save or restore signal or pin.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// `high`.
    High,
    /// `low`.
    Low,
    /// `posedge`.
    Posedge,
    /// `negedge`.
    Negedge,
}

/// A clamp value: `0`, `1`, `any`, `Z`, `latch`, `known` (only `-update_any`) or a value that
/// is legal for the type of the port (`255`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Clamp {
    /// `0`.
    Zero,
    /// `1`.
    One,
    /// `any`: filters only.
    Any,
    /// `Z`.
    Z,
    /// `latch`.
    Latch,
    /// `known`: only the deprecated `-update_any`.
    Known,
    /// Another value, as written.
    Value(String),
}

/// `-parameters` of `set_retention`.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum RetParam {
    /// `RET_SUP_COR`.
    RetSupCor,
    /// `NO_RET_SUP_COR`.
    NoRetSupCor,
    /// `SAV_RES_COR`.
    SavResCor,
    /// `NO_SAV_RES_COR`.
    NoSavResCor,
}

/// One pair of `-instance {{instance_name port_name}*}` (6.45, 6.46, 6.49; for `set_retention`
/// `{instance_name [signal_name]}`): an instance that implements the strategy in the HDL
/// design.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Implemented {
    /// The instance, from the top of the design. `None` for the empty string: the instance was
    /// created and then optimized away, and is not inferred again (8.3.4).
    pub instance: Option<HierPath>,
    /// The port that it isolates, shifts or buffers, or the signal that it retains; `None` only
    /// for a retention pair without a signal.
    pub target: Option<Target>,
}

/// The options only `set_isolation` has.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Isolation {
    /// `-no_isolation`.
    pub no_isolation: bool,
    /// `-force_isolation`.
    pub force_isolation: bool,
    /// `-clamp_value`: one value or a list.
    pub clamp_value: Option<Vec<Clamp>>,
    /// `-isolation_signal`.
    pub isolation_signal: Option<Vec<Target>>,
    /// `-isolation_sense`; the default is high.
    pub isolation_sense: Option<Vec<Sense>>,
    /// `-isolation_supply`; `Some` of an empty list for `{}` (6.45).
    pub isolation_supply: Option<Vec<Ref>>,
}

/// The options only `set_level_shifter` has.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct LevelShifter {
    /// `-rule`.
    pub rule: Option<Rule>,
    /// `-threshold`; the default is 0.
    pub threshold: Option<Real>,
    /// `-no_shift`.
    pub no_shift: bool,
    /// `-force_shift`.
    pub force_shift: bool,
    /// `-input_supply`.
    pub input_supply: Option<Ref>,
    /// `-output_supply`.
    pub output_supply: Option<Ref>,
    /// `-internal_supply`.
    pub internal_supply: Option<Ref>,
}

/// The options only `set_repeater` has.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Repeater {
    /// `-repeater_supply`.
    pub repeater_supply: Option<Ref>,
}

/// The options only `set_retention` has.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Retention {
    /// `-retention_supply`.
    pub retention_supply: Option<Ref>,
    /// `-no_retention`.
    pub no_retention: bool,
    /// `-save_signal {logic_net level}`.
    pub save_signal: Option<(Target, Trigger)>,
    /// `-restore_signal {logic_net level}`.
    pub restore_signal: Option<(Target, Trigger)>,
    /// `-save_condition`.
    pub save_condition: Option<Expr>,
    /// `-restore_condition`.
    pub restore_condition: Option<Expr>,
    /// `-retention_condition`.
    pub retention_condition: Option<Expr>,
    /// `-use_retention_as_primary`.
    pub use_retention_as_primary: bool,
    /// `-parameters`.
    pub parameters: Option<Vec<RetParam>>,
}

/// The options of one kind of strategy.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one record per strategy command, not in a hot path"
)]
pub enum Detail {
    /// `set_isolation`.
    Isolation(Isolation),
    /// `set_level_shifter`.
    LevelShifter(LevelShifter),
    /// `set_repeater`.
    Repeater(Repeater),
    /// `set_retention`.
    Retention(Retention),
}

/// A strategy as one command gave it, or as the commands of one strategy fold to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Strategy {
    /// The kind.
    pub kind: StrategyKind,
    /// The name of the strategy, a path of one part: the name is unique within its domain
    /// (5.3.3.3), so the scope of the command is no part of it.
    pub name: HierPath,
    /// The path of `-domain`.
    pub domain: HierPath,
    /// The index into `Model::files` and the line of the first command.
    pub at: (u32, u32),
    /// `-elements`; `None` if no command gave it, which makes the candidate a whole domain
    /// ([`Granularity::Domain`]).
    pub elements: ElementList,
    /// `-exclude_elements`; ignored for the precedence (5.7.9).
    pub exclude: ElementList,
    /// `-source`.
    pub source: Option<Endpoint>,
    /// `-sink`.
    pub sink: Option<Endpoint>,
    /// `-diff_supply_only`; the default is true.
    pub diff_supply_only: Option<bool>,
    /// `-use_functional_equivalence` (also what the deprecated `-use_equivalence` is read as);
    /// the default is true.
    pub use_functional_equivalence: Option<bool>,
    /// `-applies_to`.
    pub applies_to: Option<AppliesTo>,
    /// `-applies_to_boundary`; the default is both.
    pub applies_to_boundary: Option<Boundary>,
    /// `-applies_to_clamp`.
    pub applies_to_clamp: Option<Clamp>,
    /// `-applies_to_sink_off_clamp`.
    pub applies_to_sink_off_clamp: Option<Clamp>,
    /// `-applies_to_source_off_clamp`.
    pub applies_to_source_off_clamp: Option<Clamp>,
    /// `-location`; the default is `self`.
    pub location: Option<Location>,
    /// `-name_prefix`.
    pub name_prefix: Option<String>,
    /// `-name_suffix`.
    pub name_suffix: Option<String>,
    /// `-instance` pairs, in order, also the ones with the empty instance name.
    pub instances: Vec<Implemented>,
    /// The options of the kind.
    pub detail: Detail,
}

/// What a command gave, to fold into the strategy (5.10).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StrategyCmd {
    /// `-update` was given.
    pub update: bool,
    /// What the command gave.
    pub strategy: Strategy,
}

/// A candidate of a strategy for the connectivity step: the class and the element it comes
/// from. A strategy without `-elements` is one candidate of the class [`Granularity::Domain`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate<'a> {
    /// The class for the precedence.
    pub class: Granularity,
    /// The element; `None` for the whole domain.
    pub element: Option<&'a Element>,
}

/// A rule of the standard that a strategy breaks.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Options that exclude each other are given together.
    Exclusive(String),
    /// A lists that has to be as long as another is not.
    Lengths(String),
}

#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn put<T: PartialEq + Clone>(
    into: &mut Option<T>,
    from: &Option<T>,
    what: &'static str,
) -> Result<(), &'static str> {
    match (&*into, from) {
        (Some(a), Some(b)) if a != b => Err(what),
        (None, Some(b)) => {
            *into = Some(b.clone());
            Ok(())
        }
        _ => Ok(()),
    }
}

#[allow(clippy::ref_option, reason = "the field is `&Option<T>` at the call")]
fn union<T: PartialEq + Clone>(into: &mut Option<Vec<T>>, from: &Option<Vec<T>>) {
    let Some(from) = from else { return };
    let list = into.get_or_insert_with(Vec::new);
    for x in from {
        if !list.contains(x) {
            list.push(x.clone());
        }
    }
}

impl Strategy {
    /// Folds `other`, a later command of the same strategy, into this one (5.10): the element
    /// lists and the `-instance` pairs add up, flags are joined, and a value that is given again
    /// has to be the same.
    ///
    /// # Errors
    /// The name of the option whose new value conflicts with the old one; `self` may have
    /// changed, so the caller merges into a copy.
    pub fn merge(&mut self, other: &Strategy) -> Result<(), &'static str> {
        union(&mut self.elements, &other.elements);
        union(&mut self.exclude, &other.exclude);
        put(&mut self.source, &other.source, "-source")?;
        put(&mut self.sink, &other.sink, "-sink")?;
        put(
            &mut self.diff_supply_only,
            &other.diff_supply_only,
            "-diff_supply_only",
        )?;
        put(
            &mut self.use_functional_equivalence,
            &other.use_functional_equivalence,
            "-use_functional_equivalence",
        )?;
        put(&mut self.applies_to, &other.applies_to, "-applies_to")?;
        put(
            &mut self.applies_to_boundary,
            &other.applies_to_boundary,
            "-applies_to_boundary",
        )?;
        put(
            &mut self.applies_to_clamp,
            &other.applies_to_clamp,
            "-applies_to_clamp",
        )?;
        put(
            &mut self.applies_to_sink_off_clamp,
            &other.applies_to_sink_off_clamp,
            "-applies_to_sink_off_clamp",
        )?;
        put(
            &mut self.applies_to_source_off_clamp,
            &other.applies_to_source_off_clamp,
            "-applies_to_source_off_clamp",
        )?;
        put(&mut self.location, &other.location, "-location")?;
        put(&mut self.name_prefix, &other.name_prefix, "-name_prefix")?;
        put(&mut self.name_suffix, &other.name_suffix, "-name_suffix")?;
        for i in &other.instances {
            if !self.instances.contains(i) {
                self.instances.push(i.clone());
            }
        }
        match (&mut self.detail, &other.detail) {
            (Detail::Isolation(a), Detail::Isolation(b)) => {
                a.no_isolation |= b.no_isolation;
                a.force_isolation |= b.force_isolation;
                put(&mut a.clamp_value, &b.clamp_value, "-clamp_value")?;
                put(
                    &mut a.isolation_signal,
                    &b.isolation_signal,
                    "-isolation_signal",
                )?;
                put(
                    &mut a.isolation_sense,
                    &b.isolation_sense,
                    "-isolation_sense",
                )?;
                put(
                    &mut a.isolation_supply,
                    &b.isolation_supply,
                    "-isolation_supply",
                )?;
            }
            (Detail::LevelShifter(a), Detail::LevelShifter(b)) => {
                put(&mut a.rule, &b.rule, "-rule")?;
                put(&mut a.threshold, &b.threshold, "-threshold")?;
                a.no_shift |= b.no_shift;
                a.force_shift |= b.force_shift;
                put(&mut a.input_supply, &b.input_supply, "-input_supply")?;
                put(&mut a.output_supply, &b.output_supply, "-output_supply")?;
                put(
                    &mut a.internal_supply,
                    &b.internal_supply,
                    "-internal_supply",
                )?;
            }
            (Detail::Repeater(a), Detail::Repeater(b)) => {
                put(
                    &mut a.repeater_supply,
                    &b.repeater_supply,
                    "-repeater_supply",
                )?;
            }
            (Detail::Retention(a), Detail::Retention(b)) => {
                put(
                    &mut a.retention_supply,
                    &b.retention_supply,
                    "-retention_supply",
                )?;
                a.no_retention |= b.no_retention;
                put(&mut a.save_signal, &b.save_signal, "-save_signal")?;
                put(&mut a.restore_signal, &b.restore_signal, "-restore_signal")?;
                put(&mut a.save_condition, &b.save_condition, "-save_condition")?;
                put(
                    &mut a.restore_condition,
                    &b.restore_condition,
                    "-restore_condition",
                )?;
                put(
                    &mut a.retention_condition,
                    &b.retention_condition,
                    "-retention_condition",
                )?;
                a.use_retention_as_primary |= b.use_retention_as_primary;
                put(&mut a.parameters, &b.parameters, "-parameters")?;
            }
            _ => return Err("the kind"),
        }
        Ok(())
    }

    /// The candidates of the strategy for the precedence (5.7.4.2, 5.7.3): one per element of
    /// `-elements`, or one of the whole domain if there is none. `-exclude_elements` is ignored
    /// (5.7.9). An empty `-elements {}` has no candidate: the strategy applies to nothing.
    #[must_use]
    pub fn candidates(&self) -> Vec<Candidate<'_>> {
        match &self.elements {
            None => vec![Candidate {
                class: Granularity::Domain,
                element: None,
            }],
            Some(list) => {
                let retention = self.kind == StrategyKind::Retention;
                let mut out = Vec::with_capacity(list.len());
                for e in list {
                    out.push(Candidate {
                        class: e.class,
                        element: Some(e),
                    });
                    // 5.7.3 d) is the instance, e) the instances included below it.
                    if retention && e.class == Granularity::Instance && e.hierarchical {
                        out.push(Candidate {
                            class: Granularity::Transitive,
                            element: Some(e),
                        });
                    }
                }
                out
            }
        }
    }

    /// The location, with the default of 6.45, 6.46.
    #[must_use]
    pub fn location(&self) -> Location {
        self.location.unwrap_or(Location::SelfDomain)
    }

    /// The boundary, with the default of the standard (both).
    #[must_use]
    pub fn boundary(&self) -> Boundary {
        self.applies_to_boundary.unwrap_or(Boundary::Both)
    }

    /// `-diff_supply_only`, with the default (true).
    #[must_use]
    pub fn diff_supply_only(&self) -> bool {
        self.diff_supply_only.unwrap_or(true)
    }

    /// `-use_functional_equivalence`, with the default (true).
    #[must_use]
    pub fn use_functional_equivalence(&self) -> bool {
        self.use_functional_equivalence.unwrap_or(true)
    }

    /// The rules that hold for the strategy as folded so far, and keep holding when a later
    /// command adds to it (the rules that a later command can still satisfy are checked when the
    /// files have ended, by [`Strategy::incomplete`]).
    #[must_use]
    pub fn problem(&self) -> Option<Problem> {
        let kind = self.kind.command();
        let others = |what: &str, list: &[(&str, bool)]| -> Option<Problem> {
            let given: Vec<&str> = list.iter().filter(|(_, g)| *g).map(|(n, _)| *n).collect();
            (!given.is_empty()).then(|| {
                Problem::Exclusive(format!(
                    "`{kind}`: `{what}` excludes {} (6.{})",
                    given.join(", "),
                    match self.kind {
                        StrategyKind::Isolation => "45",
                        StrategyKind::LevelShifter => "46",
                        _ => "49",
                    }
                ))
            })
        };
        let common = [
            ("-name_prefix", self.name_prefix.is_some()),
            ("-name_suffix", self.name_suffix.is_some()),
            ("-instance", !self.instances.is_empty()),
            ("-location", self.location.is_some()),
        ];
        match &self.detail {
            Detail::Isolation(i) if i.no_isolation => {
                let mut list = vec![("-force_isolation", i.force_isolation)];
                list.extend(common);
                list.extend([
                    ("-isolation_signal", i.isolation_signal.is_some()),
                    ("-isolation_sense", i.isolation_sense.is_some()),
                    ("-isolation_supply", i.isolation_supply.is_some()),
                ]);
                others("-no_isolation", &list)
            }
            Detail::LevelShifter(l) if l.no_shift => {
                let mut list = vec![("-force_shift", l.force_shift)];
                list.extend(common);
                list.extend([
                    ("-input_supply", l.input_supply.is_some()),
                    ("-output_supply", l.output_supply.is_some()),
                    ("-internal_supply", l.internal_supply.is_some()),
                ]);
                others("-no_shift", &list)
            }
            Detail::Isolation(i) => {
                let lens: Vec<(&str, usize)> = [
                    ("-clamp_value", i.clamp_value.as_ref().map(Vec::len)),
                    (
                        "-isolation_signal",
                        i.isolation_signal.as_ref().map(Vec::len),
                    ),
                    ("-isolation_sense", i.isolation_sense.as_ref().map(Vec::len)),
                    (
                        "-isolation_supply",
                        i.isolation_supply.as_ref().map(Vec::len),
                    ),
                ]
                .into_iter()
                .filter_map(|(n, l)| l.map(|l| (n, l)))
                .filter(|(_, l)| *l > 1)
                .collect();
                match lens.split_first() {
                    Some(((first, n), rest)) => rest.iter().find(|(_, m)| m != n).map(|(other, m)| {
                        Problem::Lengths(format!(
                            "`{kind}`: `{first}` has {n} values and `{other}` has {m}; the lists of -clamp_value, -isolation_signal, -isolation_sense and -isolation_supply have the same length (6.45)"
                        ))
                    }),
                    None => None,
                }
            }
            _ => None,
        }
    }

    /// What is missing from the strategy folded from all its commands, as `(option, why)`
    /// pairs; each is an error once no command can add to it.
    #[must_use]
    pub fn incomplete(&self) -> Vec<(&'static str, &'static str)> {
        let mut out = Vec::new();
        match &self.detail {
            Detail::Isolation(i) => {
                if i.isolation_sense.is_some() && i.isolation_signal.is_none() {
                    out.push((
                        "-isolation_sense",
                        "it needs `-isolation_signal` in the same strategy (6.45)",
                    ));
                }
            }
            Detail::Retention(r) => {
                if r.save_signal.is_some() != r.restore_signal.is_some() {
                    out.push((
                        "-save_signal",
                        "`-save_signal` and `-restore_signal` go together (6.50)",
                    ));
                }
                if !r.no_retention
                    && r.save_signal.is_none()
                    && r.restore_signal.is_none()
                    && r.retention_condition.is_none()
                {
                    out.push((
                        "-retention_condition",
                        "without `-save_signal` and `-restore_signal` the strategy needs `-retention_condition` (6.50)",
                    ));
                }
                if let Some(p) = &r.parameters {
                    for (a, b) in [
                        (RetParam::RetSupCor, RetParam::NoRetSupCor),
                        (RetParam::SavResCor, RetParam::NoSavResCor),
                    ] {
                        if p.contains(&a) && p.contains(&b) {
                            out.push((
                                "-parameters",
                                "it names both a corruption parameter and its negation (6.50)",
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }
}

/// The strategies of the model, one per kind, name and domain, in that order, with each
/// strategy and its `-update` commands folded (5.10).
#[must_use]
pub fn strategies(model: &Model) -> Vec<Strategy> {
    let mut out: BTreeMap<(StrategyKind, HierPath, HierPath), Strategy> = BTreeMap::new();
    for rec in &model.commands {
        let CommandKind::SetStrategy(c) = &rec.kind else {
            continue;
        };
        let key = (
            c.strategy.kind,
            c.strategy.name.clone(),
            c.strategy.domain.clone(),
        );
        #[allow(clippy::single_match_else, reason = "the arms read as the two cases")]
        match out.get_mut(&key) {
            // A model of a read has no conflict: the reader checked every command against the
            // folded strategy before it recorded it.
            Some(s) => {
                let _ = s.merge(&c.strategy);
            }
            None => {
                let mut s = c.strategy.clone();
                s.at = (rec.file, rec.line);
                out.insert(key, s);
            }
        }
    }
    out.into_values().collect()
}

/// `set_retention_elements` (6.51): a named list of state elements whose state is kept
/// together.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RetentionList {
    /// The path of the list: the scope and the name.
    pub name: HierPath,
    /// `-elements`.
    pub elements: Vec<Element>,
    /// `-applies_to`: a filter on the `UPF_retention` attribute.
    pub applies_to: Option<RetentionFilter>,
    /// `-exclude_elements`.
    pub exclude: ElementList,
    /// `-retention_purpose`; the default is required.
    pub purpose: Option<Purpose>,
    /// `-transitive`; the default is true.
    pub transitive: Option<bool>,
}

/// `-applies_to` of `set_retention_elements`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetentionFilter {
    /// `required`.
    Required,
    /// `optional`.
    Optional,
    /// `not_required`.
    NotRequired,
    /// `not_optional`.
    NotOptional,
}

/// `-retention_purpose`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// `required`.
    Required,
    /// `optional`.
    Optional,
}

/// `set_partial_on_translation` (6.47).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartialOn {
    /// `OFF`.
    Off,
    /// `FULL_ON`.
    FullOn,
}

/// `{port net_ref}` of a `-port_map`. The net reference is kept as written: a logic or supply
/// net name or one of the symbolic references of 6.37 and 6.59 (`save_signal`,
/// `retention_supply.power`, `~isolation_signal`); it is resolved with the strategy.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PortMap {
    /// The port of the model or cell.
    pub port: String,
    /// The net reference.
    pub net_ref: String,
}

/// `map_repeater_cell` (6.36).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MapRepeater {
    /// The repeater strategy: its name, unique in `domain` (5.3.3.3).
    pub strategy: HierPath,
    /// `-domain`.
    pub domain: HierPath,
    /// `-elements`.
    pub elements: ElementList,
    /// `-exclude_elements`.
    pub exclude: ElementList,
    /// `-lib_cells`.
    pub lib_cells: Option<Vec<String>>,
}

/// `map_retention_cell` (6.37).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MapRetention {
    /// The retention strategies by name, in order.
    pub strategies: Vec<HierPath>,
    /// `-domain`.
    pub domain: HierPath,
    /// `-elements`.
    pub elements: ElementList,
    /// `-exclude_elements`.
    pub exclude: ElementList,
    /// `-lib_cells`.
    pub lib_cells: Option<Vec<String>>,
    /// `-lib_cell_type`.
    pub lib_cell_type: Option<String>,
    /// `-lib_model_name`.
    pub lib_model_name: Option<String>,
    /// `-port_map`; with `-lib_model_name` only.
    pub port_map: Option<Vec<PortMap>>,
}

/// `use_interface_cell` (6.59).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct UseInterfaceCell {
    /// The name of the implementation.
    pub name: String,
    /// `-strategy` by name: at most one isolation and one level-shifter strategy.
    pub strategies: Vec<HierPath>,
    /// `-domain`.
    pub domain: HierPath,
    /// `-lib_cells`.
    pub lib_cells: Vec<String>,
    /// `-port_map`.
    pub port_map: Option<Vec<PortMap>>,
    /// `-elements`.
    pub elements: ElementList,
    /// `-exclude_elements`.
    pub exclude: ElementList,
    /// `-applies_to_clamp`.
    pub applies_to_clamp: Option<Clamp>,
    /// The deprecated `-update_any`, as written (Annex D names no replacement).
    pub update_any: Option<Clamp>,
    /// `-force_function`.
    pub force_function: bool,
    /// `-inverter_supply_set`.
    pub inverter_supply_set: Option<Vec<Ref>>,
}

/// `name_format` (6.38): the affixes one command gave. No option is a reset to the defaults.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct NameFormat {
    /// `-isolation_prefix`; the default is the empty string.
    pub isolation_prefix: Option<String>,
    /// `-isolation_suffix`; the default is `_UPF_ISO`.
    pub isolation_suffix: Option<String>,
    /// `-level_shift_prefix`; the default is the empty string.
    pub level_shift_prefix: Option<String>,
    /// `-level_shift_suffix`; the default is `_UPF_LS`.
    pub level_shift_suffix: Option<String>,
    /// `-implicit_supply_suffix`; the default is `_UPF_IS`.
    pub implicit_supply_suffix: Option<String>,
    /// `-implicit_logic_prefix`; the default is the empty string.
    pub implicit_logic_prefix: Option<String>,
    /// `-implicit_logic_suffix`; the default is `_UPF_IL`.
    pub implicit_logic_suffix: Option<String>,
}

impl NameFormat {
    /// No affix is given: the command resets the format.
    #[must_use]
    pub fn is_reset(&self) -> bool {
        *self == NameFormat::default()
    }

    /// The affixes in force after all `name_format` commands of the model, in the order of the
    /// options; a reset clears the earlier ones. Affixes nobody gave are `None` and take the
    /// default of 6.38.
    #[must_use]
    pub fn in_force(model: &Model) -> NameFormat {
        let mut out = NameFormat::default();
        for rec in &model.commands {
            let CommandKind::NameFormat(n) = &rec.kind else {
                continue;
            };
            if n.is_reset() {
                out = NameFormat::default();
                continue;
            }
            for (to, from) in [
                (&mut out.isolation_prefix, &n.isolation_prefix),
                (&mut out.isolation_suffix, &n.isolation_suffix),
                (&mut out.level_shift_prefix, &n.level_shift_prefix),
                (&mut out.level_shift_suffix, &n.level_shift_suffix),
                (&mut out.implicit_supply_suffix, &n.implicit_supply_suffix),
                (&mut out.implicit_logic_prefix, &n.implicit_logic_prefix),
                (&mut out.implicit_logic_suffix, &n.implicit_logic_suffix),
            ] {
                if from.is_some() {
                    to.clone_from(from);
                }
            }
        }
        out
    }
}
