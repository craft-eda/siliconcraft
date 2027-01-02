//! The reader core of `sc-upf`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    clippy::return_self_not_must_use,
    clippy::similar_names,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod core;
mod domain;
mod find;
mod inventory;
mod split;
mod state;
mod supply;
// Task 6a
mod cell;
mod strategy;
// Task 6b
mod attr;
mod power_model;
mod query;
mod resolve;
mod switch;
mod write;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use craft_api::diag::{Diagnostic, Severity};
use craft_core::hier_name::{Form, HierPath};
use craft_format::ReadResult;
use sc_upf::model::Direction;
use sc_upf::{
    DesignView, FileError, Files, LibAttr, Model, Name, ObjectKind, ReadOpts, ScopeId, SupplyPin,
    read,
};

/// One scope of the test design.
pub struct Sc {
    path: HierPath,
    name: String,
    module: String,
    instances: Vec<Name>,
    modules: Vec<Name>,
    ports: Vec<Name>,
    dirs: Vec<Option<Direction>>,
    nets: Vec<Name>,
    processes: Vec<Name>,
    children: Vec<ScopeId>,
    attrs: BTreeMap<Name, Vec<(String, String)>>,
}

/// A design of scopes and leaf cell instances, written out.
pub struct View {
    top: String,
    scopes: Vec<Sc>,
    pins: BTreeMap<Name, Vec<SupplyPin>>,
    lib: BTreeMap<Name, Vec<LibAttr>>,
}

impl View {
    /// `scopes` are `(path, module)` of the instances that are scopes, `leaves` are
    /// `(scope path, name)` of leaf cell instances. The top scope is `top`.
    #[must_use]
    pub fn new(top: &str, scopes: &[(&str, &str)], leaves: &[(&str, &str)]) -> View {
        let mk = |path: HierPath, module: &str| Sc {
            name: path
                .split_leaf()
                .map_or(String::new(), |(_, l)| l.to_owned()),
            path,
            module: module.to_owned(),
            instances: Vec::new(),
            modules: Vec::new(),
            ports: Vec::new(),
            dirs: Vec::new(),
            nets: Vec::new(),
            processes: Vec::new(),
            children: Vec::new(),
            attrs: BTreeMap::new(),
        };
        let mut all: Vec<Sc> = vec![mk(HierPath::root(), top)];
        for (p, m) in scopes {
            all.push(mk(HierPath::parse(Form::Flat, p).unwrap(), m));
        }
        let mut view = View {
            top: top.to_owned(),
            scopes: all,
            pins: BTreeMap::new(),
            lib: BTreeMap::new(),
        };
        for i in 1..view.scopes.len() {
            let (parent, leaf) = view.scopes[i].path.split_leaf().unwrap();
            let leaf = leaf.to_owned();
            let module = view.scopes[i].module.clone();
            let pi = view.scopes.iter().position(|s| s.path == parent).unwrap();
            view.scopes[pi].instances.push(leaf.as_str().into());
            view.scopes[pi].modules.push(module.as_str().into());
            view.scopes[pi]
                .children
                .push(ScopeId(u32::try_from(i).unwrap()));
        }
        for (p, n) in leaves {
            view = view.leaf(p, n, "CELL");
        }
        view.sorted()
    }

    #[must_use]
    pub fn flat() -> View {
        View::new("top", &[], &[])
    }

    fn at(&mut self, scope: &str) -> &mut Sc {
        let path = HierPath::parse(Form::Flat, scope).unwrap();
        self.scopes.iter_mut().find(|s| s.path == path).unwrap()
    }

    fn sorted(mut self) -> View {
        let names: Vec<String> = self.scopes.iter().map(|s| s.name.clone()).collect();
        for s in &mut self.scopes {
            let mut z: Vec<(Name, Name)> = s.instances.drain(..).zip(s.modules.drain(..)).collect();
            z.sort();
            for (n, m) in z {
                s.instances.push(n);
                s.modules.push(m);
            }
            let mut p: Vec<(Name, Option<Direction>)> =
                s.ports.drain(..).zip(s.dirs.drain(..)).collect();
            p.sort();
            for (n, d) in p {
                s.ports.push(n);
                s.dirs.push(d);
            }
            s.nets.sort();
            s.processes.sort();
            s.children
                .sort_by(|a, b| names[a.0 as usize].cmp(&names[b.0 as usize]));
        }
        self
    }

    /// A leaf cell instance `name` of library cell `cell` in `scope`.
    #[must_use]
    pub fn leaf(mut self, scope: &str, name: &str, cell: &str) -> View {
        let s = self.at(scope);
        s.instances.push(name.into());
        s.modules.push(cell.into());
        self.sorted()
    }

    #[must_use]
    pub fn port(mut self, scope: &str, name: &str, d: Option<Direction>) -> View {
        let s = self.at(scope);
        s.ports.push(name.into());
        s.dirs.push(d);
        self.sorted()
    }

    #[must_use]
    pub fn net(mut self, scope: &str, name: &str) -> View {
        self.at(scope).nets.push(name.into());
        self.sorted()
    }

    #[must_use]
    pub fn process(mut self, scope: &str, name: &str) -> View {
        self.at(scope).processes.push(name.into());
        self.sorted()
    }

    /// An attribute of the instance `name` of `scope`.
    #[must_use]
    pub fn attr(mut self, scope: &str, name: &str, k: &str, v: &str) -> View {
        self.at(scope)
            .attrs
            .entry(name.into())
            .or_default()
            .push((k.to_owned(), v.to_owned()));
        self
    }

    /// An attribute the library of `cell` implies: on `port` (and its select) or on the cell.
    pub fn lib_attr(
        mut self,
        cell: &str,
        port: Option<&str>,
        part: Option<&str>,
        name: &str,
        value: &str,
    ) -> View {
        self.lib.entry(cell.into()).or_default().push(LibAttr {
            port: port.map(Into::into),
            part: part.map(str::to_owned),
            name: name.to_owned(),
            value: value.to_owned(),
        });
        self
    }

    /// The supply pins of the library cell `cell`.
    #[must_use]
    pub fn pins(mut self, cell: &str, pins: &[&str]) -> View {
        self.pins.insert(
            cell.into(),
            pins.iter()
                .map(|p| SupplyPin {
                    name: (*p).into(),
                    pg_type: "primary_power".into(),
                })
                .collect(),
        );
        self
    }
}

impl DesignView for View {
    fn top_module(&self) -> &str {
        &self.top
    }
    fn scope_count(&self) -> usize {
        self.scopes.len()
    }
    fn scope_name(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].name
    }
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        self.scopes
            .iter()
            .position(|s| s.path == *path)
            .map(|i| ScopeId(u32::try_from(i).unwrap()))
    }
    fn module_of(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].module
    }
    fn children(&self, s: ScopeId) -> &[ScopeId] {
        &self.scopes[s.0 as usize].children
    }
    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name] {
        let s = &self.scopes[s.0 as usize];
        match kind {
            ObjectKind::Instance => &s.instances,
            ObjectKind::Port => &s.ports,
            ObjectKind::Net => &s.nets,
            ObjectKind::Process => &s.processes,
        }
    }
    fn instance_modules(&self, s: ScopeId) -> &[Name] {
        &self.scopes[s.0 as usize].modules
    }
    fn port_directions(&self, s: ScopeId) -> &[Option<Direction>] {
        &self.scopes[s.0 as usize].dirs
    }
    fn supply_pins(&self, cell: &Name) -> &[SupplyPin] {
        self.pins.get(cell).map_or(&[], Vec::as_slice)
    }
    fn cell_attributes(&self, cell: &Name) -> &[LibAttr] {
        self.lib.get(cell).map_or(&[], Vec::as_slice)
    }
    fn attributes(&self, s: ScopeId, obj: &Name) -> &[(String, String)] {
        self.scopes[s.0 as usize]
            .attrs
            .get(obj)
            .map_or(&[], Vec::as_slice)
    }
}

/// Files in memory under `/upf/`, with the rule of a resolver: relative to the loading file,
/// and only below the allowed folder.
pub struct Fs {
    files: BTreeMap<String, String>,
    opened: Arc<Mutex<Vec<String>>>,
}

fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    format!("/{}", out.join("/"))
}

impl Fs {
    /// A resolver over `files` and the list of what it opened.
    #[must_use]
    pub fn new(files: &[(&str, &str)]) -> (Fs, Arc<Mutex<Vec<String>>>) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let map = files
            .iter()
            .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
            .collect();
        (
            Fs {
                files: map,
                opened: opened.clone(),
            },
            opened,
        )
    }
}

impl Files for Fs {
    fn open(&mut self, from: Option<&Path>, name: &str) -> Result<(PathBuf, Arc<str>), FileError> {
        let path = match from {
            Some(f) => normalize(&format!("{}/{name}", f.parent().unwrap().display())),
            None => normalize(name),
        };
        if !path.starts_with("/upf/") {
            return Err(FileError::Refused(format!("`{path}` is not below /upf")));
        }
        match self.files.get(&path) {
            Some(t) => {
                self.opened.lock().unwrap().push(path.clone());
                Ok((PathBuf::from(path), Arc::from(t.as_str())))
            }
            None => Err(FileError::NotFound(format!("no file `{path}`"))),
        }
    }
}

/// The outcome of a read and the files that were opened.
pub struct Run {
    pub result: ReadResult<Model>,
    pub opened: Vec<String>,
}

/// Reads `/upf/main.upf` with the text `main` and the other `files` (paths under `/upf/`).
#[must_use]
pub fn run_in(main: &str, files: &[(&str, &str)], view: View) -> Run {
    run_many(&["/upf/main.upf"], main, files, view)
}

pub fn run_many(order: &[&str], main: &str, files: &[(&str, &str)], view: View) -> Run {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    map.insert("/upf/main.upf".to_owned(), main.to_owned());
    for (p, t) in files {
        map.insert((*p).to_owned(), (*t).to_owned());
    }
    let opened = Arc::new(Mutex::new(Vec::new()));
    let fs = Fs {
        files: map,
        opened: opened.clone(),
    };
    let paths: Vec<PathBuf> = order.iter().map(PathBuf::from).collect();
    let view = Arc::new(view);
    let result = read(&paths, Box::new(fs), view.clone(), &ReadOpts::default());
    if let Ok((model, _)) = &result {
        write::check_round_trip(model, &view);
    }
    let opened = opened.lock().unwrap().clone();
    Run { result, opened }
}

/// Reads `text` as the only file, on a design with only a top module.
#[must_use]
pub fn run(text: &str) -> Run {
    run_in(text, &[], View::flat())
}

#[must_use]
pub fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

impl Run {
    /// The diagnostics of a failed read.
    pub fn errs(&self) -> &[Diagnostic] {
        match &self.result {
            Ok((_, d)) => panic!("the read succeeded, an error is expected: {d:#?}"),
            Err(d) => {
                assert!(d.iter().any(|d| d.severity() == Severity::Error), "{d:#?}");
                d
            }
        }
    }

    /// The model and the notes of a read that succeeded.
    pub fn ok(&self) -> (&Model, &[Diagnostic]) {
        match &self.result {
            Ok((m, d)) => (m, d),
            Err(d) => panic!("the read failed: {d:#?}"),
        }
    }
}
