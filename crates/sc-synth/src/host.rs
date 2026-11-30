//! The passes that a generic `pass.<ir>` command and the pass tests run on an IR text.
//!
//! [`WordText::read`] and [`BitText::read`] read the canonical text of an IR into a database of
//! their own (the datapath regions of the text are in it), [`run_word`] and [`run_bit`] run the
//! pipeline of a pass text on it through [`sc_pass::run_pass`], so a pass runs here as it runs in
//! a flow, with the input check, the result check and the self-check, and `print` writes the
//! canonical text of the result.
//!
//! - Passes. Only a pass whose `PassMeta::hostable` is set is run here, and only on the IR of
//!   its anchor: the Word IR passes `canonicalize`, `width_reduce` and `gvn`, and the Bit
//!   IR pass `dce`. A nest (`modules(..)`) is refused (`SYN1505`): every pass here
//!   already runs its units in parallel.
//! - Netlist. [`NetlistText`] is the text `sc.netlist 1`, the library lines (`liberty <path>`,
//!   `tech_lef <path>`, `cell_lef <path>`, relative to the directory of the text) and structural
//!   Verilog, which our own reader loads into a database of its own; [`run_netlist`] runs the
//!   pass `insert_ties` on it through the runner on a [`NetlistSubject`], and `print` writes the
//!   header and the Verilog of our own writer.
//! - Options. The options of a pass are the knobs of the pipeline text: `canonicalize` takes
//!   one boolean for each compare rule (`arms`, `decoders`, `min_max`, `sub_compare`, `add_eq`,
//!   `add_eq_shared`, `add_ult`; the rules `const_fold` to `or_eq_ult` have none) and `narrow`
//!   takes `facts`. Another option, or a value of another type, is `SYN1504`.
//! - Mutations. [`Mutation`] names the test-only fault hooks of the passes (`fold.<name>`,
//!   `width_reduce.<rule>`, `facts.<rule>`). The pass tests run a case against a mutation and must see
//!   it fail; no command reads one.
//! - Cost. One run reads the text, runs the passes one after the other (each in parallel inside)
//!   and prints; nothing here loops over modules times the design.

use sc_api::diag::{Code, Diagnostic};
use sc_api::knob::{KnobValue, Knobs as _};
use sc_bit::BitIr;
use sc_db::{Db, DpRegionTable};
use sc_kernel::Env;
use sc_pass::{IrKind, Item, PassMeta, PassSpec, Pipeline, run_pass};
use sc_word::{FactRule, FoldFlag, FoldMutation, FoldOpts, NarrowRule, WordIr};

use crate::codes::{SYN1501, SYN1502, SYN1503, SYN1504, SYN1505, SYN1506, SYN1606};
use crate::dce::{BitRefinement, BitSubject, Dce, DceFault};
use crate::insert_ties::{InsertTies, TieFault, TieKnobs};
use crate::netlist::{NetlistRefinement, NetlistSubject};
use crate::word::{WordRefinement, WordSubject};
use crate::{Canonicalize, Gvn, WidthReduce};

/// A test-only fault of a pass, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutation {
    /// A fault of a compare rule of `canonicalize`.
    Fold(FoldMutation),
    /// A fault of a rule of `narrow`.
    WidthReduce(NarrowRule),
    /// A fault of the analysis that `narrow` reads.
    Facts(FactRule),
    /// A fault of `remove_unread`.
    Dce(DceFault),
    /// A fault of `insert_ties`.
    Ties(TieFault),
}

/// The names of the faults of `canonicalize`, as the `MUTATE:` line of a case writes them after
/// `fold.`.
const FOLD_MUTATIONS: &[(&str, FoldMutation)] = &[
    ("decoder_off_by_one", FoldMutation::DecoderOffByOne),
    ("decoder_any_base", FoldMutation::DecoderAnyBase),
    ("min_max_arms", FoldMutation::MinMaxArms),
    ("borrow_low", FoldMutation::BorrowLow),
    ("add_eq_plain_k", FoldMutation::AddEqPlainK),
    ("add_ult_no_one", FoldMutation::AddUltNoOne),
    ("shift_off", FoldMutation::ShiftOff),
    ("arm_complement", FoldMutation::ArmComplement),
];

impl Mutation {
    /// The mutation called `name`: `fold.<fault>`, `width_reduce.<rule>` or `facts.<rule>`.
    ///
    /// # Errors
    /// `SYN1506` for a name that is none of them.
    pub fn parse(name: &str) -> Result<Mutation, Diagnostic> {
        let found = name.split_once('.').and_then(|(group, rest)| match group {
            "fold" => FOLD_MUTATIONS
                .iter()
                .find(|(n, _)| *n == rest)
                .map(|(_, m)| Mutation::Fold(*m)),
            "width_reduce" => NarrowRule::ALL
                .iter()
                .find(|r| r.name() == rest)
                .map(|r| Mutation::WidthReduce(*r)),
            "facts" => FactRule::ALL
                .iter()
                .find(|r| r.name() == rest)
                .map(|r| Mutation::Facts(*r)),
            "dce" => (rest == "read_register").then_some(Mutation::Dce(DceFault::ReadRegister)),
            "insert_ties" => match rest {
                "wrong_value" => Some(Mutation::Ties(TieFault::WrongValue)),
                "skip_load" => Some(Mutation::Ties(TieFault::SkipLoad)),
                _ => None,
            },
            _ => None,
        });
        found.ok_or_else(|| {
            Diagnostic::new(
                SYN1506,
                format!(
                    "`{name}` is no mutation: use `fold.<fault>`, `width_reduce.<rule>`, `facts.<rule>`, `dce.read_register`, `insert_ties.wrong_value` or `insert_ties.skip_load`"
                ),
            )
        })
    }

    /// Every mutation, in a fixed order.
    #[must_use]
    pub fn all() -> Vec<Mutation> {
        let mut v: Vec<Mutation> = FOLD_MUTATIONS
            .iter()
            .map(|(_, m)| Mutation::Fold(*m))
            .collect();
        v.extend(NarrowRule::ALL.iter().map(|r| Mutation::WidthReduce(*r)));
        v.extend(FactRule::ALL.iter().map(|r| Mutation::Facts(*r)));
        v.push(Mutation::Dce(DceFault::ReadRegister));
        v.push(Mutation::Ties(TieFault::WrongValue));
        v.push(Mutation::Ties(TieFault::SkipLoad));
        v
    }
}

/// A Word IR read from text, with the database that holds its regions.
pub struct WordText {
    db: Db,
    /// The Word IR.
    pub ir: WordIr,
}

impl WordText {
    /// Reads the canonical text of a Word IR. `file` names the text in the diagnostics.
    ///
    /// # Errors
    /// The diagnostics of the reader (`WRD0201` to `WRD0207`, then the verifier's).
    pub fn read(text: &str, file: &str) -> Result<WordText, Vec<Diagnostic>> {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (ir, _) = sc_word::text::parse(text, file, &mut txn)?;
        let _ = txn.commit("pass.word");
        Ok(WordText { db, ir })
    }

    /// The canonical text of the IR.
    #[must_use]
    pub fn print(&self) -> String {
        sc_word::text::print(&self.ir, &self.db.snapshot().design)
    }

    /// The datapath regions of the text.
    #[must_use]
    pub fn regions(&self) -> DpRegionTable {
        self.db.snapshot().design.dp_regions.clone()
    }
}

/// A Bit IR read from text, with the database that holds its regions.
pub struct BitText {
    db: Db,
    /// The Bit IR.
    pub ir: BitIr,
}

impl BitText {
    /// Reads the canonical text of a Bit IR. `file` names the text in the diagnostics.
    ///
    /// # Errors
    /// The diagnostics of the reader (`BIT0601` to `BIT0607`, then the verifier's).
    pub fn read(text: &str, file: &str) -> Result<BitText, Vec<Diagnostic>> {
        let mut db = Db::new();
        let mut txn = db.begin();
        let ir = sc_bit::text::parse(text, file, &mut txn)?;
        let _ = txn.commit("pass.bit");
        Ok(BitText { db, ir })
    }

    /// The canonical text of the IR.
    #[must_use]
    pub fn print(&self) -> String {
        sc_bit::text::print(&self.ir, &self.db.snapshot().design)
    }

    /// The datapath regions of the text.
    #[must_use]
    pub fn regions(&self) -> DpRegionTable {
        self.db.snapshot().design.dp_regions.clone()
    }
}

fn err(code: Code, message: String) -> Diagnostic {
    Diagnostic::new(code, message)
}

/// Reads `text` as a pipeline of the IR `ir`, and gives the passes in the order they run.
fn passes(text: &str, ir: IrKind) -> Result<Vec<PassSpec>, Diagnostic> {
    let pipeline = Pipeline::parse(text).map_err(|e| {
        err(
            SYN1501,
            format!("pipeline `{text}`, column {}: {}", e.column, e.message),
        )
    })?;
    if pipeline.anchor != ir {
        return Err(err(
            SYN1502,
            format!(
                "pipeline `{text}` is anchored on `{}`, but the command works on `{}`",
                pipeline.anchor.anchor(),
                ir.anchor()
            ),
        ));
    }
    let mut out = Vec::new();
    for item in &pipeline.items {
        match item {
            Item::Pass(p) => out.push(p.clone()),
            Item::Nest(n) => {
                return Err(err(
                    SYN1505,
                    format!(
                        "pipeline `{text}`, column {}: the passes here run their units in parallel and take no `{}(..)` nest",
                        n.column, n.unit
                    ),
                ));
            }
        }
    }
    Ok(out)
}

fn unknown_pass(spec: &PassSpec, hosted: &[PassMeta]) -> Diagnostic {
    let names: Vec<&str> = hosted.iter().map(|m| m.name).collect();
    err(
        SYN1503,
        format!(
            "column {}: `{}` is not a pass that can run on this IR text; the passes are {}",
            spec.column,
            spec.name,
            names.join(", ")
        ),
    )
}

fn bool_option(spec: &PassSpec, key: &str, value: &KnobValue) -> Result<bool, Diagnostic> {
    match value {
        KnobValue::Bool(b) => Ok(*b),
        other => Err(err(
            SYN1504,
            format!(
                "column {}: option `{key}` of `{}` is a boolean, not {other:?}",
                spec.column, spec.name
            ),
        )),
    }
}

fn no_options(spec: &PassSpec) -> Result<(), Diagnostic> {
    match spec.options.first() {
        None => Ok(()),
        Some((k, _)) => Err(err(
            SYN1504,
            format!(
                "column {}: `{}` has no option `{k}`",
                spec.column, spec.name
            ),
        )),
    }
}

const FLAGS: &[(&str, FoldFlag)] = &[
    ("arms", FoldFlag::Arms),
    ("decoders", FoldFlag::Decoders),
    ("min_max", FoldFlag::MinMax),
    ("sub_compare", FoldFlag::SubCompare),
    ("add_eq", FoldFlag::AddEq),
    ("add_eq_shared", FoldFlag::AddEqShared),
    ("add_ult", FoldFlag::AddUlt),
];

/// The Word IR passes of a pipeline text, built with their options and the mutation.
enum WordPass {
    Canonicalize(Canonicalize),
    WidthReduce(WidthReduce),
    Gvn(Gvn),
}

/// The passes that run on a Word IR text.
pub const WORD_PASSES: &[PassMeta] = &[Canonicalize::META, WidthReduce::META, Gvn::META];

fn word_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    match spec.name.as_str() {
        n if n == Canonicalize::META.name => {
            let mut opts = FoldOpts::all();
            for (k, v) in &spec.options {
                let Some((_, flag)) = FLAGS.iter().find(|(n, _)| n == k) else {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `canonicalize` has no option `{k}`; the options are {}",
                            spec.column,
                            FLAGS.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")
                        ),
                    ));
                };
                opts = opts.with(*flag, bool_option(spec, k, v)?);
            }
            if let Some(Mutation::Fold(m)) = mutation {
                opts = opts.mutated(m);
            }
            Ok(WordPass::Canonicalize(Canonicalize::with(opts)))
        }
        n if n == WidthReduce::META.name => {
            let mut p = WidthReduce::default();
            for (k, v) in &spec.options {
                if k != "facts" {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `narrow` has no option `{k}`; the option is facts",
                            spec.column
                        ),
                    ));
                }
                p.facts = bool_option(spec, k, v)?;
            }
            match mutation {
                Some(Mutation::WidthReduce(r)) => p.mutant = Some(r),
                Some(Mutation::Facts(r)) => p.fact_mutant = Some(r),
                _ => {}
            }
            Ok(WordPass::WidthReduce(p))
        }
        n if n == Gvn::META.name => {
            no_options(spec)?;
            Ok(WordPass::Gvn(Gvn::default()))
        }
        _ => Err(unknown_pass(spec, WORD_PASSES)),
    }
}

/// The environment of a hosted run: the default knobs of the synthesis passes with the self-checks
/// on (`run.self_check`), run seed 1.
fn env(step: &str) -> Env {
    let mut env = Env::default();
    for d in crate::knobs::dev_knob_defs()
        .into_iter()
        .chain(TieKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    step.clone_into(&mut env.step);
    env.seed = 1;
    env
}

/// Runs the Word IR pipeline `pipeline` (`word(canonicalize)`) on `text`. Each pass runs through
/// the runner, with its self-check. A failed pass leaves `text` as the passes before it made
/// it.
///
/// # Errors
/// `SYN1501` to `SYN1506` for the pipeline and the mutation, and whatever the runner and the
/// pass raise.
pub fn run_word(
    text: &mut WordText,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Word)?;
    let mut list = Vec::new();
    for s in &specs {
        list.push(word_pass(s, mutation)?);
    }
    let mut subject = WordSubject {
        ir: text.ir.clone(),
        regions: text.regions(),
        onehot_conflicts: 1000,
    };
    let mut env = env("pass.word");
    for p in &mut list {
        match p {
            WordPass::Canonicalize(p) => run_pass(&mut env, p, &mut subject, &WordRefinement)?,
            WordPass::WidthReduce(p) => run_pass(&mut env, p, &mut subject, &WordRefinement)?,
            WordPass::Gvn(p) => run_pass(&mut env, p, &mut subject, &WordRefinement)?,
        };
    }
    text.ir = subject.ir;
    Ok(())
}

/// The passes that run on a Bit IR text.
pub const BIT_PASSES: &[PassMeta] = &[Dce::META];

/// Runs the Bit IR pipeline `pipeline` (`bit(dce)`) on `text`. The tops of the
/// design are the modules that nothing instantiates, and no module is kept.
///
/// # Errors
/// `SYN1501` to `SYN1505` for the pipeline, and whatever the runner and the pass raise.
pub fn run_bit(
    text: &mut BitText,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Bit)?;
    for s in &specs {
        if s.name != Dce::META.name {
            return Err(unknown_pass(s, BIT_PASSES));
        }
        no_options(s)?;
    }
    let mut subject = BitSubject {
        ir: text.ir.clone(),
        regions: text.regions(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut env = env("pass.bit");
    for _ in &specs {
        let mut pass = Dce::default();
        if let Some(Mutation::Dce(f)) = mutation {
            pass.fault = Some(f);
        }
        run_pass(&mut env, &mut pass, &mut subject, &BitRefinement)?;
    }
    text.ir = subject.ir;
    Ok(())
}

// ---- the netlist ------------------------------------------------------------------------------

/// The passes that run on a netlist text.
pub const NETLIST_PASSES: &[PassMeta] = &[InsertTies::META];

/// A netlist read from text, in a database of its own.
pub struct NetlistText {
    db: Db,
    /// The library lines of the text, as read, for `print`.
    header: Vec<String>,
}

fn header_error(file: &str, line: usize, what: &str) -> Vec<Diagnostic> {
    vec![err(SYN1606, format!("{file}, line {line}: {what}"))]
}

/// The path of a library line: the rest of the line, with or without quotes.
fn line_path(rest: &str) -> &str {
    let t = rest.trim();
    t.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(t)
}

impl NetlistText {
    /// Reads a netlist text: the header `sc.netlist 1`, the library lines and structural
    /// Verilog. The library paths are relative to `base`. `file` names the text in the
    /// diagnostics.
    ///
    /// # Errors
    /// `SYN1606` for a header or library line that is wrong or a library that does not build,
    /// then the diagnostics of the Verilog reader and loader.
    pub fn read(
        text: &str,
        file: &str,
        base: &std::path::Path,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let mut lines = text.lines().enumerate().peekable();
        let first = loop {
            match lines.next() {
                Some((_, l)) if l.trim().is_empty() => {}
                Some((i, l)) => break (i, l.trim()),
                None => return Err(header_error(file, 1, "the text is empty")),
            }
        };
        if first.1 != "sc.netlist 1" {
            return Err(header_error(
                file,
                first.0 + 1,
                "the first line is not `sc.netlist 1`",
            ));
        }
        let (mut liberty, mut tech, mut cells) = (None, None, Vec::new());
        let mut header = Vec::new();
        let mut verilog_from = text.len();
        while let Some(&(i, l)) = lines.peek() {
            let t = l.trim();
            let Some((key, rest)) = t.split_once(' ') else {
                if t.is_empty() {
                    lines.next();
                    continue;
                }
                break;
            };
            let slot = match key {
                "liberty" | "tech_lef" | "cell_lef" => key,
                _ => break,
            };
            let path = base.join(line_path(rest));
            let source = |p: &std::path::Path| -> Result<sc_libbuild::SourceFile, Vec<Diagnostic>> {
                let bytes = std::fs::read(p).map_err(|e| {
                    header_error(file, i + 1, &format!("cannot read `{}`: {e}", p.display()))
                })?;
                Ok(sc_libbuild::SourceFile {
                    path: p.display().to_string(),
                    bytes,
                })
            };
            match slot {
                "liberty" => liberty = Some(source(&path)?),
                "tech_lef" => tech = Some(source(&path)?),
                _ => cells.push(source(&path)?),
            }
            header.push(t.to_owned());
            lines.next();
        }
        if let Some(&(i, _)) = lines.peek() {
            // The byte offset of line `i`.
            verilog_from = text
                .lines()
                .take(i)
                .map(|l| l.len() + 1)
                .sum::<usize>()
                .min(text.len());
        }
        let (Some(liberty), Some(tech_lef)) = (liberty, tech) else {
            return Err(header_error(
                file,
                first.0 + 2,
                "a `liberty` line and a `tech_lef` line are needed",
            ));
        };
        let built = sc_libbuild::build(
            &sc_libbuild::LibInputs {
                liberty,
                tech_lef,
                cell_lefs: cells,
            },
            "pass.netlist",
        )?;
        let lib = sc_db::LoadedLib {
            path: "pass.netlist".to_owned(),
            digest: built.digest,
            library: std::sync::Arc::new(built.library),
        };
        let libs = sc_db::LibSet::from_libraries("tt", vec![lib])
            .map_err(|e| header_error(file, 1, &format!("the library does not load: {e:?}")))?;
        let mut db = Db::new();
        let mut diags = Vec::new();
        let (netlist, d) = sc_verilog::read(&text.as_bytes()[verilog_from..], file)?;
        diags.extend(d);
        let mut t = db.begin();
        t.set_libs(libs)
            .map_err(|e| header_error(file, 1, &format!("the library does not set: {e}")))?;
        sc_io::verilog::load(&[netlist], None, &mut t)?;
        let _ = t.commit("pass.netlist");
        Ok(NetlistText { db, header })
    }

    /// The text of the netlist: the header and the Verilog of our own writer.
    ///
    /// # Errors
    /// The error of the writer (`VLG02xx`).
    pub fn print(&self) -> Result<String, Diagnostic> {
        let v = sc_io::verilog::write(&self.db.snapshot().design)?;
        let mut out = String::from("sc.netlist 1\n");
        for l in &self.header {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(&v);
        Ok(out)
    }

    /// The database of the text.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The database of the text, by value (a netlist subject owns it while a pass runs).
    #[must_use]
    pub fn into_db(self) -> Db {
        self.db
    }
}

/// Runs the netlist pipeline `pipeline` (`netlist(insert_ties)`) on `text`. Each pass runs
/// through the runner on a [`NetlistSubject`], with its self-check; a failed pass takes its
/// commit back.
///
/// # Errors
/// `SYN1501` to `SYN1506` for the pipeline and the mutation, and whatever the runner and the
/// pass raise.
pub fn run_netlist(
    text: &mut NetlistText,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Netlist)?;
    for s in &specs {
        if s.name != InsertTies::META.name {
            return Err(unknown_pass(s, NETLIST_PASSES));
        }
    }
    let mut subject = NetlistSubject::new(std::mem::take(&mut text.db));
    let mut result = Ok(());
    for spec in &specs {
        let run = netlist_env(spec).and_then(|mut env| {
            let mut pass = InsertTies::default();
            if let Some(Mutation::Ties(f)) = mutation {
                pass.fault = Some(f);
            }
            run_pass(&mut env, &mut pass, &mut subject, &NetlistRefinement).map(|_| ())
        });
        if let Err(e) = run {
            result = Err(e);
            break;
        }
    }
    text.db = subject.into_db();
    result
}

/// The environment of one netlist pass: the hosted defaults with the options of `spec` set
/// (`max_fanout` is `tie.max_fanout`, `dont_use` is `synth.dont_use`).
fn netlist_env(spec: &PassSpec) -> Result<Env, Diagnostic> {
    let mut env = env("pass.netlist");
    for (k, v) in &spec.options {
        let (knob, value) = match (k.as_str(), v) {
            ("max_fanout", KnobValue::Int(_)) => ("tie.max_fanout", v.clone()),
            ("dont_use", KnobValue::List(_)) => ("synth.dont_use", v.clone()),
            ("max_fanout" | "dont_use", other) => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: option `{k}` of `{}` has another type than {other:?}",
                        spec.column, spec.name
                    ),
                ));
            }
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `{}` has no option `{k}`; the options are max_fanout and dont_use",
                        spec.column, spec.name
                    ),
                ));
            }
        };
        env.knobs.insert(knob.to_owned(), value);
    }
    Ok(env)
}
