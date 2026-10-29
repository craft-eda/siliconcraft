//! Flat adjacency and ancestry for one bounded request.

use super::{append, charge, exhausted, instance_live, module_live, string_limit, vector};
use crate::view::{ViewBudget, ViewReservation};
use sc_core::id::ModuleId;
use sc_db::{Design, MasterRef};
use sc_kernel::Job;
use sc_view::{ObjectId, error::ViewError, limits::Limits, response::PathUnavailable};
use std::mem::size_of;

#[derive(Clone, Copy, Default)]
struct Module {
    head: Option<u32>,
    parent: Option<u32>,
    reached: bool,
    ambiguous: bool,
}
pub(in crate::view) struct Paths {
    modules: Vec<Module>,
    next: Vec<Option<u32>>,
    queue: Vec<u32>,
    pub(super) text: String,
    top: Option<u32>,
    _credit: ViewReservation,
}
impl Paths {
    pub(in crate::view) fn new(
        d: &Design,
        page: usize,
        limits: &Limits,
        budget: &ViewBudget,
        job: &Job,
    ) -> Result<Self, ViewError> {
        let modules = d.modules.len() as usize;
        let insts = d.insts.len() as usize;
        let bytes = modules
            .checked_mul(size_of::<Module>() + size_of::<u32>())
            .and_then(|n| {
                insts
                    .checked_mul(size_of::<Option<u32>>())
                    .and_then(|m| n.checked_add(m))
            })
            .and_then(|n| {
                page.checked_mul(size_of::<ObjectId>())
                    .and_then(|m| n.checked_add(m))
            })
            .and_then(|n| n.checked_add(string_limit(limits)))
            .ok_or_else(|| exhausted("hierarchy scratch size overflow"))?;
        let credit = budget.reserve(bytes)?;
        let mut result = Self {
            modules: vector(modules)?,
            next: vector(insts)?,
            queue: vector(modules)?,
            text: String::new(),
            top: d.top.filter(|m| module_live(d, m.raw())).map(ModuleId::raw),
            _credit: credit,
        };
        result
            .text
            .try_reserve_exact(string_limit(limits))
            .map_err(|_| exhausted("cannot allocate path scratch"))?;
        for _ in 0..modules {
            charge(job)?;
            result.modules.push(Module::default());
        }
        for inst in 0..d.insts.len() {
            charge(job)?;
            result.next.push(None);
            if !instance_live(d, inst) {
                continue;
            }
            if let MasterRef::Module(child) = *d.insts.master.get(inst)
                && module_live(d, child.raw())
            {
                let owner = d.insts.parent.get(inst).raw() as usize;
                result.next[inst as usize] = result.modules[owner].head;
                result.modules[owner].head = Some(inst);
            }
        }
        result.reach(d, job)?;
        Ok(result)
    }
    fn reach(&mut self, d: &Design, job: &Job) -> Result<(), ViewError> {
        let Some(top) = self.top else {
            return Ok(());
        };
        self.modules[top as usize].reached = true;
        self.queue.push(top);
        let mut pos = 0;
        while pos < self.queue.len() {
            charge(job)?;
            let mut edge = self.modules[self.queue[pos] as usize].head;
            pos += 1;
            while let Some(inst) = edge {
                charge(job)?;
                edge = self.next[inst as usize];
                let MasterRef::Module(child) = *d.insts.master.get(inst) else {
                    continue;
                };
                let state = &mut self.modules[child.raw() as usize];
                if state.reached {
                    state.ambiguous = true;
                } else {
                    state.reached = true;
                    state.parent = Some(inst);
                    self.queue.push(child.raw());
                }
            }
        }
        self.queue.clear();
        for (raw, state) in self.modules.iter().enumerate() {
            charge(job)?;
            if state.ambiguous {
                self.queue.push(
                    u32::try_from(raw).map_err(|_| exhausted("module row exceeds ID range"))?,
                );
            }
        }
        pos = 0;
        while pos < self.queue.len() {
            charge(job)?;
            let mut edge = self.modules[self.queue[pos] as usize].head;
            pos += 1;
            while let Some(inst) = edge {
                charge(job)?;
                edge = self.next[inst as usize];
                let MasterRef::Module(child) = *d.insts.master.get(inst) else {
                    continue;
                };
                let state = &mut self.modules[child.raw() as usize];
                if !state.ambiguous {
                    state.ambiguous = true;
                    self.queue.push(child.raw());
                }
            }
        }
        Ok(())
    }
    pub(in crate::view) fn status(&self, owner: u32) -> Option<PathUnavailable> {
        if self.top.is_none() {
            return Some(PathUnavailable::NoTop);
        }
        match self.modules.get(owner as usize) {
            Some(state) if state.ambiguous => Some(PathUnavailable::SharedOrCyclic),
            Some(state) if state.reached => None,
            _ => Some(PathUnavailable::Unreachable),
        }
    }
    pub(in crate::view) fn joined_status(
        &self,
        owner: u32,
        job: &Job,
    ) -> Result<Option<PathUnavailable>, ViewError> {
        for state in &self.modules {
            charge(job)?;
            if state.ambiguous {
                return Ok(Some(PathUnavailable::SharedOrCyclic));
            }
        }
        Ok(self.status(owner))
    }
    pub(super) fn path(
        &mut self,
        d: &Design,
        owner: u32,
        local: &str,
        limits: &Limits,
        job: &Job,
    ) -> Result<Option<PathUnavailable>, ViewError> {
        charge(job)?;
        self.text.clear();
        let Some(top) = self.top else {
            return Ok(Some(PathUnavailable::NoTop));
        };
        let state = self.modules[owner as usize];
        if !state.reached {
            return Ok(Some(PathUnavailable::Unreachable));
        }
        if state.ambiguous {
            return Ok(Some(PathUnavailable::SharedOrCyclic));
        }
        self.queue.clear();
        let mut module = owner;
        let mut bytes = local.len();
        while module != top {
            charge(job)?;
            let Some(inst) = self.modules[module as usize].parent else {
                return Ok(Some(PathUnavailable::Unreachable));
            };
            let name: &str = d.names.get(d.insts.name.get(inst).raw());
            bytes = bytes
                .checked_add(name.len())
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| exhausted("hierarchy path size overflow"))?;
            if bytes > string_limit(limits) {
                return Err(exhausted("hierarchy path exceeds string limit"));
            }
            self.queue.push(inst);
            module = d.insts.parent.get(inst).raw();
        }
        if bytes > string_limit(limits) {
            return Err(exhausted("hierarchy path exceeds string limit"));
        }
        for inst in self.queue.iter().rev() {
            charge(job)?;
            append(
                &mut self.text,
                d.names.get(d.insts.name.get(*inst).raw()),
                job,
            )?;
            self.text.push('/');
        }
        append(&mut self.text, local, job)?;
        Ok(None)
    }
}
