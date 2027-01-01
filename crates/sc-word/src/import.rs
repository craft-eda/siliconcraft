//! Copying modules from one Word IR into another.
//!
//! [`WordIr::import`] adds modules of another value to this one: the two halves of a design that
//! two readers made are one Word IR after it. The rows of the copies get new IDs at the end of
//! the tables, in the order of the modules and ops of the source; the rows that were there stay.
//! Names and constants go into the pools of this value by their content.
//!
//! An instance calls a module, so the call says for each module that the instances need what
//! stands for it ([`Take`]): a copy, or a module of this value that is there already, such as the
//! real module for a library module that held its place, or a library cell that both halves use.
//! [`WordIr::compacted`] is the same copy into an empty value.
//!
//! The copy is serial: it appends rows to the tables in one order, and each row is a few words.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;

use crate::attach::{Member, MemberOf};
use crate::codes::{WRD0103, WRD0166, WRD0167};
use crate::ids::{NONE, OpId, StrId, ValueId, WModuleId};
use crate::ir::{AttrForm, PORT_VECTOR, WordIr, attr_form};
use crate::op::OpKind;
use crate::rank::ValueRank;
use crate::ty::Ty;

/// What stands for a module of the source in the value that imports it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Take {
    /// A copy of the module.
    Copy,
    /// This module of the importing value: the instances in the copied modules call it, and the
    /// module of the source is not copied. It has the same ports: the names and widths of the
    /// inputs, of the outputs and of the `inout` ports, each in order. Nothing else is compared:
    /// not the name of the module, not whether a one-bit port is declared with a range (`[0:0]`),
    /// and not which inputs an output reads.
    Use(WModuleId),
}

/// A module that cannot be copied under its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameClash {
    /// The name.
    pub name: String,
    /// The module of the source.
    pub module: WModuleId,
    /// The live module of the importing value that has the name, or `None` when an earlier
    /// module of the same import has it.
    pub with: Option<WModuleId>,
}

/// Why an import did nothing.
#[derive(Clone, Debug)]
pub enum ImportError {
    /// The names of these modules are taken: every clash of the call, in the order of the
    /// modules of the source. No module is renamed; the caller decides.
    Names(Vec<NameClash>),
    /// The call does not fit the two values.
    Invalid(Diagnostic),
}

impl From<Diagnostic> for ImportError {
    fn from(d: Diagnostic) -> Self {
        ImportError::Invalid(d)
    }
}

/// One module to copy.
struct Source {
    module: WModuleId,
    /// Its live ops, ascending.
    ops: Vec<OpId>,
    /// The results of these ops.
    values: ValueRank,
}

fn missing(msg: String) -> Diagnostic {
    Diagnostic::new(WRD0103, msg)
}

/// The names and widths of the ports of a module: inputs, outputs, `inout` ports.
fn ports(ir: &WordIr, m: WModuleId) -> [Vec<(&str, u32)>; 3] {
    let of = |kind| {
        ir.port_ops(m, kind)
            .into_iter()
            .map(|o| {
                let width = match kind {
                    OpKind::Input => ir.value_width(ValueId::new(ir.op_results(o).start)),
                    _ => ir.port_width(o),
                };
                (ir.str(StrId::new(ir.op_attr(o)[0])), width)
            })
            .collect()
    };
    let inouts = ir.inout_ports(m).into_iter().map(|p| (p.name, p.width));
    [of(OpKind::Input), of(OpKind::Output), inouts.collect()]
}

impl WordIr {
    /// Adds modules of `from` to this value and gives, for each entry of `modules`, the module
    /// of this value that stands for it. `modules` says what to do with each module
    /// ([`Take`]): it has every module to copy, and the callee of every instance in those. To
    /// take all of `from`, give [`Take::Copy`] for each of `from.modules()`.
    ///
    /// Everything that a module holds is copied: the live ops with their order, operands, types,
    /// attributes (names, constants, flags, marks), anchors and source places, the `inout`
    /// ports and the attach list. Killed ops are left out. An anchor and the name of a register
    /// are unique in their module, so they stay as they are. A region tag names a row of the
    /// region table of a design, which a Word IR does not hold: `region` gives the tag of this
    /// value for each tag of `from`, the same one when both are of one design.
    ///
    /// `from` is a value that passes the verifier, working or golden. The cost is linear in the
    /// copied modules, in the ports of the two modules of each [`Take::Use`] and in the number of
    /// modules of this value; the rest of `from` is not read.
    ///
    /// # Errors
    /// [`ImportError::Names`] when a live module of this value, or another module to copy, has
    /// the name of a module to copy. [`ImportError::Invalid`] with `WRD0003` when this value is
    /// golden, `WRD0103` when a module of `modules` is missing or dead, or when an op or
    /// a wire names something that is not live in its module, `WRD0166` when the callee of an
    /// instance is not in `modules`, and `WRD0167` when a module and the one to use for it have
    /// different ports.
    /// A failing call changes nothing.
    pub fn import(
        &mut self,
        from: &WordIr,
        modules: &BTreeMap<WModuleId, Take>,
        region: impl Fn(DpRegionId) -> DpRegionId,
    ) -> Result<BTreeMap<WModuleId, WModuleId>, ImportError> {
        self.check_editable()?;
        let sources = self.plan_import(from, modules)?;
        let clashes = self.name_clashes(from, &sources);
        if !clashes.is_empty() {
            return Err(ImportError::Names(clashes));
        }
        Ok(self.copy_modules(from, modules, &sources, region))
    }

    /// A copy that holds only the live modules and ops, in the order the text form writes
    /// them, with dense IDs, dense region tags and the port indexes of the live ports. The copy
    /// is a working value whatever the role of `self` is, as the role is not in the text.
    /// `None` when an operand, a callee or a member of a wire is not in the copy: without it the
    /// copy would be another design.
    #[must_use]
    pub fn compacted(&self) -> Option<WordIr> {
        let mut out = WordIr::new();
        let modules = self
            .modules()
            .into_iter()
            .map(|m| (m, Take::Copy))
            .collect();
        let sources = out.plan_import(self, &modules).ok()?;
        // Only the regions of live modules count, as the printer numbers them.
        let mut used: Vec<DpRegionId> = sources
            .iter()
            .flat_map(|s| s.ops.iter().filter_map(|o| self.op_dp_region(*o)))
            .collect();
        used.sort_unstable();
        used.dedup();
        out.copy_modules(self, &modules, &sources, |r| {
            let rank = used.partition_point(|u| *u < r);
            DpRegionId::new(u32::try_from(rank).unwrap_or(NONE))
        });
        Some(out)
    }

    /// Checks everything of an import but the names, and finds the ops of each module to copy.
    fn plan_import(
        &self,
        from: &WordIr,
        modules: &BTreeMap<WModuleId, Take>,
    ) -> Result<Vec<Source>, Diagnostic> {
        let mut sources = Vec::new();
        for (&m, take) in modules {
            if from.check_module(m).is_err() {
                return Err(missing(format!("the source has no live module {m}")));
            }
            match *take {
                Take::Use(to) => {
                    if self.check_module(to).is_err() {
                        return Err(missing(format!(
                            "{to}, which is to stand for module {:?}, does not exist",
                            from.module_name(m)
                        )));
                    }
                    same_ports(from, m, self, to)?;
                }
                Take::Copy => {
                    let ops = from.ops_of(m);
                    let values = ValueRank::of_results(from, &ops);
                    let source = Source {
                        module: m,
                        ops,
                        values,
                    };
                    source.check(from, modules)?;
                    sources.push(source);
                }
            }
        }
        Ok(sources)
    }

    /// The modules of `sources` whose name a live module of this value or an earlier source has.
    fn name_clashes(&self, from: &WordIr, sources: &[Source]) -> Vec<NameClash> {
        // By the text and not by the row: a string pool may have a string twice.
        let wanted: BTreeSet<&str> = sources.iter().map(|s| from.module_name(s.module)).collect();
        let mut taken: BTreeMap<&str, Option<WModuleId>> = BTreeMap::new();
        for m in self.modules() {
            let name = self.module_name(m);
            if wanted.contains(name) {
                taken.entry(name).or_insert(Some(m));
            }
        }
        let mut out = Vec::new();
        for s in sources {
            let name = from.module_name(s.module);
            if let Some(with) = taken.get(name) {
                out.push(NameClash {
                    name: name.to_owned(),
                    module: s.module,
                    with: *with,
                });
            } else {
                taken.insert(name, None);
            }
        }
        out
    }

    /// Adds the copies of `sources`, which [`WordIr::plan_import`] checked.
    fn copy_modules(
        &mut self,
        from: &WordIr,
        modules: &BTreeMap<WModuleId, Take>,
        sources: &[Source],
        region: impl Fn(DpRegionId) -> DpRegionId,
    ) -> BTreeMap<WModuleId, WModuleId> {
        // Every field of the source, so that a new one does not build until the copy has it.
        let WordIr {
            // Read by `push_source_ops`, one row per live op, operand and result.
            args_value: _,
            consts_words: _,
            ops_alive: _,
            ops_args: _,
            ops_attr: _,
            ops_kind: _,
            ops_module: _,
            ops_dp_region: _,
            ops_anchor: _,
            ops_results: _,
            ops_span: _,
            ops_span_file: _,
            strings: _,
            values_op: _,
            values_width: _,
            values_elem: _,
            // Read here, one row per module.
            modules_alive: _,
            modules_library,
            modules_name: _,
            wires,
            // Derived from the columns, and built by the functions that add rows.
            intern: _,
            ports: _,
            mod_ops: _,
            // Not content: this value keeps its own.
            role: _,
            probes: _,
        } = from;
        let crate::attach::Wires {
            inout_module: _,
            inout_name,
            inout_width,
            entry_module: _,
            entry_name: _,
            entry_members: _,
            member_a: _,
            member_b: _,
            member_hi: _,
            by_module,
        } = wires;
        let mut to: BTreeMap<WModuleId, WModuleId> = modules
            .iter()
            .filter_map(|(m, t)| match t {
                Take::Use(u) => Some((*m, *u)),
                Take::Copy => None,
            })
            .collect();
        for s in sources {
            let library = *modules_library.get(s.module.raw());
            let new = self.push_module(from.module_name(s.module), library);
            to.insert(s.module, new);
            for row in &by_module[s.module.index()].inouts {
                let name = from.str(StrId::new(*inout_name.get(*row)));
                self.push_inout(new, name, *inout_width.get(*row));
            }
        }
        for s in sources {
            let first = self.op_count();
            self.push_source_ops(from, s, &to, &region);
            // The ops of the source got consecutive IDs in their order.
            let op = |o: OpId| {
                let k = s.ops.partition_point(|x| *x < o);
                OpId::new(first + u32::try_from(k).unwrap_or(NONE))
            };
            for e in from.attach_entries(s.module) {
                let members: Vec<Member> = e
                    .members
                    .iter()
                    .map(|mem| Member {
                        of: match mem.of {
                            MemberOf::Port { port } => MemberOf::Port { port },
                            MemberOf::Pin { inst, pin } => MemberOf::Pin {
                                inst: op(inst),
                                pin,
                            },
                            MemberOf::Load { inst, pin } => MemberOf::Load {
                                inst: op(inst),
                                pin,
                            },
                            MemberOf::Drive { inst, result } => MemberOf::Drive {
                                inst: op(inst),
                                result,
                            },
                        },
                        lo: mem.lo,
                        hi: mem.hi,
                    })
                    .collect();
                self.push_attach(to[&s.module], e.name, &members);
            }
        }
        to
    }

    /// Adds the ops of `s` to the copy of its module.
    fn push_source_ops(
        &mut self,
        from: &WordIr,
        s: &Source,
        to: &BTreeMap<WModuleId, WModuleId>,
        region: &impl Fn(DpRegionId) -> DpRegionId,
    ) {
        // The new value of each value, before any op is built: an operand may be the result of
        // a later op (a register that its own output feeds).
        let mut new_value = vec![NONE; s.values.len()];
        let mut next = self.value_count();
        for r in s.ops.iter().flat_map(|o| from.op_results(*o)) {
            if let Some(k) = s.values.rank(r) {
                new_value[k as usize] = next;
                next += 1;
            }
        }
        let value = |v: ValueId| {
            let k = s.values.rank(v.raw());
            ValueId::new(k.map_or(NONE, |k| new_value[k as usize]))
        };
        // The next index of an input and of an output.
        let mut next_port = [0u32; 2];
        for &op in &s.ops {
            let kind = from.op_kind(op);
            let [a, b] = from.op_attr(op);
            let attr = match attr_form(kind) {
                AttrForm::Numbers => [a, b],
                AttrForm::Port => {
                    let slot = &mut next_port[usize::from(kind == OpKind::Output)];
                    let index = *slot;
                    *slot += 1;
                    [
                        self.intern(from.str(StrId::new(a))),
                        index | (b & PORT_VECTOR),
                    ]
                }
                AttrForm::Named => [a, self.intern(from.str(StrId::new(b)))],
                AttrForm::Inst => [
                    to[&WModuleId::new(a)].raw(),
                    self.intern(from.str(StrId::new(b))),
                ],
                AttrForm::Pool => self.push_pool(&from.pool_words(op)),
            };
            let args: Vec<ValueId> = from.op_args(op).into_iter().map(value).collect();
            let results: Vec<Ty> = from
                .op_results(op)
                .map(|r| from.value_ty(ValueId::new(r)))
                .collect();
            let new = self.add_op_unchecked(
                to[&s.module],
                kind,
                &args,
                attr,
                &results,
                from.op_dp_region(op).map(region),
                from.op_span(op),
            );
            if let Some(a) = from.op_anchor(op) {
                self.ops_anchor.set(new.raw(), a.words());
            }
        }
    }
}

impl Source {
    /// Every operand, callee and attached instance of the module is in the copy.
    fn check(&self, from: &WordIr, modules: &BTreeMap<WModuleId, Take>) -> Result<(), Diagnostic> {
        let name = from.module_name(self.module);
        for &op in &self.ops {
            if let Some(v) = from
                .op_args(op)
                .into_iter()
                .find(|v| self.values.rank(v.raw()).is_none())
            {
                return Err(missing(format!(
                    "{op} of module {name:?} reads {v}, which no live op of the module makes"
                )));
            }
            if from.op_kind(op) == OpKind::Inst {
                let [callee, inst] = from.op_attr(op);
                if !modules.contains_key(&WModuleId::new(callee)) {
                    let message = format!(
                        "instance {:?} of module {name:?} calls {}, which the import neither copies nor replaces",
                        from.str(StrId::new(inst)),
                        WModuleId::new(callee),
                    );
                    return Err(Diagnostic::new(WRD0166, message));
                }
            }
        }
        for e in from.attach_entries(self.module) {
            for mem in &e.members {
                let (MemberOf::Pin { inst, .. }
                | MemberOf::Load { inst, .. }
                | MemberOf::Drive { inst, .. }) = mem.of
                else {
                    continue;
                };
                if self.ops.binary_search(&inst).is_err() {
                    return Err(missing(format!(
                        "attach entry {:?} of module {name:?} names {inst}, which is no live op of the module",
                        e.name
                    )));
                }
            }
        }
        Ok(())
    }
}

/// `WRD0167` unless module `m` of `from` and module `to` of `ir` have the same ports: an
/// instance of the one is an instance of the other then, operand by operand and result by
/// result.
fn same_ports(from: &WordIr, m: WModuleId, ir: &WordIr, to: WModuleId) -> Result<(), Diagnostic> {
    let (want, have) = (ports(from, m), ports(ir, to));
    for ((kind, want), have) in ["input", "output", "inout"].iter().zip(&want).zip(&have) {
        if want == have {
            continue;
        }
        let show = |p: Option<&(&str, u32)>| {
            p.map_or_else(
                || "none".to_owned(),
                |(name, width)| format!("{name:?} of {width} bits"),
            )
        };
        let k = want
            .iter()
            .zip(have)
            .position(|(a, b)| a != b)
            .unwrap_or(want.len().min(have.len()));
        return Err(Diagnostic::new(
            WRD0167,
            format!(
                "module {:?} cannot stand for module {:?}: {kind} port {k} is {} and not {}",
                ir.module_name(to),
                from.module_name(m),
                show(have.get(k)),
                show(want.get(k)),
            ),
        ));
    }
    Ok(())
}
