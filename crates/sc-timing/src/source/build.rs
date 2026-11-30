//! Borrowed admission for prepared hierarchy and source-numbering storage.
//!
//! Snapshot backing is caller owned. This owner admits only new requested heap
//! layouts during construction, with no timing, lookup, refresh or extraction API.
use std::collections::HashMap;
use std::fmt::{self, Write};
use std::mem::size_of;

use sc_api::diag::{Code, Diagnostic};
use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use sc_db::accounting::{AccountingError, fresh_hash_map_layout, fresh_vec_layout};
use sc_db::hier::{
    HierarchyStorage, PrefixError, join_nets_with_storage, module_prefixes_with_storage,
};
use sc_db::{Design, MasterRef, Snapshot};
use sc_kernel::Job;

use crate::codes::{NO_LIBRARY, NO_TOP, SHARED_MODULE};

const NONE: u32 = u32::MAX;
const CANCELLED: &str = "job cancelled";
const NO_TOP_TEXT: &str = "the design has no top module";

/// A fixed inspection failure, without owned diagnostic text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourcePlanError {
    /// Inspection was cancelled.
    Cancelled,
    /// A count or requested layout exceeded its address range.
    Overflow,
    /// The compiler or target has no audited allocation model.
    UnsupportedLayout,
}
impl From<AccountingError> for SourcePlanError {
    fn from(value: AccountingError) -> Self {
        match value {
            AccountingError::UnsupportedLayout => Self::UnsupportedLayout,
            AccountingError::Overflow => Self::Overflow,
        }
    }
}

/// Failure before constructor storage is admitted.
#[derive(Debug, PartialEq, Eq)]
pub enum SourceAdmissionError<E> {
    /// The job was cancelled before admission.
    Cancelled,
    /// The admission callback refused, unchanged.
    Refused(E),
}

/// A fixed allocation or planned-capacity failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceStorageError {
    /// The named fallible reservation failed.
    Allocation(&'static str),
    /// A requested extent or write exceeded its inspected capacity.
    Capacity(&'static str),
}

/// A borrowed failure whose payload remains under admission.
#[derive(Clone, Copy, Debug)]
pub enum SourceFailureRef<'a> {
    /// The complete ordinary engine diagnostic.
    Diagnostic(&'a Diagnostic),
    /// A fixed storage failure.
    Storage(SourceStorageError),
}

/// Named simultaneous requested heap-layout bounds, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceBuildBounds {
    /// Retained module prefix String headers.
    pub prefix_headers: usize,
    /// Retained prefix text, bounded by module rows times maximum path bytes.
    pub prefix_text: usize,
    /// Six source-index vector backings.
    pub indices: usize,
    /// Nested hierarchy adjacency vector headers.
    pub adjacency_headers: usize,
    /// All nested hierarchy child-index backing.
    pub adjacency_backing: usize,
    /// Child counts used to reserve each adjacency row once.
    pub child_counts: usize,
    /// Depth-first module stack.
    pub stack: usize,
    /// One copied current-prefix backing.
    pub base_copy: usize,
    /// Union parent backing.
    pub parents: usize,
    /// Fresh boundary-port map payload, padding and control storage.
    pub boundary_map: usize,
    /// Source net-class index scratch backing.
    pub class_index: usize,
    /// First shared-module instance and module text, overlapping final text.
    pub shared_text: usize,
    /// Largest complete diagnostic message, with no owned formatting scratch.
    pub error_text: usize,
    /// Sum of all named simultaneous bounds.
    pub peak: usize,
    /// Upper bound for either successful arrays or returned failure text.
    pub retained: usize,
    counts: Counts,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    modules: usize,
    instances: usize,
    nets: usize,
    ports: usize,
    path: usize,
    module_name: usize,
}

/// A fixed-size plan bound to the exact immutable Snapshot it inspected.
///
/// ```compile_fail
/// use sc_timing::source::build::SourceBuildPlan;
/// let job = sc_kernel::Job::default();
/// let mut snap = sc_db::Db::new().snapshot();
/// let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
/// snap.design.top = None;
/// let _ = plan.materialize(&job, |_| Ok::<_, ()>(()));
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::SourceBuildPlan;
/// let job = sc_kernel::Job::default();
/// let snap = sc_db::Db::new().snapshot();
/// let other = sc_db::Db::new().snapshot();
/// let plan = SourceBuildPlan::inspect(&snap, &job).unwrap();
/// let _ = plan.materialize(&other, &job, |_| Ok::<_, ()>(()));
/// ```
pub struct SourceBuildPlan<'a> {
    snapshot: &'a Snapshot,
    bounds: SourceBuildBounds,
}

fn add(a: usize, b: usize) -> Result<usize, SourcePlanError> {
    a.checked_add(b).ok_or(SourcePlanError::Overflow)
}
fn inspection_check(job: &Job, stage: &'static str) -> Result<(), SourcePlanError> {
    if crate::build::cancelled_at(job, stage) {
        Err(SourcePlanError::Cancelled)
    } else {
        Ok(())
    }
}

impl<'a> SourceBuildPlan<'a> {
    /// Inspect raw row/name extents without cloning backing or building collections.
    ///
    /// # Errors
    /// Fixed cancellation, arithmetic or unsupported-layout failures.
    #[allow(
        clippy::too_many_lines,
        reason = "one allocation-free scan and complete named ledger"
    )]
    pub fn inspect(snapshot: &'a Snapshot, job: &Job) -> Result<Self, SourcePlanError> {
        inspection_check(job, "source.plan.entry")?;
        fresh_vec_layout::<u8>(0)?;
        let d = &snapshot.design;
        d.pins
            .len()
            .checked_add(d.ports.len())
            .ok_or(SourcePlanError::Overflow)?;
        let mut path = d.insts.len() as usize;
        for i in 0..d.insts.len() {
            inspection_check(job, "source.plan.instance")?;
            path = add(path, d.names.get(d.insts.name.get(i).raw()).len())?;
        }
        let mut module_name = 0;
        for m in 0..d.modules.len() {
            inspection_check(job, "source.plan.module")?;
            module_name = module_name.max(d.names.get(d.modules.name.get(m).raw()).len());
        }
        let counts = Counts {
            modules: d.modules.len() as usize,
            instances: d.insts.len() as usize,
            nets: d.nets.len() as usize,
            ports: d.ports.len() as usize,
            path,
            module_name,
        };
        let prefix_headers = fresh_vec_layout::<Option<String>>(counts.modules)?.size();
        let prefix_text = counts
            .modules
            .checked_mul(path)
            .ok_or(SourcePlanError::Overflow)?;
        fresh_vec_layout::<u8>(prefix_text)?;
        let indices = [
            counts.instances,
            counts.instances,
            counts.nets,
            counts.nets,
            counts.ports,
            counts.ports,
        ]
        .into_iter()
        .try_fold(0, |sum, n| add(sum, fresh_vec_layout::<u32>(n)?.size()))?;
        let adjacency_headers = fresh_vec_layout::<Vec<u32>>(counts.modules)?.size();
        let adjacency_backing = fresh_vec_layout::<u32>(counts.instances)?.size();
        let child_counts = fresh_vec_layout::<usize>(counts.modules)?.size();
        let stack = fresh_vec_layout::<ModuleId>(counts.modules)?.size();
        let base_copy = fresh_vec_layout::<u8>(path)?.size();
        let parents = fresh_vec_layout::<u32>(counts.nets)?.size();
        let boundary_map = fresh_hash_map_layout::<(ModuleId, u32, i32), u32>(counts.ports)?.size();
        let class_index = parents;
        let shared_text = add(path, module_name)?;
        let error_text = add(shared_message_len("", "", u32::MAX)?, shared_text)?
            .max(formatted_len(format_args!(
                "the design has {} instances of library cells and no library set",
                u32::MAX
            ))?)
            .max(NO_TOP_TEXT.len())
            .max(CANCELLED.len());
        fresh_vec_layout::<u8>(error_text)?;
        let retained = [prefix_headers, prefix_text, indices]
            .into_iter()
            .try_fold(0, add)?
            .max(error_text);
        let peak = [
            prefix_headers,
            prefix_text,
            indices,
            adjacency_headers,
            adjacency_backing,
            child_counts,
            stack,
            base_copy,
            parents,
            boundary_map,
            class_index,
            shared_text,
            error_text,
        ]
        .into_iter()
        .try_fold(0, add)?;
        inspection_check(job, "source.plan.done")?;
        Ok(Self {
            snapshot,
            bounds: SourceBuildBounds {
                prefix_headers,
                prefix_text,
                indices,
                adjacency_headers,
                adjacency_backing,
                child_counts,
                stack,
                base_copy,
                parents,
                boundary_map,
                class_index,
                shared_text,
                error_text,
                peak,
                retained,
                counts,
            },
        })
    }

    /// The fixed-size ledger for this exact input borrow.
    #[must_use]
    pub fn bounds(&self) -> SourceBuildBounds {
        self.bounds
    }

    /// Admit the full peak once, then construct with fallible fresh reservations.
    /// Callback storage is caller owned. Full credit remains until payload destruction.
    ///
    /// # Errors
    /// Pre-admission cancellation or the unchanged callback refusal.
    pub fn materialize<G, E>(
        self,
        job: &Job,
        admit: impl FnOnce(usize) -> Result<G, E>,
    ) -> Result<PreparedNetlist<'a, G>, SourceAdmissionError<E>> {
        if job.is_cancelled() {
            return Err(SourceAdmissionError::Cancelled);
        }
        let guard = admit(self.bounds.peak).map_err(SourceAdmissionError::Refused)?;
        let allocation = Allocation {
            bounds: Some(self.bounds),
        };
        let mut outcome = allocation
            .checkpoint(Some(job), "source.entry")
            .and_then(|()| allocation.checkpoint(Some(job), "source.borrow"))
            .and_then(|()| FlatNetlist::build(&self.snapshot.design, Some(job), &allocation));
        let mut retained = match &outcome {
            Ok(flat) => flat.retained_bytes(),
            Err(BuildFailure::Diagnostic(d)) => d.message.capacity(),
            Err(BuildFailure::Storage(_)) => 0,
        };
        if retained > self.bounds.retained
            || matches!(&outcome,Ok(flat) if !flat.within(self.bounds))
        {
            outcome = Err(SourceStorageError::Capacity("retained").into());
            retained = 0;
        }
        Ok(PreparedNetlist {
            outcome,
            guard,
            snapshot: self.snapshot,
            bounds: self.bounds,
            retained,
        })
    }
}

/// Opaque borrowed construction result. Payload precedes its guard in drop order.
/// The owner has no source traits, lookup, mutable access or extraction.
///
/// ```compile_fail
/// use sc_timing::source::build::SourceBuildPlan;
/// let job = sc_kernel::Job::default();
/// let prepared;
/// { let snap = sc_db::Db::new().snapshot();
///   prepared = SourceBuildPlan::inspect(&snap,&job).unwrap().materialize(&job, |_|Ok::<_,()>(())).unwrap(); }
/// let _ = prepared.outcome();
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{TimingSource, build::PreparedNetlist};
/// fn source<T: TimingSource>(_: &T) {}
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { source(prepared); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{ObjectIndex, build::PreparedNetlist};
/// fn objects<T: ObjectIndex>(_: &T) {}
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { objects(prepared); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::{Names, build::PreparedNetlist};
/// fn names<T: Names>(_: &T) {}
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { names(prepared); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { let _ = prepared.as_netlist(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { let _ = prepared.design(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn escape(prepared: PreparedNetlist<'_, ()>) { let _ = prepared.into_inner(); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn escape(prepared: &mut PreparedNetlist<'_, ()>, snap: &sc_db::Snapshot) { prepared.refresh(snap); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn deref<T: std::ops::Deref>(_: &T) {}
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { deref(prepared); }
/// ```
///
/// ```compile_fail
/// use sc_timing::source::build::PreparedNetlist;
/// fn clone<T: Clone>(_: &T) {}
/// fn escape(prepared: &PreparedNetlist<'_, ()>) { clone(prepared); }
/// ```
pub struct PreparedNetlist<'a, G> {
    outcome: Result<FlatNetlist, BuildFailure>,
    #[allow(dead_code, reason = "retains admission until charged payload drops")]
    guard: G,
    snapshot: &'a Snapshot,
    bounds: SourceBuildBounds,
    retained: usize,
}
impl<G> PreparedNetlist<'_, G> {
    pub(super) fn input_parts(&self) -> Result<(&Design, &FlatNetlist), SourceFailureRef<'_>> {
        match &self.outcome {
            Ok(flat) => Ok((&self.snapshot.design, flat)),
            Err(BuildFailure::Diagnostic(d)) => Err(SourceFailureRef::Diagnostic(d)),
            Err(BuildFailure::Storage(e)) => Err(SourceFailureRef::Storage(*e)),
        }
    }
    /// Borrow success or the charged construction failure, without exposing arrays.
    ///
    /// # Errors
    /// The complete engine diagnostic or fixed storage failure.
    pub fn outcome(&self) -> Result<(), SourceFailureRef<'_>> {
        match &self.outcome {
            Ok(_) => Ok(()),
            Err(BuildFailure::Diagnostic(d)) => Err(SourceFailureRef::Diagnostic(d)),
            Err(BuildFailure::Storage(e)) => Err(SourceFailureRef::Storage(*e)),
        }
    }
    /// Original peak and retained bounds.
    #[must_use]
    pub fn bounds(&self) -> SourceBuildBounds {
        self.bounds
    }
    /// Actual returned backing capacities, measured after construction.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.retained
    }
}

/// Shared private hierarchy and numbering state, with no lazy caches or input owner.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FlatNetlist {
    pub prefix: Vec<Option<String>>,
    pub cell_inst: Vec<u32>,
    pub inst_cell: Vec<u32>,
    pub net_root: Vec<u32>,
    pub flat_net: Vec<u32>,
    pub ports: Vec<u32>,
    pub port_io: Vec<u32>,
    pub pin_base: u32,
}
impl FlatNetlist {
    #[allow(
        clippy::too_many_lines,
        reason = "ordered source-index passes shared by both constructors"
    )]
    pub(super) fn build(
        d: &Design,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<Self, BuildFailure> {
        let top = d
            .top
            .ok_or_else(|| allocation.failure(NO_TOP, format_args!("{NO_TOP_TEXT}")))?;
        let prefix = module_prefixes_with_storage(
            d,
            || allocation.checkpoint(job, "source.hierarchy"),
            allocation,
        )
        .map_err(|e| match e {
            PrefixError::Check(e) => e,
            PrefixError::Shared(s) => allocation.failure(
                SHARED_MODULE,
                format_args!(
                    "{}",
                    SharedMessage {
                        inst: &s.inst,
                        module: &s.module,
                        count: s.count
                    }
                ),
            ),
        })?;
        let mut classes = join_nets_with_storage(
            d,
            &prefix,
            || allocation.checkpoint(job, "source.join"),
            allocation,
        )?;
        let mut inst_cell = allocation.filled(d.insts.len() as usize, NONE, "source.inst_cell")?;
        let mut cell_inst = allocation.vector(d.insts.len() as usize, "source.cell_inst")?;
        for i in 0..d.insts.len() {
            allocation.checkpoint(job, "source.instance")?;
            if d.insts.is_alive(InstId::new(i))
                && prefix[d.insts.parent.get(i).index()].is_some()
                && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
            {
                inst_cell[i as usize] = u32::try_from(cell_inst.len()).unwrap_or(NONE);
                allocation.room(
                    cell_inst.len(),
                    1,
                    (d.insts.len() as usize).min(cell_inst.capacity()),
                    "source.cell_inst",
                )?;
                cell_inst.push(i);
            }
        }
        if !cell_inst.is_empty() && d.libs.is_none() {
            return Err(allocation.failure(
                NO_LIBRARY,
                format_args!(
                    "the design has {} instances of library cells and no library set",
                    cell_inst.len()
                ),
            ));
        }
        let mut class_index =
            allocation.filled(d.nets.len() as usize, NONE, "source.class_index")?;
        let mut flat_net = allocation.filled(d.nets.len() as usize, NONE, "source.flat_net")?;
        let mut net_root = allocation.vector(d.nets.len() as usize, "source.net_root")?;
        for n in 0..d.nets.len() {
            allocation.checkpoint(job, "source.net")?;
            if !d.nets.is_alive(NetId::new(n)) || prefix[d.nets.parent.get(n).index()].is_none() {
                continue;
            }
            let root =
                classes.find_checked(n, &mut || allocation.checkpoint(job, "source.parent"))?;
            if class_index[root as usize] == NONE {
                class_index[root as usize] = u32::try_from(net_root.len()).unwrap_or(NONE);
                allocation.room(
                    net_root.len(),
                    1,
                    (d.nets.len() as usize).min(net_root.capacity()),
                    "source.net_root",
                )?;
                net_root.push(root);
            }
            flat_net[n as usize] = class_index[root as usize];
        }
        let mut ports = allocation.vector(d.ports.len() as usize, "source.ports")?;
        for p in 0..d.ports.len() {
            allocation.checkpoint(job, "source.port")?;
            if *d.ports.module.get(p) == top && d.ports.is_alive(PortId::new(p)) {
                allocation.room(
                    ports.len(),
                    1,
                    (d.ports.len() as usize).min(ports.capacity()),
                    "source.ports",
                )?;
                ports.push(p);
            }
        }
        let port_io = super::netlist::port_io_checked(
            d,
            |stage| allocation.checkpoint(job, stage),
            allocation,
        )?;
        allocation.checkpoint(job, "source.done")?;
        Ok(Self {
            prefix,
            cell_inst,
            inst_cell,
            net_root,
            flat_net,
            ports,
            port_io,
            pin_base: d.pins.len(),
        })
    }
    /// The arrays of [`FlatNetlist::build`] in parallel, with the same values and errors: the
    /// admitted path keeps the serial walk for its exact reservations. Serial: the module
    /// prefixes (one step per module and instance of a module), the ports and the joins of the
    /// boundary pins, one step each. Memory: the arrays plus 8 bytes per net at any thread count.
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        reason = "one pass per table; a row of a design table fits u32"
    )]
    pub(super) fn parallel_build(d: &Design, job: Option<&Job>) -> Result<Self, BuildFailure> {
        use sc_kernel::{compact, map_range, min_into, scatter};
        let allocation = &Allocation { bounds: None };
        let top = d
            .top
            .ok_or_else(|| allocation.failure(NO_TOP, format_args!("{NO_TOP_TEXT}")))?;
        let prefix = module_prefixes_with_storage(
            d,
            || allocation.checkpoint(job, "source.hierarchy"),
            allocation,
        )
        .map_err(|e| match e {
            PrefixError::Check(e) => e,
            PrefixError::Shared(s) => allocation.failure(
                SHARED_MODULE,
                format_args!(
                    "{}",
                    SharedMessage {
                        inst: &s.inst,
                        module: &s.module,
                        count: s.count
                    }
                ),
            ),
        })?;
        allocation.checkpoint(job, "source.join")?;
        let nets = d.nets.len() as usize;
        let mut parent = map_range(nets, |n| n as u32);
        // A find with path halving, as `sc_db::hier::NetClasses`.
        let root_of = |parent: &mut [u32], mut a: u32| {
            while parent[a as usize] != a {
                let up = parent[a as usize];
                parent[a as usize] = parent[up as usize];
                a = parent[a as usize];
            }
            a
        };
        // The nets of the module ports the boundary pins join with, first port of a name and bit.
        let mut ports: HashMap<(ModuleId, u32, i32), u32> = HashMap::new();
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            let module = *d.ports.module.get(p);
            if d.ports.is_alive(id)
                && prefix[module.index()].is_some()
                && let Some(net) = d.ports.net_of(id)
            {
                let bit = d.ports.bit_of(id).unwrap_or(i32::MIN);
                ports
                    .entry((module, d.ports.name.get(p).raw(), bit))
                    .or_insert(net.raw());
            }
        }
        if !ports.is_empty() {
            // The pins of module instances are found in parallel and joined in pin order, as
            // `sc_db::hier::join_nets` does: the root of a class is its lowest net.
            let boundary = compact(d.pins.len() as usize, |p| {
                let p = p as u32;
                let inst = *d.pins.inst.get(p);
                let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
                    return false;
                };
                *d.pins.alive.get(p)
                    && d.insts.is_alive(inst)
                    && prefix[sub.index()].is_some()
                    && d.pins.net.get(p).is_some()
            });
            for p in boundary {
                let inst = *d.pins.inst.get(p);
                let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
                    continue;
                };
                let Some(outer) = *d.pins.net.get(p) else {
                    continue;
                };
                let bit = d.pins.bit_of(PinId::new(p)).unwrap_or(i32::MIN);
                if let Some(&inner) = ports.get(&(sub, d.pins.port.get(p).raw(), bit)) {
                    let (a, b) = (
                        root_of(&mut parent, outer.raw()),
                        root_of(&mut parent, inner),
                    );
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
            // Every net points at its root, by pointer jumping: log of the depth rounds.
            while !compact(nets, |n| parent[parent[n] as usize] != parent[n]).is_empty() {
                parent = map_range(nets, |n| parent[parent[n] as usize]);
            }
        }
        let roots = parent;
        allocation.checkpoint(job, "source.instance")?;
        let cell_inst = compact(d.insts.len() as usize, |i| {
            let i = i as u32;
            d.insts.is_alive(InstId::new(i))
                && prefix[d.insts.parent.get(i).index()].is_some()
                && matches!(*d.insts.master.get(i), MasterRef::LibCell(_))
        });
        let inst_cell = scatter(d.insts.len() as usize, NONE, cell_inst.len(), |k| {
            Some((cell_inst[k], k as u32))
        });
        if !cell_inst.is_empty() && d.libs.is_none() {
            return Err(allocation.failure(
                NO_LIBRARY,
                format_args!(
                    "the design has {} instances of library cells and no library set",
                    cell_inst.len()
                ),
            ));
        }
        allocation.checkpoint(job, "source.net")?;
        let qualifies = |n: usize| {
            let n = n as u32;
            d.nets.is_alive(NetId::new(n)) && prefix[d.nets.parent.get(n).index()].is_some()
        };
        // A class is numbered by its lowest net that qualifies. Its root need not qualify (the
        // outer net of an instance in a module the top does not reach), and it still names the
        // class.
        let first = min_into(nets, NONE, nets, |n| {
            qualifies(n).then(|| (roots[n], n as u32))
        });
        let firsts = compact(nets, |n| {
            qualifies(n) && first[roots[n] as usize] == n as u32
        });
        let class_index = scatter(nets, NONE, firsts.len(), |k| {
            Some((roots[firsts[k] as usize], k as u32))
        });
        let flat_net = map_range(nets, |n| {
            if qualifies(n) {
                class_index[roots[n] as usize]
            } else {
                NONE
            }
        });
        let net_root = map_range(firsts.len(), |k| roots[firsts[k] as usize]);
        allocation.checkpoint(job, "source.port")?;
        let ports = compact(d.ports.len() as usize, |p| {
            let p = p as u32;
            *d.ports.module.get(p) == top && d.ports.is_alive(PortId::new(p))
        });
        let port_io = super::netlist::port_io_checked(
            d,
            |stage| allocation.checkpoint(job, stage),
            allocation,
        )?;
        allocation.checkpoint(job, "source.done")?;
        Ok(Self {
            prefix,
            cell_inst,
            inst_cell,
            net_root,
            flat_net,
            ports,
            port_io,
            pin_base: d.pins.len(),
        })
    }

    fn retained_bytes(&self) -> usize {
        self.prefix.capacity() * size_of::<Option<String>>()
            + self
                .prefix
                .iter()
                .flatten()
                .map(String::capacity)
                .sum::<usize>()
            + [
                &self.cell_inst,
                &self.inst_cell,
                &self.net_root,
                &self.flat_net,
                &self.ports,
                &self.port_io,
            ]
            .into_iter()
            .map(|v| v.capacity() * size_of::<u32>())
            .sum::<usize>()
    }
    fn within(&self, b: SourceBuildBounds) -> bool {
        self.prefix.capacity() <= b.counts.modules
            && self
                .prefix
                .iter()
                .flatten()
                .all(|s| s.capacity() <= b.counts.path)
            && self
                .prefix
                .iter()
                .flatten()
                .map(String::capacity)
                .sum::<usize>()
                <= b.prefix_text
            && [
                (&self.cell_inst, b.counts.instances),
                (&self.inst_cell, b.counts.instances),
                (&self.net_root, b.counts.nets),
                (&self.flat_net, b.counts.nets),
                (&self.ports, b.counts.ports),
                (&self.port_io, b.counts.ports),
            ]
            .into_iter()
            .all(|(v, n)| v.capacity() <= n)
    }
}

pub(super) enum BuildFailure {
    Diagnostic(Diagnostic),
    Storage(SourceStorageError),
}
impl From<SourceStorageError> for BuildFailure {
    fn from(e: SourceStorageError) -> Self {
        Self::Storage(e)
    }
}
pub(super) struct Allocation {
    pub bounds: Option<SourceBuildBounds>,
}
impl Allocation {
    pub fn checkpoint(&self, job: Option<&Job>, stage: &'static str) -> Result<(), BuildFailure> {
        if self.bounds.is_none() {
            return crate::build::checkpoint(job, stage).map_err(BuildFailure::Diagnostic);
        }
        let job = job.ok_or(SourceStorageError::Capacity("job"))?;
        if !crate::build::cancelled_at(job, stage) {
            return Ok(());
        }
        let code = sc_kernel::CODES
            .iter()
            .find(|c| c.code.as_str() == "KRN0003")
            .ok_or(SourceStorageError::Capacity("cancelled_code"))?;
        Err(self.failure(code.code.clone(), format_args!("{CANCELLED}")))
    }
    fn filled(&self, n: usize, value: u32, site: &'static str) -> Result<Vec<u32>, BuildFailure> {
        let mut v = self.vector(n, site)?;
        for _ in 0..n {
            self.room(v.len(), 1, n.min(v.capacity()), site)?;
            v.push(value);
        }
        Ok(v)
    }
    pub fn failure(&self, code: Code, args: fmt::Arguments<'_>) -> BuildFailure {
        if self.bounds.is_none() {
            return BuildFailure::Diagnostic(Diagnostic::new(code, args.to_string()));
        }
        let Ok(n) = formatted_len(args) else {
            return SourceStorageError::Capacity("message").into();
        };
        if self.bounds.is_some_and(|b| n > b.error_text) {
            return SourceStorageError::Capacity("message").into();
        }
        let mut message = String::new();
        if let Err(e) = Self::reserve_string(&mut message, n, "message") {
            return e;
        }
        if (BoundedWriter {
            text: &mut message,
            limit: n,
        })
        .write_fmt(args)
        .is_err()
        {
            return SourceStorageError::Capacity("message").into();
        }
        BuildFailure::Diagnostic(Diagnostic::new(code, message))
    }
    fn reserve_string(text: &mut String, n: usize, site: &'static str) -> Result<(), BuildFailure> {
        reserve_at(site)?;
        text.try_reserve_exact(n)
            .map_err(|_| SourceStorageError::Allocation(site))?;
        if text.capacity() != n {
            return Err(SourceStorageError::Capacity(site).into());
        }
        Ok(())
    }
    fn limit(&self, site: &'static str) -> Option<usize> {
        self.bounds.map(|b| match site {
            "hierarchy.prefix"
            | "hierarchy.adjacency"
            | "hierarchy.child_counts"
            | "hierarchy.stack" => b.counts.modules,
            "hierarchy.children" | "source.cell_inst" | "source.inst_cell" => b.counts.instances,
            "hierarchy.parents" | "source.class_index" | "source.flat_net" | "source.net_root" => {
                b.counts.nets
            }
            "source.ports" | "source.port_io" | "hierarchy.boundary_map" => b.counts.ports,
            "hierarchy.base" | "hierarchy.prefix_text" | "hierarchy.shared_instance" => {
                b.counts.path
            }
            "hierarchy.shared_module" => b.counts.module_name,
            _ => 0,
        })
    }
}
impl HierarchyStorage<BuildFailure> for Allocation {
    fn vector<T>(&self, n: usize, site: &'static str) -> Result<Vec<T>, BuildFailure> {
        if self.limit(site).is_some_and(|limit| n > limit) {
            return Err(SourceStorageError::Capacity(site).into());
        }
        if self.bounds.is_none() {
            return Ok(Vec::with_capacity(n));
        }
        reserve_at(site)?;
        let mut v = Vec::new();
        v.try_reserve_exact(n)
            .map_err(|_| SourceStorageError::Allocation(site))?;
        if v.capacity() != n {
            return Err(SourceStorageError::Capacity(site).into());
        }
        Ok(v)
    }
    fn text(&self, parts: &[&str], site: &'static str) -> Result<String, BuildFailure> {
        if self.bounds.is_none() {
            return Ok(parts.concat());
        }
        let n = parts
            .iter()
            .try_fold(0usize, |sum, s| sum.checked_add(s.len()))
            .ok_or(SourceStorageError::Capacity(site))?;
        if self.limit(site).is_none_or(|limit| n > limit) {
            return Err(SourceStorageError::Capacity(site).into());
        }
        let mut value = String::new();
        Self::reserve_string(&mut value, n, site)?;
        for part in parts {
            self.room(value.len(), part.len(), n, site)?;
            value.push_str(part);
        }
        Ok(value)
    }
    fn boundary_map(
        &self,
        map: &mut HashMap<(ModuleId, u32, i32), u32>,
        n: usize,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() {
            if self
                .limit("hierarchy.boundary_map")
                .is_none_or(|limit| n > limit)
            {
                return Err(SourceStorageError::Capacity("hierarchy.boundary_map").into());
            }
            reserve_at("hierarchy.boundary_map")?;
            map.try_reserve(n)
                .map_err(|_| SourceStorageError::Allocation("hierarchy.boundary_map"))?;
        }
        Ok(())
    }
    fn room(
        &self,
        len: usize,
        additional: usize,
        limit: usize,
        site: &'static str,
    ) -> Result<(), BuildFailure> {
        if self.bounds.is_some() && len.checked_add(additional).is_none_or(|n| n > limit) {
            return Err(SourceStorageError::Capacity(site).into());
        }
        Ok(())
    }
}

pub(crate) struct BoundedWriter<'a> {
    pub text: &'a mut String,
    pub limit: usize,
}
impl Write for BoundedWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self
            .text
            .len()
            .checked_add(s.len())
            .is_none_or(|n| n > self.limit)
        {
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}
pub(crate) fn formatted_len(args: fmt::Arguments<'_>) -> Result<usize, SourcePlanError> {
    struct Counter(usize);
    impl Write for Counter {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0 = self.0.checked_add(s.len()).ok_or(fmt::Error)?;
            Ok(())
        }
    }
    let mut counter = Counter(0);
    counter
        .write_fmt(args)
        .map_err(|_| SourcePlanError::Overflow)?;
    Ok(counter.0)
}
struct SharedMessage<'a> {
    inst: &'a str,
    module: &'a str,
    count: u32,
}
impl fmt::Display for SharedMessage<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "instance `{}` is a second instance of module `{}`, or an instance inside it ({} in all); run the `uniquify` stage of `synthesize`",
            self.inst, self.module, self.count
        )
    }
}
fn shared_message_len(inst: &str, module: &str, count: u32) -> Result<usize, SourcePlanError> {
    formatted_len(format_args!(
        "{}",
        SharedMessage {
            inst,
            module,
            count
        }
    ))
}
#[allow(
    clippy::unnecessary_wraps,
    reason = "test-only deterministic reservation failure injection"
)]
fn reserve_at(site: &'static str) -> Result<(), SourceStorageError> {
    #[cfg(test)]
    if tests::fail_reserve(site) {
        return Err(SourceStorageError::Allocation(site));
    }
    let _ = site;
    Ok(())
}

#[cfg(test)]
mod tests;
