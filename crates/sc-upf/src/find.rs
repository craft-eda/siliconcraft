//! The lookup of the reader and `find_objects` (6.31).
//!
//! Phase 1 of 8.3 changes what later commands see: the objects a file creates are visible at
//! once. [`Overlay`] is that: the objects the file made so far ([`Made`]), then the design
//! ([`DesignView`]). `find_objects` runs against [`Index`], one sorted table per scope built
//! once (on the first `find_objects` of a read, in parallel per scope, merged by scope number so
//! the result does not depend on the thread count). A call never walks the design: it bisects the
//! literal prefix of its pattern in the sorted names of a scope, and a transitive search visits
//! the scopes below its start, which is the work the answer asks for.
//!
//! Memory: 12 bytes per object of the design, no copy of a name. The names stay in the view.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use craft_core::hier_name::{Form, HierPath};
use rayon::prelude::*;
use regex::{Regex, RegexBuilder};

use crate::model::Direction;
use crate::view::{DesignView, Name, ObjectKind, ScopeId};

/// No child scope.
const NONE: u32 = u32::MAX;
/// The most parts a pattern may have.
pub(crate) const MAX_PARTS: usize = 64;
/// The deepest nesting of `{` in a glob.
const MAX_BRACE_DEPTH: usize = 32;
/// The most compiled size of a pattern.
const REGEX_LIMIT: usize = 1 << 20;

// ---- what the file made --------------------------------------------------------------------

/// The logic and supply ports and the logic nets the file made in one scope.
#[derive(Default)]
pub(crate) struct MadeScope {
    /// Logic ports with their direction (the default made explicit).
    pub ports: BTreeMap<String, Direction>,
    pub nets: BTreeSet<String>,
    pub supply_ports: BTreeMap<String, Direction>,
}

/// What the file made, by the flat path of the scope.
#[derive(Default)]
pub(crate) struct Made {
    scopes: BTreeMap<String, MadeScope>,
    /// The scopes (by id) that `set_design_attributes` made a hard or soft macro (6.41), so
    /// the leaf test of `find_objects` sees them (8.3.2 a 2, 4).
    pub macros: BTreeSet<u32>,
    /// As `macros`, for the soft macro mark; the two marks are kept apart (6.41).
    pub soft_macros: BTreeSet<u32>,
    /// The models that `set_design_attributes -models` made hard or soft macros: every
    /// instance of them is one (6.41).
    pub macro_models: BTreeSet<String>,
    /// As `macro_models`, for the soft macro mark.
    pub soft_macro_models: BTreeSet<String>,
}

impl Made {
    pub fn scope_mut(&mut self, scope: &HierPath) -> &mut MadeScope {
        self.scopes.entry(scope.as_flat().to_owned()).or_default()
    }

    fn scope(&self, flat: &str) -> Option<&MadeScope> {
        self.scopes.get(flat)
    }

    fn is_empty(&self) -> bool {
        self.scopes.is_empty()
            && self.macros.is_empty()
            && self.macro_models.is_empty()
            && self.soft_macros.is_empty()
            && self.soft_macro_models.is_empty()
    }
}

/// The objects the file made, then the design.
pub(crate) struct Overlay<'a> {
    pub view: &'a dyn DesignView,
    pub made: &'a Made,
}

impl Overlay<'_> {
    /// Whether `path` names an instance of the design (the top instance for the root).
    pub fn instance_exists(&self, path: &HierPath) -> bool {
        let Some((parent, leaf)) = path.split_leaf() else {
            return true;
        };
        // A scope is an instance, also when its name has several segments.
        if self.view.scope(path).is_some() {
            return true;
        }
        self.view.scope(&parent).is_some_and(|s| {
            self.view
                .objects(s, ObjectKind::Instance)
                .binary_search_by(|n| n.as_ref().cmp(leaf))
                .is_ok()
        })
    }

    /// The direction of the logic port `name` of the scope `scope`: the file's first, then the
    /// design's. `None` if there is no such port; `Some(None)` if the design does not say.
    #[allow(
        clippy::option_option,
        reason = "`None` is no match, `Some(None)` a match without a value"
    )]
    pub fn port(&self, scope: &HierPath, name: &str) -> Option<Option<Direction>> {
        if let Some(d) = self
            .made
            .scope(scope.as_flat())
            .and_then(|m| m.ports.get(name))
        {
            return Some(Some(*d));
        }
        let s = self.view.scope(scope)?;
        let i = self
            .view
            .objects(s, ObjectKind::Port)
            .binary_search_by(|n| n.as_ref().cmp(name))
            .ok()?;
        Some(self.view.port_directions(s).get(i).copied().flatten())
    }

    /// Whether the logic net `name` is in the scope: made by the file or of the design.
    pub fn net(&self, scope: &HierPath, name: &str) -> bool {
        if self
            .made
            .scope(scope.as_flat())
            .is_some_and(|m| m.nets.contains(name))
        {
            return true;
        }
        self.view.scope(scope).is_some_and(|s| {
            self.view
                .objects(s, ObjectKind::Net)
                .binary_search_by(|n| n.as_ref().cmp(name))
                .is_ok()
        })
    }
}

// ---- the index -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Instance,
    Port,
    Net,
    Process,
}

const KINDS: [Kind; 4] = [Kind::Instance, Kind::Port, Kind::Net, Kind::Process];

fn object_kind(k: Kind) -> ObjectKind {
    match k {
        Kind::Instance => ObjectKind::Instance,
        Kind::Port => ObjectKind::Port,
        Kind::Net => ObjectKind::Net,
        Kind::Process => ObjectKind::Process,
    }
}

/// One object of a scope: its kind, its place in the sorted list of that kind in the view, and
/// the child scope if it is an instance that is a scope.
#[derive(Clone, Copy)]
struct Entry {
    kind: Kind,
    i: u32,
    child: u32,
}

/// One sorted table per scope: all objects of the scope merged by name (and kind).
pub(crate) struct Index {
    scopes: Vec<Vec<Entry>>,
}

fn idx(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

fn build_scope(view: &dyn DesignView, s: ScopeId) -> Vec<Entry> {
    let lists: Vec<&[Name]> = KINDS
        .iter()
        .map(|k| view.objects(s, object_kind(*k)))
        .collect();
    let mut pos = [0usize; 4];
    let mut out = Vec::with_capacity(lists.iter().map(|l| l.len()).sum());
    let children = view.children(s);
    let mut cj = 0;
    loop {
        let mut best: Option<usize> = None;
        for k in 0..4 {
            if pos[k] < lists[k].len() {
                best = match best {
                    Some(b) if lists[b][pos[b]] <= lists[k][pos[k]] => Some(b),
                    _ => Some(k),
                };
            }
        }
        let Some(k) = best else { break };
        let name: &str = &lists[k][pos[k]];
        let mut child = NONE;
        if KINDS[k] == Kind::Instance {
            while cj < children.len() && view.scope_name(children[cj]) < name {
                cj += 1;
            }
            if cj < children.len() && view.scope_name(children[cj]) == name {
                child = children[cj].0;
                cj += 1;
            }
        }
        out.push(Entry {
            kind: KINDS[k],
            i: idx(pos[k]),
            child,
        });
        pos[k] += 1;
    }
    out
}

impl Index {
    /// Builds the table of every scope, in parallel per scope; `threads` of 0 is the global
    /// pool. The table of a scope depends on that scope only, and the tables are collected in
    /// scope order, so the result is the same at any thread count. Peak memory is the index
    /// plus, per thread, the lists of one scope.
    pub fn build(view: &dyn DesignView, threads: usize) -> Index {
        let n = view.scope_count();
        let run = || -> Vec<Vec<Entry>> {
            (0..n)
                .into_par_iter()
                .map(|i| build_scope(view, ScopeId(idx(i))))
                .collect()
        };
        let scopes = if threads == 0 {
            run()
        } else {
            match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
                Ok(pool) => pool.install(run),
                Err(_) => run(),
            }
        };
        Index { scopes }
    }
}

/// The path of the instance `name` of the scope `at`; the name may have several segments.
fn child_path(at: &HierPath, name: &str) -> Option<HierPath> {
    let below = HierPath::parse(Form::Flat, name).ok()?;
    (!below.is_root()).then(|| at.concat(&below))
}

/// The instances of the design by module (or library cell), each list sorted by path. It is built
/// once, in parallel over the subtrees of the scopes and collected in path order, so the result is
/// the same at any thread count; its size is the number of instances. A lookup of the instances
/// of a model below a scope is then two binary searches and the answer.
pub(crate) fn instances_by_model(
    view: &dyn DesignView,
    threads: usize,
) -> BTreeMap<Name, Vec<HierPath>> {
    fn walk(view: &dyn DesignView, s: ScopeId, at: &HierPath) -> Vec<(Name, HierPath)> {
        let mut out: Vec<(Name, HierPath)> = Vec::new();
        for (n, m) in view
            .objects(s, ObjectKind::Instance)
            .iter()
            .zip(view.instance_modules(s))
        {
            if let Some(p) = child_path(at, n) {
                out.push((m.clone(), p));
            }
        }
        let below: Vec<Vec<(Name, HierPath)>> = view
            .children(s)
            .par_iter()
            .map(|&c| {
                let Some(p) = child_path(at, view.scope_name(c)) else {
                    return Vec::new();
                };
                walk(view, c, &p)
            })
            .collect();
        for b in below {
            out.extend(b);
        }
        out
    }
    let run = || {
        let root = HierPath::root();
        let mut all = match view.scope(&root) {
            Some(s) => walk(view, s, &root),
            None => Vec::new(),
        };
        #[allow(
            clippy::disallowed_methods,
            reason = "the elements are totally ordered, so the sorted list is the same at any thread count"
        )]
        all.par_sort_unstable();
        all
    };
    let all = if threads == 0 {
        run()
    } else {
        match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
            Ok(pool) => pool.install(run),
            Err(_) => run(),
        }
    };
    let mut out: BTreeMap<Name, Vec<HierPath>> = BTreeMap::new();
    for (m, p) in all {
        out.entry(m).or_default().push(p);
    }
    out
}

// ---- patterns ------------------------------------------------------------------------------

/// How the pattern is read.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Mode {
    Glob,
    Regexp,
    Exact,
}

/// One part of a pattern (between `/`).
#[derive(Clone)]
pub(crate) struct Part {
    re: Option<Regex>,
    /// The literal start of the name, or the whole name if there is no expression.
    prefix: String,
}

impl Part {
    pub(crate) fn is_match(&self, name: &str) -> bool {
        match &self.re {
            Some(re) => re.is_match(name),
            None => name == self.prefix,
        }
    }
}

struct Translate<'a> {
    chars: &'a [char],
    pos: usize,
    prefix: String,
    open: bool,
    meta: bool,
}

impl Translate<'_> {
    fn literal(&mut self, c: char, out: &mut String) {
        out.push_str(&regex::escape(&c.to_string()));
        if self.open {
            self.prefix.push(c);
        }
    }

    fn meta(&mut self) {
        self.open = false;
        self.meta = true;
    }

    fn run(&mut self, depth: usize, out: &mut String) -> Result<(), String> {
        if depth > MAX_BRACE_DEPTH {
            return Err(format!("`{{` is nested more than {MAX_BRACE_DEPTH} deep"));
        }
        while let Some(&c) = self.chars.get(self.pos) {
            match c {
                '\\' => {
                    self.pos += 1;
                    let n = self.chars.get(self.pos).copied().unwrap_or('\\');
                    self.literal(n, out);
                    self.pos += 1;
                }
                '*' => {
                    self.meta();
                    out.push_str(".*");
                    self.pos += 1;
                }
                '?' => {
                    self.meta();
                    out.push('.');
                    self.pos += 1;
                }
                '[' => {
                    self.meta();
                    self.pos += 1;
                    out.push('[');
                    let start = self.pos;
                    loop {
                        match self.chars.get(self.pos).copied() {
                            None => return Err("a `[` is not closed".to_owned()),
                            Some(']') if self.pos > start => {
                                self.pos += 1;
                                break;
                            }
                            Some(']') => return Err("a `[]` class is empty".to_owned()),
                            Some('\\') => {
                                self.pos += 1;
                                let n = self.chars.get(self.pos).copied().unwrap_or('\\');
                                out.push_str(&regex::escape(&n.to_string()));
                                self.pos += 1;
                            }
                            Some(ch) => {
                                if matches!(ch, '^' | '[' | '&' | '~') {
                                    out.push('\\');
                                }
                                out.push(ch);
                                self.pos += 1;
                            }
                        }
                    }
                    out.push(']');
                }
                '{' => {
                    self.meta();
                    self.pos += 1;
                    out.push_str("(?:");
                    loop {
                        self.run(depth + 1, out)?;
                        match self.chars.get(self.pos) {
                            Some(',') => {
                                out.push('|');
                                self.pos += 1;
                            }
                            Some('}') => {
                                self.pos += 1;
                                break;
                            }
                            _ => return Err("a `{` is not closed".to_owned()),
                        }
                    }
                    out.push(')');
                }
                ',' | '}' if depth > 0 => return Ok(()),
                other => {
                    self.literal(other, out);
                    self.pos += 1;
                }
            }
        }
        Ok(())
    }
}

fn build_re(src: &str, ic: bool) -> Result<Regex, String> {
    RegexBuilder::new(src)
        .case_insensitive(ic)
        .size_limit(REGEX_LIMIT)
        .build()
        .map_err(|e| e.to_string().lines().last().unwrap_or("").trim().to_owned())
}

/// The parts of a glob split at the `/` that is not escaped or inside `[]` or `{}`.
fn split_glob(pattern: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let (mut esc, mut brack, mut brace) = (false, false, 0usize);
    for c in pattern.chars() {
        if esc {
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if brack {
            brack = c != ']';
        } else if c == '[' {
            brack = true;
        } else if c == '{' {
            brace += 1;
        } else if c == '}' {
            brace = brace.saturating_sub(1);
        } else if craft_core::hier_name::is_sep(c) && brace == 0 {
            parts.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
}

/// The most patterns a read keeps compiled.
const MAX_CACHED: usize = 256;

/// The compiled patterns of a read, by text, mode and case: a loop that searches with one
/// pattern compiles it once.
#[derive(Default)]
pub(crate) struct Patterns {
    map: BTreeMap<(String, Mode, bool), Vec<Part>>,
}

impl Patterns {
    /// The parts of `pattern`, compiled on its first use.
    ///
    /// # Errors
    /// The reason the pattern is not valid.
    pub fn get(&mut self, pattern: &str, mode: Mode, ic: bool) -> Result<Vec<Part>, String> {
        let key = (pattern.to_owned(), mode, ic);
        if let Some(p) = self.map.get(&key) {
            return Ok(p.clone());
        }
        let parts = compile(pattern, mode, ic)?;
        if self.map.len() >= MAX_CACHED {
            self.map.clear();
        }
        self.map.insert(key, parts.clone());
        Ok(parts)
    }
}

/// Compiles `pattern` into its parts.
///
/// # Errors
/// The reason the pattern is not valid.
pub(crate) fn compile(pattern: &str, mode: Mode, ic: bool) -> Result<Vec<Part>, String> {
    if mode == Mode::Regexp {
        if craft_core::hier_name::has_sep(pattern) {
            return Err(
                "a `/` in a regular expression: the hierarchy separator is for glob patterns only (6.31.2)"
                    .to_owned(),
            );
        }
        return Ok(vec![Part {
            re: Some(build_re(pattern, ic)?),
            prefix: String::new(),
        }]);
    }
    let texts: Vec<String> = if mode == Mode::Exact {
        let parts: Vec<String> = craft_core::hier_name::split(pattern)
            .map(str::to_owned)
            .collect();
        // `str::split` gives one empty part for an empty pattern.
        if parts.is_empty() {
            vec![String::new()]
        } else {
            parts
        }
    } else {
        split_glob(pattern)
    };
    if texts.len() > MAX_PARTS {
        return Err(format!("the pattern has more than {MAX_PARTS} parts"));
    }
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        if t.is_empty() {
            return Err("the pattern has an empty part".to_owned());
        }
        if mode == Mode::Exact {
            let re = ic
                .then(|| build_re(&format!("^{}$", regex::escape(&t)), true))
                .transpose()?;
            out.push(Part {
                prefix: if ic { String::new() } else { t },
                re,
            });
            continue;
        }
        let chars: Vec<char> = t.chars().collect();
        let mut tr = Translate {
            chars: &chars,
            pos: 0,
            prefix: String::new(),
            open: true,
            meta: false,
        };
        let mut src = String::from("(?s)^(?:");
        tr.run(0, &mut src)?;
        src.push_str(")$");
        if tr.meta || ic {
            let prefix = if ic { String::new() } else { tr.prefix };
            out.push(Part {
                re: Some(build_re(&src, ic)?),
                prefix,
            });
        } else {
            out.push(Part {
                re: None,
                prefix: tr.prefix,
            });
        }
    }
    Ok(out)
}

// ---- the search ----------------------------------------------------------------------------

/// The object types of `-object_type`, as a set.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Types(pub u8);

impl Types {
    pub const MODEL: u8 = 1;
    pub const INST: u8 = 2;
    pub const PORT: u8 = 4;
    pub const SUPPLY: u8 = 8;
    pub const NET: u8 = 16;
    pub const PROCESS: u8 = 32;
    /// What a search without `-object_type` returns (6.31).
    pub const DEFAULT: Types = Types(Self::INST | Self::PORT | Self::NET | Self::PROCESS);

    fn has(self, t: u8) -> bool {
        self.0 & t != 0
    }
}

/// The `-non_leaf` and `-leaf_only` options.
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::enum_variant_names,
    reason = "the names are the options of the command"
)]
pub(crate) enum Leaf {
    Any,
    NonLeaf,
    LeafOnly,
}

/// A search.
pub(crate) struct Query {
    /// The scope the search starts in, from the top of the design.
    pub start: HierPath,
    /// The name of the start relative to the current scope, flat; empty for the current scope.
    pub start_rel: String,
    pub parts: Vec<Part>,
    pub types: Types,
    pub direction: Option<Direction>,
    pub transitive: bool,
    pub leaf: Leaf,
    pub traverse_macros: bool,
}

/// The index with the overlay: what a search runs against.
pub(crate) struct Search<'a> {
    pub overlay: Overlay<'a>,
    pub index: &'a Index,
    /// The entries of the index that were looked at, for the measure test.
    pub examined: Cell<u64>,
}

struct Frame {
    s: ScopeId,
    abs: usize,
    rel: usize,
    next: usize,
}

fn push_name(buf: &mut String, name: &str) {
    craft_core::hier_name::push_join(buf);
    buf.push_str(name);
}

struct Run<'a, 'q> {
    sr: &'a Search<'a>,
    q: &'q Query,
    out: Vec<String>,
}

impl Search<'_> {
    fn name(&self, s: ScopeId, e: Entry) -> &str {
        &self.overlay.view.objects(s, object_kind(e.kind))[e.i as usize]
    }

    fn is_macro(&self, s: ScopeId, e: Entry) -> bool {
        e.child != NONE
            && (self.overlay.made.macros.contains(&e.child)
                || self.overlay.made.soft_macros.contains(&e.child)
                || (e.kind == Kind::Instance
                    && self
                        .overlay
                        .view
                        .instance_modules(s)
                        .get(e.i as usize)
                        .is_some_and(|m| {
                            self.overlay.made.macro_models.contains(m.as_ref())
                                || self.overlay.made.soft_macro_models.contains(m.as_ref())
                        }))
                || self
                    .overlay
                    .view
                    .attributes(s, &Name::from(self.name(s, e)))
                    .iter()
                    .any(|(k, v)| {
                        (k == "UPF_is_soft_macro" || k == "UPF_is_hard_macro")
                            && v.eq_ignore_ascii_case("true")
                    }))
    }

    /// The names the search finds, relative to the current scope, in the order of a walk of the
    /// scopes (sorted children first to last) and by name inside a scope.
    ///
    /// # Panics
    /// Never.
    pub fn run(&self, q: &Query) -> Vec<String> {
        let Some(s0) = self.overlay.view.scope(&q.start) else {
            return Vec::new();
        };
        let mut run = Run {
            sr: self,
            q,
            out: Vec::new(),
        };
        let mut abs = q.start.as_flat().to_owned();
        let mut rel = q.start_rel.clone();
        run.anchor(s0, &abs, &rel);
        if !q.transitive {
            return run.out;
        }
        let mut stack = vec![Frame {
            s: s0,
            abs: abs.len(),
            rel: rel.len(),
            next: 0,
        }];
        while let Some(f) = stack.last_mut() {
            let entries = &self.index.scopes[f.s.0 as usize];
            let mut found = None;
            while f.next < entries.len() {
                let e = entries[f.next];
                f.next += 1;
                if e.kind == Kind::Instance
                    && e.child != NONE
                    && (q.traverse_macros || !self.is_macro(f.s, e))
                {
                    found = Some(e);
                    break;
                }
            }
            let Some(e) = found else {
                stack.pop();
                continue;
            };
            abs.truncate(f.abs);
            rel.truncate(f.rel);
            let name = self.name(f.s, e);
            push_name(&mut abs, name);
            push_name(&mut rel, name);
            let frame = Frame {
                s: ScopeId(e.child),
                abs: abs.len(),
                rel: rel.len(),
                next: 0,
            };
            run.anchor(frame.s, &abs, &rel);
            stack.push(frame);
        }
        run.out
    }
}

impl Run<'_, '_> {
    /// Matches the pattern with its first part in scope `s`.
    fn anchor(&mut self, s: ScopeId, abs: &str, rel: &str) {
        self.walk(s, 0, abs, rel);
        // A transitive search finds the supply ports of leaf instances by the last part alone.
        if self.q.transitive
            && self.q.parts.len() == 1
            && self.wants_pins()
            && self.q.leaf != Leaf::NonLeaf
        {
            let sr = self.sr;
            let entries = &sr.index.scopes[s.0 as usize];
            let mut found = Vec::new();
            for e in entries {
                if e.kind == Kind::Instance && e.child == NONE {
                    let inst = sr.name(s, *e);
                    let rel_inst = join(rel, inst);
                    self.pins(s, *e, &rel_inst, 0, &mut found);
                }
            }
            self.out.extend(found);
        }
    }

    fn wants_pins(&self) -> bool {
        self.q.types.has(Types::SUPPLY) && self.q.direction.is_none()
    }

    /// The supply pins of the leaf instance `e` that match part `j`, as `inst/pin`.
    fn pins(&self, s: ScopeId, e: Entry, inst_rel: &str, j: usize, out: &mut Vec<String>) {
        let view = self.sr.overlay.view;
        let Some(module) = view.instance_modules(s).get(e.i as usize) else {
            return;
        };
        for p in view.supply_pins(module) {
            if self.q.parts[j].is_match(&p.name) {
                out.push(join(inst_rel, &p.name));
            }
        }
    }

    fn range<'e>(&self, s: ScopeId, entries: &'e [Entry], part: &Part) -> &'e [Entry] {
        if part.prefix.is_empty() {
            return entries;
        }
        let sr = self.sr;
        let lo = entries.partition_point(|e| sr.name(s, *e) < part.prefix.as_str());
        let n = entries[lo..].partition_point(|e| sr.name(s, *e).starts_with(&part.prefix));
        &entries[lo..lo + n]
    }

    /// Whether the search returns the entry `e` of `s` that the last part of the pattern
    /// matched.
    fn takes(&self, s: ScopeId, e: Entry) -> bool {
        let sr = self.sr;
        let q = self.q;
        match e.kind {
            Kind::Instance => {
                let leaf = e.child == NONE || sr.is_macro(s, e);
                q.types.has(Types::INST) && leaf_ok(q.leaf, leaf)
            }
            Kind::Port => {
                let view = sr.overlay.view;
                let dir = view.port_directions(s).get(e.i as usize).copied().flatten();
                q.types.has(Types::PORT)
                    && q.leaf != Leaf::LeafOnly
                    && q.direction.is_none_or(|d| dir == Some(d))
            }
            Kind::Net => q.types.has(Types::NET),
            Kind::Process => q.types.has(Types::PROCESS),
        }
    }

    /// Matches the parts of the pattern from `j` in the scope `s`. A name takes one part that
    /// matches all of it; the name of a child scope with several segments also takes one part
    /// per segment.
    fn walk(&mut self, s: ScopeId, j: usize, abs: &str, rel: &str) {
        let sr = self.sr;
        let q = self.q;
        let parts = &q.parts[j..];
        let part = &parts[0];
        let entries = &sr.index.scopes[s.0 as usize];
        let range = self.range(s, entries, part);
        sr.examined.set(sr.examined.get() + range.len() as u64);
        let mut names: Vec<String> = Vec::new();
        // The instances to search below, with the number of parts their names took.
        let mut below: Vec<(Entry, usize)> = Vec::new();
        for e in range {
            let name = sr.name(s, *e);
            let whole = part.is_match(name).then_some(1);
            let split = (e.child != NONE).then(|| by_segment(parts, name)).flatten();
            for used in whole.into_iter().chain(split) {
                if used == parts.len() {
                    if self.takes(s, *e) {
                        names.push(name.to_owned());
                    }
                } else if e.kind == Kind::Instance {
                    below.push((*e, used));
                }
            }
        }
        if parts.len() == 1 {
            let view = sr.overlay.view;
            if q.types.has(Types::MODEL) && q.parts.len() == 1 {
                let mods = view.instance_modules(s);
                for e in entries {
                    if e.kind == Kind::Instance
                        && mods.get(e.i as usize).is_some_and(|m| part.is_match(m))
                    {
                        let leaf = e.child == NONE || sr.is_macro(s, *e);
                        if leaf_ok(q.leaf, leaf) {
                            names.push(sr.name(s, *e).to_owned());
                        }
                    }
                }
                sr.examined.set(sr.examined.get() + entries.len() as u64);
            }
            if !sr.overlay.made.is_empty()
                && let Some(m) = sr.overlay.made.scope(abs)
            {
                self.made(m, part, &mut names);
            }
        }
        names.sort_unstable();
        names.dedup();
        for n in names {
            self.out.push(join(rel, &n));
        }
        for (e, used) in below {
            let name = sr.name(s, e);
            if e.child != NONE {
                if q.traverse_macros || !sr.is_macro(s, e) {
                    let abs2 = join(abs, name);
                    let rel2 = join(rel, name);
                    self.walk(ScopeId(e.child), j + used, &abs2, &rel2);
                }
            } else if used + 1 == parts.len() && self.wants_pins() && q.leaf != Leaf::NonLeaf {
                let mut pins = Vec::new();
                self.pins(s, e, &join(rel, name), j + used, &mut pins);
                self.out.extend(pins);
            }
        }
    }

    fn made(&self, m: &MadeScope, part: &Part, names: &mut Vec<String>) {
        let q = self.q;
        let from = part.prefix.clone();
        let hit = |n: &String| part.is_match(n);
        let ranged = |n: &String| part.prefix.is_empty() || n.starts_with(&part.prefix);
        if q.types.has(Types::PORT) && q.leaf != Leaf::LeafOnly {
            for (n, d) in m.ports.range(from.clone()..) {
                if !ranged(n) {
                    break;
                }
                if hit(n) && q.direction.is_none_or(|x| x == *d) {
                    names.push(n.clone());
                }
            }
        }
        if q.types.has(Types::NET) {
            for n in m.nets.range(from.clone()..) {
                if !ranged(n) {
                    break;
                }
                if hit(n) {
                    names.push(n.clone());
                }
            }
        }
        if q.types.has(Types::SUPPLY) && q.leaf != Leaf::LeafOnly {
            for (n, d) in m.supply_ports.range(from..) {
                if !ranged(n) {
                    break;
                }
                if hit(n) && q.direction.is_none_or(|x| x == *d) {
                    names.push(n.clone());
                }
            }
        }
    }
}

/// The number of parts that `name` takes when each of its segments is matched by one part;
/// `None` for a name of one segment.
fn by_segment(parts: &[Part], name: &str) -> Option<usize> {
    if !craft_core::hier_name::has_sep(name) {
        return None;
    }
    let mut used = 0;
    for segment in craft_core::hier_name::split(name) {
        if !parts.get(used)?.is_match(segment) {
            return None;
        }
        used += 1;
    }
    Some(used)
}

fn leaf_ok(want: Leaf, leaf: bool) -> bool {
    match want {
        Leaf::Any => true,
        Leaf::NonLeaf => !leaf,
        Leaf::LeafOnly => leaf,
    }
}

fn join(base: &str, name: &str) -> String {
    craft_core::hier_name::object(base, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &str, mode: Mode, ic: bool, hay: &[&str]) -> Vec<String> {
        let parts = compile(p, mode, ic).unwrap_or_default();
        let part = &parts[0];
        hay.iter()
            .filter(|h| part.is_match(h))
            .map(|h| (*h).to_owned())
            .collect()
    }

    #[test]
    fn glob_follows_6_31_2() {
        let hay = ["a", "bc0", "bc4", "e12", "d4f", "g[0]", "x/y"];
        assert_eq!(names("a", Mode::Glob, false, &hay), ["a"]);
        assert_eq!(names("bc[0-3]", Mode::Glob, false, &hay), ["bc0"]);
        assert_eq!(names("e*", Mode::Glob, false, &hay), ["e12"]);
        assert_eq!(names("d?f", Mode::Glob, false, &hay), ["d4f"]);
        assert_eq!(names("g\\[0\\]", Mode::Glob, false, &hay), ["g[0]"]);
        assert_eq!(names("{a,e*}", Mode::Glob, false, &hay), ["a", "e12"]);
        assert_eq!(names("A", Mode::Glob, true, &hay), ["a"]);
    }

    #[test]
    fn deep_braces_are_an_error_and_not_a_stack_overflow() {
        let p = "{".repeat(300_000);
        assert!(compile(&p, Mode::Glob, false).is_err());
    }

    #[test]
    fn a_slash_splits_the_parts_and_a_bad_pattern_is_an_error() {
        assert_eq!(compile("a/b*/c", Mode::Glob, false).map(|p| p.len()), Ok(3));
        assert!(compile("a[", Mode::Glob, false).is_err());
        assert!(compile("{a", Mode::Glob, false).is_err());
        assert!(compile("a//b", Mode::Glob, false).is_err());
        assert!(compile("a/b", Mode::Regexp, false).is_err());
    }
}
