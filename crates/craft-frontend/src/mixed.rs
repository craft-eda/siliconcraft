//! Mixed-language (`SystemVerilog`/Verilog + VHDL) elaboration and exchange joining.
//!
//! Each worker elaborates its own language to the canonical exchange (`sc-slang-exchange` v1),
//! emitting instances of modules defined in the other language as unresolved `library_cell`
//! references. [`join`] merges the exchanges into one valid exchange: remapping files, types
//! and construct records, linking cross-language instances by module/entity name, checking
//! port names and shapes (`RTL0432`, `RTL0433`), rejecting duplicate definitions (`RTL0431`)
//! and cross-language cycles (`RTL0434`), and ordering reachable modules in post-order.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Diagnostic, Location};
use craft_worker::WorkerEnv;

use crate::codes::{
    MIXED_CYCLE, MIXED_DUPLICATE_MODULE, MIXED_NO_TOP, MIXED_PORT_SHAPE, MIXED_PORT_UNKNOWN,
};
use crate::exchange::bundle::SlangOptions;
use crate::exchange::model::{Exchange, Expr, FORMAT, Inst, Module, Span, Stmt, Type, VERSION};
use crate::ghdl;
use crate::rtl::{FileKind, Rtl};
use crate::slang::{self, Elaborated};
use crate::vhdl::VhdlOptions;

/// Maximum number of cross-language alternation rounds in [`elaborate`].
const MAX_MIXED_ROUNDS: usize = 16;

/// The source language of an exchange fragment being joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lang {
    /// `SystemVerilog` or Verilog, elaborated by `sc-slang-worker`.
    Sv,
    /// VHDL, elaborated by `sc-ghdl-worker`.
    Vhdl,
}

impl Lang {
    /// The name of the language in a message.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Lang::Sv => "SystemVerilog",
            Lang::Vhdl => "VHDL",
        }
    }
}

/// One elaborated exchange tagged with its source language.
#[derive(Clone, Debug)]
pub struct Fragment {
    /// The source language of `exchange`.
    pub lang: Lang,
    /// The elaborated canonical exchange.
    pub exchange: Exchange,
}

/// Joins elaborated fragments from `SystemVerilog`/Verilog and VHDL into one canonical
/// [`Exchange`] rooted at `tops`.
///
/// # Errors
/// - `RTL0431` when a module/entity name is defined in both `SystemVerilog`/Verilog and VHDL.
/// - `RTL0432` when a cross-language instance connects an unknown port name.
/// - `RTL0433` when a cross-language port connection mismatches the target port shape or width.
/// - `RTL0434` when a cross-language instantiation cycle exists.
/// - `RTL0435` when a requested top module/entity is missing from every fragment.
pub fn join(fragments: &[Fragment], tops: &[String]) -> Result<Exchange, Vec<Diagnostic>> {
    let mut merged = MergedTables::collect(fragments)?;
    merged.link_cross_language()?;
    let top_raw = merged.resolve_tops(tops)?;
    let (ordered, top_final) = merged.topo_sort(&top_raw)?;
    Ok(Exchange {
        format: FORMAT.to_owned(),
        version: VERSION,
        slang: merged.worker_banner(),
        files: merged.files,
        diags: merged.diags,
        constructs: merged.constructs,
        types: merged.types,
        modules: ordered,
        top: top_final,
    })
}

/// Elaborates a mixed `SystemVerilog`/Verilog + VHDL [`Rtl`] by running `sc-slang-worker` and
/// `sc-ghdl-worker` iteratively across cross-language boundaries and joining their exchanges.
///
/// Returns `(primary_bundle, Elaborated)` where `primary_bundle` is the bundle of the first
/// worker run.
///
/// # Errors
/// Returns diagnostics from `RTL0431`-`RTL0435`, worker failures, or exchange/elaboration errors.
pub fn elaborate(
    env: &WorkerEnv<'_>,
    rtl: &Rtl,
    top: &[String],
    params: &[(String, String)],
    slang_opts: &SlangOptions,
    vhdl_opts: &VhdlOptions,
) -> Result<(Vec<u8>, Elaborated), Vec<Diagnostic>> {
    let sv_defs = sv_module_names(rtl);
    let vhdl_defs = vhdl_entity_names(rtl);
    check_source_conflicts(&sv_defs, &vhdl_defs)?;

    let (mut sv_queue, mut vhdl_queue) = partition_tops(top, &sv_defs, &vhdl_defs)?;
    let mut sv_done: BTreeSet<String> = BTreeSet::new();
    let mut vhdl_done: BTreeSet<String> = BTreeSet::new();
    let mut fragments: Vec<Fragment> = Vec::new();
    let mut all_diags: Vec<Diagnostic> = Vec::new();
    let mut primary_bundle: Option<Vec<u8>> = None;

    for round in 0..MAX_MIXED_ROUNDS {
        if sv_queue.is_empty() && vhdl_queue.is_empty() {
            break;
        }
        let sv_batch: Vec<String> = sv_queue
            .drain(..)
            .filter(|n| sv_done.insert(n.clone()))
            .collect();
        let vhdl_batch: Vec<String> = vhdl_queue
            .drain(..)
            .filter(|n| vhdl_done.insert(n.to_ascii_lowercase()))
            .collect();

        if !sv_batch.is_empty() {
            let p = if round == 0 { params } else { &[] };
            let bundle = slang::request(rtl, &sv_batch, p, slang_opts);
            if primary_bundle.is_none() {
                primary_bundle = Some(bundle.clone());
            }
            let elab = slang::elaborate_bundle(env, bundle)?;
            discover_cross_targets(
                &elab.exchange,
                &vhdl_defs,
                &vhdl_done,
                &mut vhdl_queue,
                true,
            );
            extend_once(&mut all_diags, elab.diags);
            fragments.push(Fragment {
                lang: Lang::Sv,
                exchange: elab.exchange,
            });
        }

        for vtop in vhdl_batch {
            let p = if round == 0 { params } else { &[] };
            let bundle = ghdl::request(rtl, &[vtop], p, vhdl_opts);
            if primary_bundle.is_none() {
                primary_bundle = Some(bundle.clone());
            }
            let elab = ghdl::elaborate_bundle(env, bundle)?;
            discover_cross_targets(&elab.exchange, &sv_defs, &sv_done, &mut sv_queue, false);
            extend_once(&mut all_diags, elab.diags);
            fragments.push(Fragment {
                lang: Lang::Vhdl,
                exchange: elab.exchange,
            });
        }
    }

    let exchange = join(&fragments, top)?;
    Ok((
        primary_bundle.unwrap_or_default(),
        Elaborated {
            exchange,
            diags: all_diags,
        },
    ))
}

/// Appends `diags` to `all`, except a note of the file sandbox (`RTL0436`) that `all` holds
/// already: each worker run under seccomp gives one, and one per worker says it.
fn extend_once(all: &mut Vec<Diagnostic>, diags: Vec<Diagnostic>) {
    for d in diags {
        if d.code() == crate::codes::SECCOMP_SANDBOX && all.contains(&d) {
            continue;
        }
        all.push(d);
    }
}

/// Checks that no module/entity name is declared in both `SystemVerilog` and VHDL sources.
fn check_source_conflicts(
    sv_defs: &BTreeMap<String, String>,
    vhdl_defs: &BTreeSet<String>,
) -> Result<(), Vec<Diagnostic>> {
    let mut errs = Vec::new();
    for (low, sv_name) in sv_defs {
        if vhdl_defs.contains(low) {
            errs.push(Diagnostic::new(
                MIXED_DUPLICATE_MODULE,
                format!(
                    "module `{sv_name}` is defined in both SystemVerilog/Verilog and VHDL sources"
                ),
            ));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// Assigns each requested top name to the SV or VHDL initial elaboration queue.
fn partition_tops(
    tops: &[String],
    sv_defs: &BTreeMap<String, String>,
    vhdl_defs: &BTreeSet<String>,
) -> Result<(Vec<String>, Vec<String>), Vec<Diagnostic>> {
    let mut sv_q = Vec::new();
    let mut vhdl_q = Vec::new();
    let mut errs = Vec::new();
    for t in tops {
        let low = t.to_ascii_lowercase();
        if let Some(exact) = sv_defs.get(&low) {
            if exact == t {
                sv_q.push(t.clone());
            } else {
                errs.push(Diagnostic::new(
                    MIXED_NO_TOP,
                    format!(
                        "top module `{t}` was not found in SystemVerilog/Verilog or VHDL sources"
                    ),
                ));
            }
        } else if vhdl_defs.contains(&low) {
            vhdl_q.push(low);
        } else {
            errs.push(Diagnostic::new(
                MIXED_NO_TOP,
                format!("top module `{t}` was not found in SystemVerilog/Verilog or VHDL sources"),
            ));
        }
    }
    if errs.is_empty() {
        Ok((sv_q, vhdl_q))
    } else {
        Err(errs)
    }
}

/// Enqueues unresolved `library_cell` references that match definitions in the other language.
fn discover_cross_targets<C>(
    ex: &Exchange,
    other_defs: &C,
    done: &BTreeSet<String>,
    queue: &mut Vec<String>,
    target_is_vhdl: bool,
) where
    C: DefLookup,
{
    for m in &ex.modules {
        for inst in &m.insts {
            let Some(cell) = &inst.library_cell else {
                continue;
            };
            let Some(canonical) = other_defs.resolve(cell) else {
                continue;
            };
            let key = if target_is_vhdl {
                canonical.to_ascii_lowercase()
            } else {
                canonical.clone()
            };
            if !done.contains(&key) && !queue.contains(&canonical) {
                queue.push(canonical);
            }
        }
    }
}

/// Lookup abstraction for `BTreeSet<String>` (VHDL lowercase) and `BTreeMap<String, String>` (SV).
trait DefLookup {
    fn resolve(&self, name: &str) -> Option<String>;
}

impl DefLookup for BTreeSet<String> {
    fn resolve(&self, name: &str) -> Option<String> {
        let low = name.to_ascii_lowercase();
        self.contains(&low).then_some(low)
    }
}

impl DefLookup for BTreeMap<String, String> {
    fn resolve(&self, name: &str) -> Option<String> {
        let low = name.to_ascii_lowercase();
        self.get(&low).cloned()
    }
}

/// Flat merged tables before final topological module sorting.
struct MergedTables {
    banners: Vec<String>,
    files: Vec<crate::exchange::model::SrcFile>,
    diags: Vec<crate::exchange::model::SlangDiag>,
    constructs: Vec<crate::exchange::model::ConstructUse>,
    types: Vec<Type>,
    modules: Vec<(Lang, Module)>,
    /// Exact `(def_name)` -> raw module index (first definition per language).
    by_exact: BTreeMap<String, usize>,
    /// Lowercase `def_name` -> raw module index (for case-insensitive VHDL matching).
    by_lower: BTreeMap<String, usize>,
}

/// Same-language deduplication key: `(lang, def_name, params)`.
type DedupKey = (Lang, String, Vec<(String, String)>);

impl MergedTables {
    fn collect(fragments: &[Fragment]) -> Result<Self, Vec<Diagnostic>> {
        let mut out = Self {
            banners: Vec::new(),
            files: Vec::new(),
            diags: Vec::new(),
            constructs: Vec::new(),
            types: Vec::new(),
            modules: Vec::new(),
            by_exact: BTreeMap::new(),
            by_lower: BTreeMap::new(),
        };
        let mut errs = Vec::new();
        let mut same_lang_dedup: BTreeMap<DedupKey, usize> = BTreeMap::new();

        for frag in fragments {
            if !frag.exchange.slang.is_empty() && !out.banners.contains(&frag.exchange.slang) {
                out.banners.push(frag.exchange.slang.clone());
            }
            let file_off = to_u32(out.files.len());
            let type_off = to_u32(out.types.len());
            let construct_off = to_u32(out.constructs.len());

            out.files.extend(frag.exchange.files.iter().cloned());
            for mut d in frag.exchange.diags.iter().cloned() {
                if let Some(s) = &mut d.span {
                    s.file += file_off;
                }
                out.diags.push(d);
            }
            for mut c in frag.exchange.constructs.iter().cloned() {
                c.span.file += file_off;
                out.constructs.push(c);
            }
            for t in &frag.exchange.types {
                out.types.push(remap_type(t, type_off));
            }

            let mut local_to_raw: Vec<usize> = Vec::with_capacity(frag.exchange.modules.len());
            for m in &frag.exchange.modules {
                let mut rm = remap_module(m, file_off, type_off, construct_off);
                for inst in &mut rm.insts {
                    if let Some(old_idx) = inst.module
                        && let Some(&mapped) = local_to_raw.get(old_idx as usize)
                    {
                        inst.module = Some(to_u32(mapped));
                    }
                }
                let pkey: Vec<(String, String)> = rm
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), p.value.clone()))
                    .collect();
                let key = (frag.lang, rm.def.clone(), pkey);
                if let Some(&existing) = same_lang_dedup.get(&key) {
                    local_to_raw.push(existing);
                    continue;
                }
                let low = rm.def.to_ascii_lowercase();
                if let Some(&other_idx) = out.by_lower.get(&low)
                    && out.modules[other_idx].0 != frag.lang
                {
                    errs.push(
                        Diagnostic::new(
                            MIXED_DUPLICATE_MODULE,
                            format!(
                                "module `{}` is defined in both SystemVerilog/Verilog and VHDL",
                                rm.def
                            ),
                        )
                        .at(span_loc(&out.files, &rm.span)),
                    );
                }
                let raw_idx = out.modules.len();
                out.by_exact.entry(rm.def.clone()).or_insert(raw_idx);
                out.by_lower.entry(low).or_insert(raw_idx);
                same_lang_dedup.insert(key, raw_idx);
                out.modules.push((frag.lang, rm));
                local_to_raw.push(raw_idx);
            }
        }
        if errs.is_empty() { Ok(out) } else { Err(errs) }
    }

    fn worker_banner(&self) -> String {
        self.banners.join(" + ")
    }

    fn lookup_module(&self, name: &str, parent_lang: Lang) -> Option<usize> {
        if let Some(&idx) = self.by_exact.get(name) {
            return Some(idx);
        }
        let low = name.to_ascii_lowercase();
        let idx = *self.by_lower.get(&low)?;
        let target_lang = self.modules[idx].0;
        if parent_lang == Lang::Vhdl || target_lang == Lang::Vhdl {
            Some(idx)
        } else {
            None
        }
    }

    fn link_cross_language(&mut self) -> Result<(), Vec<Diagnostic>> {
        let mut errs = Vec::new();
        for m_idx in 0..self.modules.len() {
            let parent_lang = self.modules[m_idx].0;
            let inst_count = self.modules[m_idx].1.insts.len();
            for i_idx in 0..inst_count {
                let cell = match &self.modules[m_idx].1.insts[i_idx] {
                    Inst {
                        module: None,
                        library_cell: Some(c),
                        ..
                    } => c.clone(),
                    _ => continue,
                };
                let Some(target_idx) = self.lookup_module(&cell, parent_lang) else {
                    continue;
                };
                let target_lang = self.modules[target_idx].0;
                if target_lang == parent_lang {
                    continue;
                }
                match self.bind_instance(m_idx, i_idx, target_idx) {
                    Ok(reordered) => {
                        let inst = &mut self.modules[m_idx].1.insts[i_idx];
                        inst.module = Some(to_u32(target_idx));
                        inst.library_cell = None;
                        inst.conn_names.clear();
                        inst.conns = reordered;
                    }
                    Err(mut ds) => errs.append(&mut ds),
                }
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }

    fn bind_instance(
        &self,
        parent_idx: usize,
        inst_idx: usize,
        target_idx: usize,
    ) -> Result<Vec<Option<u32>>, Vec<Diagnostic>> {
        let parent = &self.modules[parent_idx].1;
        let target = &self.modules[target_idx].1;
        let inst = &parent.insts[inst_idx];
        let loc = span_loc(&self.files, &inst.span);

        let mut errs = Vec::new();
        let mut reordered = vec![None; target.ports.len()];
        for (pin_name, &conn_expr) in inst.conn_names.iter().zip(&inst.conns) {
            let port_pos = target
                .ports
                .iter()
                .position(|p| p.name == *pin_name)
                .or_else(|| {
                    target
                        .ports
                        .iter()
                        .position(|p| p.name.eq_ignore_ascii_case(pin_name))
                });
            let Some(p_idx) = port_pos else {
                errs.push(
                    Diagnostic::new(
                        MIXED_PORT_UNKNOWN,
                        format!(
                            "instance `{}` of `{}` connects unknown port `{pin_name}`",
                            inst.name, target.def
                        ),
                    )
                    .at(loc.clone()),
                );
                continue;
            };
            if let Some(expr_id) = conn_expr {
                let actual_ty = expr_type(&parent.exprs[expr_id as usize]);
                let formal_var = target.ports[p_idx].var as usize;
                let formal_ty = target.vars[formal_var].ty;
                if !types_compatible(&self.types, actual_ty, formal_ty) {
                    errs.push(
                        Diagnostic::new(
                            MIXED_PORT_SHAPE,
                            format!(
                                "instance `{}` port `{pin_name}` of `{}` has incompatible shape: \
                                 caller passes {} but callee declares {}",
                                inst.name,
                                target.def,
                                describe_type(&self.types, actual_ty),
                                describe_type(&self.types, formal_ty),
                            ),
                        )
                        .at(loc.clone()),
                    );
                    continue;
                }
            }
            reordered[p_idx] = conn_expr;
        }
        if errs.is_empty() {
            Ok(reordered)
        } else {
            Err(errs)
        }
    }

    fn resolve_tops(&self, tops: &[String]) -> Result<Vec<usize>, Vec<Diagnostic>> {
        let mut out = Vec::with_capacity(tops.len());
        let mut errs = Vec::new();
        for t in tops {
            let found = self.by_exact.get(t).copied().or_else(|| {
                let low = t.to_ascii_lowercase();
                self.by_lower
                    .get(&low)
                    .copied()
                    .filter(|&i| self.modules[i].0 == Lang::Vhdl)
            });
            match found {
                Some(idx) => out.push(idx),
                None => errs.push(Diagnostic::new(
                    MIXED_NO_TOP,
                    format!("top module `{t}` was not found in the elaborated exchanges"),
                )),
            }
        }
        if errs.is_empty() { Ok(out) } else { Err(errs) }
    }

    fn topo_sort(&self, roots: &[usize]) -> Result<(Vec<Module>, Vec<u32>), Vec<Diagnostic>> {
        let n = self.modules.len();
        let mut state = vec![0u8; n]; // 0 = unvisited, 1 = visiting, 2 = done
        let mut order: Vec<usize> = Vec::new();
        let mut raw_to_new: Vec<Option<u32>> = vec![None; n];
        let mut errs = Vec::new();

        for &r in roots {
            self.dfs(r, &mut state, &mut order, &mut errs);
        }
        if !errs.is_empty() {
            return Err(errs);
        }

        let mut ordered = Vec::with_capacity(order.len());
        for (new_idx, &raw_idx) in order.iter().enumerate() {
            raw_to_new[raw_idx] = Some(to_u32(new_idx));
            let mut m = self.modules[raw_idx].1.clone();
            for inst in &mut m.insts {
                if let Some(old) = inst.module
                    && let Some(mapped) = raw_to_new.get(old as usize).copied().flatten()
                {
                    inst.module = Some(mapped);
                }
            }
            ordered.push(m);
        }
        let top_final: Vec<u32> = roots.iter().filter_map(|&r| raw_to_new[r]).collect();
        Ok((ordered, top_final))
    }

    fn dfs(&self, u: usize, state: &mut [u8], order: &mut Vec<usize>, errs: &mut Vec<Diagnostic>) {
        if state[u] == 2 {
            return;
        }
        state[u] = 1;
        for inst in &self.modules[u].1.insts {
            let Some(v_u32) = inst.module else {
                continue;
            };
            let v = v_u32 as usize;
            if state[v] == 1 {
                errs.push(
                    Diagnostic::new(
                        MIXED_CYCLE,
                        format!(
                            "cross-language instantiation cycle involving `{}` and `{}`",
                            self.modules[u].1.def, self.modules[v].1.def
                        ),
                    )
                    .at(span_loc(&self.files, &inst.span)),
                );
                return;
            }
            if state[v] == 0 {
                self.dfs(v, state, order, errs);
            }
        }
        state[u] = 2;
        order.push(u);
    }
}

/// Checks whether two exchange types have compatible shape and bit width across a language boundary.
fn types_compatible(types: &[Type], a: u32, b: u32) -> bool {
    match (types.get(a as usize), types.get(b as usize)) {
        (Some(Type::Bits { width: wa, .. }), Some(Type::Bits { width: wb, .. })) => wa == wb,
        (
            Some(Type::Array {
                elem: ea,
                left: la,
                right: ra,
            }),
            Some(Type::Array {
                elem: eb,
                left: lb,
                right: rb,
            }),
        ) => {
            let len_a = (i64::from(*la) - i64::from(*ra)).unsigned_abs() + 1;
            let len_b = (i64::from(*lb) - i64::from(*rb)).unsigned_abs() + 1;
            len_a == len_b && types_compatible(types, *ea, *eb)
        }
        (Some(Type::Struct { fields: fa }), Some(Type::Struct { fields: fb })) => {
            fa.len() == fb.len()
                && fa
                    .iter()
                    .zip(fb)
                    .all(|(x, y)| types_compatible(types, x.ty, y.ty))
        }
        _ => false,
    }
}

fn describe_type(types: &[Type], id: u32) -> String {
    match types.get(id as usize) {
        Some(Type::Bits { width, .. }) => format!("{width}-bit vector"),
        Some(Type::Array { left, right, .. }) => {
            let len = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
            format!("unpacked array of length {len}")
        }
        Some(Type::Struct { fields }) => format!("unpacked struct with {} field(s)", fields.len()),
        None => "unknown type".to_owned(),
    }
}

fn span_loc(files: &[crate::exchange::model::SrcFile], span: &Span) -> Location {
    let file = files
        .get(span.file as usize)
        .map(|f| f.path.clone())
        .unwrap_or_default();
    Location::Span {
        file,
        start: span.start.into(),
        end: span.end.into(),
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn remap_type(t: &Type, type_off: u32) -> Type {
    match t {
        Type::Bits { .. } => t.clone(),
        Type::Array { elem, left, right } => Type::Array {
            elem: elem + type_off,
            left: *left,
            right: *right,
        },
        Type::Struct { fields } => Type::Struct {
            fields: fields
                .iter()
                .map(|f| {
                    let mut nf = f.clone();
                    nf.ty += type_off;
                    nf
                })
                .collect(),
        },
    }
}

fn remap_module(m: &Module, file_off: u32, type_off: u32, construct_off: u32) -> Module {
    let mut out = m.clone();
    out.span.file += file_off;
    for v in &mut out.vars {
        v.ty += type_off;
        v.span.file += file_off;
    }
    for e in &mut out.exprs {
        remap_expr(e, file_off, type_off, construct_off);
    }
    for s in &mut out.stmts {
        remap_stmt(s, file_off, construct_off);
    }
    for a in &mut out.assigns {
        a.span.file += file_off;
    }
    for p in &mut out.procs {
        p.span.file += file_off;
    }
    for inst in &mut out.insts {
        inst.span.file += file_off;
    }
    for sub in &mut out.subs {
        sub.span.file += file_off;
    }
    out
}

fn expr_type(e: &Expr) -> u32 {
    match e {
        Expr::Const { ty, .. }
        | Expr::Ref { ty, .. }
        | Expr::Unary { ty, .. }
        | Expr::Binary { ty, .. }
        | Expr::Cond { ty, .. }
        | Expr::Inside { ty, .. }
        | Expr::Concat { ty, .. }
        | Expr::Repl { ty, .. }
        | Expr::Reorder { ty, .. }
        | Expr::Conv { ty, .. }
        | Expr::Index { ty, .. }
        | Expr::Range { ty, .. }
        | Expr::Part { ty, .. }
        | Expr::Member { ty, .. }
        | Expr::Field { ty, .. }
        | Expr::Call { ty, .. }
        | Expr::Sys { ty, .. }
        | Expr::Pattern { ty, .. }
        | Expr::Assign { ty, .. }
        | Expr::Unsupported { ty, .. } => *ty,
    }
}

fn remap_expr(e: &mut Expr, file_off: u32, type_off: u32, construct_off: u32) {
    match e {
        Expr::Const { ty, span, .. }
        | Expr::Ref { ty, span, .. }
        | Expr::Unary { ty, span, .. }
        | Expr::Binary { ty, span, .. }
        | Expr::Cond { ty, span, .. }
        | Expr::Inside { ty, span, .. }
        | Expr::Concat { ty, span, .. }
        | Expr::Repl { ty, span, .. }
        | Expr::Reorder { ty, span, .. }
        | Expr::Conv { ty, span, .. }
        | Expr::Index { ty, span, .. }
        | Expr::Range { ty, span, .. }
        | Expr::Part { ty, span, .. }
        | Expr::Member { ty, span, .. }
        | Expr::Field { ty, span, .. }
        | Expr::Call { ty, span, .. }
        | Expr::Sys { ty, span, .. }
        | Expr::Pattern { ty, span, .. }
        | Expr::Assign { ty, span, .. } => {
            *ty += type_off;
            span.file += file_off;
        }
        Expr::Unsupported { use_, ty, span } => {
            *use_ += construct_off;
            *ty += type_off;
            span.file += file_off;
        }
    }
}

fn remap_stmt(s: &mut Stmt, file_off: u32, construct_off: u32) {
    match s {
        Stmt::Empty { span }
        | Stmt::Block { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Local { span, .. }
        | Stmt::If { span, .. }
        | Stmt::Case { span, .. }
        | Stmt::For { span, .. }
        | Stmt::Repeat { span, .. }
        | Stmt::While { span, .. }
        | Stmt::DoWhile { span, .. }
        | Stmt::Foreach { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Return { span, .. } => {
            span.file += file_off;
        }
        Stmt::Unsupported { use_, span } => {
            *use_ += construct_off;
            span.file += file_off;
        }
    }
}

/// Scans `SystemVerilog`/Verilog sources for top-level `module` / `macromodule` names.
/// Returns `lowercase -> exact_name`.
fn sv_module_names(rtl: &Rtl) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (kind, _, text) in rtl.files() {
        if kind != FileKind::Source {
            continue;
        }
        let tokens = sv_tokens(text);
        let mut i = 0;
        while i < tokens.len() {
            if matches!(tokens[i].as_str(), "module" | "macromodule") {
                let mut j = i + 1;
                if j < tokens.len() && matches!(tokens[j].as_str(), "automatic" | "static") {
                    j += 1;
                }
                if j < tokens.len() && is_ident(&tokens[j]) {
                    let name = tokens[j].clone();
                    out.entry(name.to_ascii_lowercase()).or_insert(name);
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

/// Scans VHDL sources for `entity <name> is` declarations (returned in lowercase).
fn vhdl_entity_names(rtl: &Rtl) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (_, _, text) in rtl.vhdl_sources() {
        let tokens = vhdl_tokens(text);
        let mut i = 0;
        while i + 2 < tokens.len() {
            if tokens[i].eq_ignore_ascii_case("entity")
                && is_ident(&tokens[i + 1])
                && tokens[i + 2].eq_ignore_ascii_case("is")
            {
                // Skip `end entity <name>;` by checking the previous token is not `end`.
                let prev_is_end = i > 0 && tokens[i - 1].eq_ignore_ascii_case("end");
                if !prev_is_end {
                    out.insert(tokens[i + 1].to_ascii_lowercase());
                }
                i += 3;
                continue;
            }
            i += 1;
        }
    }
    out
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Lightweight tokenizer for `SystemVerilog` skipping `//`, `/* */` comments and `"..."` strings.
fn sv_tokens(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else if b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            i = (i + 1).min(b.len());
        } else if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$') {
                i += 1;
            }
            out.push(text[start..i].to_owned());
        } else {
            if !b[i].is_ascii_whitespace() {
                out.push((b[i] as char).to_string());
            }
            i += 1;
        }
    }
    out
}

/// Lightweight tokenizer for VHDL skipping `--` comments and `"..."` strings.
fn vhdl_tokens(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == b'-' && b[i + 1] == b'-' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'"' {
            i += 1;
            while i < b.len() {
                if b[i] == b'"' {
                    i += 1;
                    if i < b.len() && b[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
        } else if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(text[start..i].to_owned());
        } else {
            if !b[i].is_ascii_whitespace() {
                out.push((b[i] as char).to_string());
            }
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(who: &str) -> Diagnostic {
        Diagnostic::new(
            crate::codes::SECCOMP_SANDBOX,
            format!(
                "the {who} worker denied itself file access with seccomp, because Landlock is \
                 unavailable"
            ),
        )
    }

    #[test]
    fn the_seccomp_note_of_a_worker_is_kept_once_over_its_runs() {
        let other = Diagnostic::new(crate::codes::MIXED_NO_TOP, "x".to_owned());
        let mut all = Vec::new();
        extend_once(&mut all, vec![note("slang"), other.clone()]);
        extend_once(&mut all, vec![note("slang"), other.clone()]);
        extend_once(&mut all, vec![note("GHDL")]);
        extend_once(&mut all, vec![note("GHDL")]);
        // Every other diagnostic stays, also when it repeats.
        assert_eq!(all, vec![note("slang"), other.clone(), other, note("GHDL")]);
    }
}
