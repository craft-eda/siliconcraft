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

mod core;
mod inventory;
mod split;
mod supply;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sc_api::diag::{Diagnostic, Severity};
use sc_core::hier_name::{Form, HierPath};
use sc_format::ReadResult;
use sc_upf::{
    DesignView, FileError, Files, Model, Name, ObjectKind, ReadOpts, ScopeId, SupplyPin, read,
};

/// A design of scopes and leaf cell instances, written out.
pub struct View {
    top: String,
    scopes: Vec<(HierPath, String, Vec<Name>)>,
}

impl View {
    /// `scopes` are `(path, module)` of the instances that are scopes, `leaves` are
    /// `(scope path, name)` of leaf cell instances. The top scope is `top`.
    #[must_use]
    pub fn new(top: &str, scopes: &[(&str, &str)], leaves: &[(&str, &str)]) -> View {
        let mut all: Vec<(HierPath, String, Vec<Name>)> =
            vec![(HierPath::root(), top.to_owned(), Vec::new())];
        for (p, m) in scopes {
            all.push((
                HierPath::parse(Form::Flat, p).unwrap(),
                (*m).to_owned(),
                Vec::new(),
            ));
        }
        let mut instances: Vec<(HierPath, Name)> = Vec::new();
        for (p, _, _) in &all {
            if let Some((parent, leaf)) = p.split_leaf() {
                instances.push((parent, leaf.into()));
            }
        }
        for (p, n) in leaves {
            instances.push((HierPath::parse(Form::Flat, p).unwrap(), (*n).into()));
        }
        for (path, name) in instances {
            let e = all.iter_mut().find(|(p, _, _)| *p == path).unwrap();
            e.2.push(name);
        }
        for e in &mut all {
            e.2.sort();
        }
        View {
            top: top.to_owned(),
            scopes: all,
        }
    }
    #[must_use]

    pub fn flat() -> View {
        View::new("top", &[], &[])
    }
}

impl DesignView for View {
    fn top_module(&self) -> &str {
        &self.top
    }
    fn scope(&self, path: &HierPath) -> Option<ScopeId> {
        self.scopes
            .iter()
            .position(|(p, _, _)| p == path)
            .map(|i| ScopeId(u32::try_from(i).unwrap()))
    }
    fn module_of(&self, s: ScopeId) -> &str {
        &self.scopes[s.0 as usize].1
    }
    fn children(&self, _: ScopeId) -> &[ScopeId] {
        &[]
    }
    fn objects(&self, s: ScopeId, kind: ObjectKind) -> &[Name] {
        if kind == ObjectKind::Instance {
            &self.scopes[s.0 as usize].2
        } else {
            &[]
        }
    }
    fn supply_pins(&self, _: &Name) -> &[SupplyPin] {
        &[]
    }
    fn attributes(&self, _: ScopeId, _: &Name) -> &[(String, String)] {
        &[]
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
#[must_use]

/// Reads `/upf/main.upf` with the text `main` and the other `files` (paths under `/upf/`).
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
    let result = read(&paths, Box::new(fs), Arc::new(view), &ReadOpts::default());
    let opened = opened.lock().unwrap().clone();
    Run { result, opened }
#[must_use]
}

/// Reads `text` as the only file, on a design with only a top module.
#[must_use]
pub fn run(text: &str) -> Run {
    run_in(text, &[], View::flat())
}

pub fn codes(d: &[Diagnostic]) -> Vec<&str> {
    #[must_use]
    d.iter().map(|d| d.code().as_str()).collect()
}

impl Run {
    /// The diagnostics of a failed read.
    pub fn errs(&self) -> &[Diagnostic] {
        match &self.result {
            Ok((_, d)) => panic!("the read succeeded, an error is expected: {d:#?}"),
            Err(d) => {
                assert!(d.iter().any(|d| d.severity() == Severity::Error), "{d:#?}");
    #[must_use]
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
