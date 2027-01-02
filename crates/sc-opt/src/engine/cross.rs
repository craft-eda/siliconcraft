//! The buffer plan of a net whose loads are in several modules (`dbInsertBuffer::
//! insertBufferBeforeLoads` \[@openroad-rsz-setup-code\]).
//!
//! The flat net is read as its [`Segments`], rooted at the driver. Each buffer goes in the
//! segment that is the lowest common ancestor of its loads, and its input is the net of that
//! segment (the signal passes through every segment of the tree). From the output net the loads
//! are reached segment by segment:
//!
//! - a load in the segment of the buffer moves to the output net;
//! - the pin of a child instance on the net of the segment leads down into a child segment. It
//!   moves to the output net (the port is reused) when every load behind it is a load of the
//!   buffer; otherwise a new input port of the child takes the output net down (a punch) and
//!   the loads of the child segment move to the net behind it;
//! - a port of the segment leads up to a segment of the parent module. A port never moves, so a
//!   new output port takes the signal up from the output net of the buffer (a punch) and the
//!   loads there move to the new net of the parent. One such port a buffer.
//!
//! The cost is the segments of the flat net, read only when a load is not in the module of the
//! net. A punch changes the ports of a module; the timer patches a new port as an edit of the
//! flat nets, so a punch and its undo cost no rebuild. A caller may still ask for no punches
//! ([`Across::punches`]) and gets [`Left::Punch`] for a plan that needs one.

use std::collections::{BTreeMap, BTreeSet};

use craft_core::id::{LibCellId, ModuleId, NetId, PinId};

use super::buftree::{BufferOut, Item};
use crate::plan::{BufferPlan, NetRef, NewBuffer, PinMove, Punch};
use crate::segment::{Entry, Hier, Link, Segments};

/// The test faults of the plan across modules; off in a normal build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// A pin of a child instance is never reused.
    pub no_reuse: bool,
    /// A pin of a child instance is reused whatever else is behind it.
    pub reuse_any: bool,
    /// A net with a bidirectional terminal is planned like any other.
    pub bidir_moves: bool,
}

/// What a plan across modules reads and may do.
pub struct Across<'a> {
    /// The hierarchy index of the design.
    pub hier: &'a Hier<'a>,
    /// The test faults.
    pub faults: Faults,
    /// Whether the plan may punch new ports.
    pub punches: bool,
}

/// Why there is no plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// Nothing to buffer, a load the plan does not reach, or a shape it does not cover.
    Unplanned,
    /// The plan needs a new port and the caller asked for none.
    Punch,
    /// The flat net has a bidirectional port or pin: a pad pin cannot move to a new net and the
    /// check of an edit refuses a net that keeps one. The trees leave such a net whole
    /// (`SKIP_SHAPE`), read from the same module segments.
    Bidirectional,
    /// The plan needs a new port on this block module, and a block keeps its ports.
    Block(ModuleId),
}

/// The note `OPT0156` for `count` nets that stopped at the block modules `modules`.
#[must_use]
pub fn block_stop_note(count: usize, modules: &BTreeSet<String>) -> craft_api::diag::Diagnostic {
    let first: Vec<&str> = modules.iter().take(3).map(String::as_str).collect();
    craft_api::diag::Diagnostic::new(
        crate::codes::BLOCK_STOP,
        format!(
            "{count} nets stopped at a block boundary: a block keeps its ports and gets no \
             new one, first {} of {} block modules: {}",
            first.len(),
            modules.len(),
            first.join(", ")
        ),
    )
}

/// The name of module `m`.
#[must_use]
pub fn module_name(d: &craft_db::Design, m: ModuleId) -> String {
    use craft_core::names::NameLookup;
    d.name(*d.modules.name.get(m.raw())).to_owned()
}

/// A terminal of a buffer: a load pin or the input of a buffer behind it.
#[derive(Clone, Copy)]
enum Term {
    Pin(PinId),
    Buf(usize),
}

struct Build<'a> {
    hier: &'a Hier<'a>,
    faults: Faults,
    segs: Segments,
    children: Vec<Vec<u32>>,
    targets: Vec<BTreeSet<PinId>>,
    terms: Vec<Vec<(u32, Term)>>,
    nets: Vec<ModuleId>,
    moves: Vec<PinMove>,
    punches: Vec<Punch>,
    input: Vec<Option<NetRef>>,
    /// The block module a punch stopped at.
    blocked: Option<ModuleId>,
}

impl Build<'_> {
    fn depth(&self, s: u32) -> u32 {
        self.segs.segs[s as usize].depth
    }

    fn parent(&self, s: u32) -> Option<u32> {
        self.segs.segs[s as usize].parent
    }

    fn lca(&self, mut a: u32, mut b: u32) -> Option<u32> {
        while a != b {
            if self.depth(a) >= self.depth(b) {
                a = self.parent(a)?;
            } else {
                b = self.parent(b)?;
            }
        }
        Some(a)
    }

    /// The child of `s` that is `t` or above it.
    fn child_toward(&self, s: u32, mut t: u32) -> Option<u32> {
        while self.parent(t)? != s {
            t = self.parent(t)?;
        }
        Some(t)
    }

    /// Every load behind the segment `c` is a load of the buffer `j`, and no boundary of the
    /// subtree leaves the design or closes a cycle.
    ///
    /// The walk visits each segment of the subtree once and the subtrees of the children of one
    /// segment are disjoint, so the walks of one buffer cost the segments of the flat net.
    fn reusable(&self, j: usize, c: u32) -> bool {
        if self.faults.no_reuse {
            return false;
        }
        if self.faults.reuse_any {
            return true;
        }
        let d = self.hier.design;
        let mut stack = vec![c];
        while let Some(x) = stack.pop() {
            let seg = &self.segs.segs[x as usize];
            let open_out = |p: &crate::segment::PortEdge| {
                p.link == Link::Open && *d.ports.dir.get(p.port.raw()) == craft_db::PortDir::Output
            };
            if !seg.sinks.iter().all(|p| self.targets[j].contains(p))
                || seg
                    .ports
                    .iter()
                    .any(|p| p.link == Link::Cycle || open_out(p))
                || seg.pins.iter().any(|p| p.link == Link::Cycle)
            {
                return false;
            }
            stack.extend(self.children[x as usize].iter().copied());
        }
        true
    }

    fn new_net(&mut self, module: ModuleId) -> u32 {
        self.nets.push(module);
        u32::try_from(self.nets.len() - 1).unwrap_or(u32::MAX)
    }

    /// Serves the terminals `idx` of the buffer `j`, all in the subtree of the segment `s`,
    /// from the net `here` of its module. `at_buffer` is true for the output net of the buffer.
    fn serve(
        &mut self,
        j: usize,
        s: u32,
        here: u32,
        at_buffer: bool,
        idx: &[usize],
        up_used: &mut bool,
    ) -> Option<()> {
        let mut below: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for &i in idx {
            let (t, term) = self.terms[j][i];
            if t == s {
                match term {
                    Term::Pin(pin) => self.moves.push(PinMove {
                        pin,
                        to: NetRef::New(here),
                    }),
                    Term::Buf(c) => self.input[c] = Some(NetRef::New(here)),
                }
            } else {
                below.entry(self.child_toward(s, t)?).or_default().push(i);
            }
        }
        for (c, idx) in below {
            let (module, child_module, child_entry) = {
                let child = &self.segs.segs[c as usize];
                (self.segs.segs[s as usize].module, child.module, child.entry)
            };
            if let Entry::Port(_) = child_entry {
                let edge = *self.segs.segs[s as usize]
                    .pins
                    .iter()
                    .find(|p| p.link == Link::Child(c))?;
                if edge.movable() && self.reusable(j, c) {
                    self.moves.push(PinMove {
                        pin: edge.pin,
                        to: NetRef::New(here),
                    });
                    for &i in &idx {
                        let (t, term) = self.terms[j][i];
                        if let Term::Buf(k) = term {
                            self.input[k] = Some(NetRef::Existing(self.segs.segs[t as usize].net));
                        }
                    }
                } else {
                    // A block keeps its ports: no tree reaches into it through a new one.
                    if self.hier.is_block(child_module) {
                        self.blocked = Some(child_module);
                        return None;
                    }
                    let inst = *self.hier.design.pins.inst.get(edge.pin.raw());
                    let net = self.new_net(child_module);
                    self.punches.push(Punch {
                        module: child_module,
                        inst,
                        net,
                        outer: here,
                        input: true,
                    });
                    self.serve(j, c, net, false, &idx, up_used)?;
                }
            } else {
                // Up through a port: one new output port from the net of the buffer.
                if !at_buffer || *up_used {
                    return None;
                }
                if self.hier.is_block(module) {
                    self.blocked = Some(module);
                    return None;
                }
                *up_used = true;
                let inst = self.hier.parent_inst(module)?;
                let outer = self.new_net(child_module);
                self.punches.push(Punch {
                    module,
                    inst,
                    net: here,
                    outer,
                    input: false,
                });
                self.serve(j, c, outer, false, &idx, up_used)?;
            }
        }
        Some(())
    }
}

/// The plan of the buffers `bufs` of the flat net of `net`, with loads in any module of it.
/// No plan for a load that is no sink of the flat net, a net without a driver, or a shape the
/// punches do not cover (a second port up from one buffer, a way up from a net behind a port).
///
/// # Errors
/// [`Left`] says why there is none.
pub fn plan(
    across: &Across<'_>,
    net: NetId,
    sink_pins: &[Option<PinId>],
    bufs: &[BufferOut],
    cells: &[LibCellId],
) -> Result<BufferPlan, Left> {
    let mut blocked = None;
    let p = build(
        across.hier,
        across.faults,
        net,
        sink_pins,
        bufs,
        cells,
        &mut blocked,
    )
    .ok_or_else(|| blocked.map_or(Left::Unplanned, Left::Block))?;
    if !across.punches && !p.punches.is_empty() {
        return Err(Left::Punch);
    }
    Ok(p)
}

fn build(
    hier: &Hier<'_>,
    faults: Faults,
    net: NetId,
    sink_pins: &[Option<PinId>],
    bufs: &[BufferOut],
    cells: &[LibCellId],
    blocked: &mut Option<ModuleId>,
) -> Option<BufferPlan> {
    let segs = hier.segments(net).ok()?;
    if segs.segs[0].net != net {
        return None;
    }
    let mut seg_of: BTreeMap<PinId, u32> = BTreeMap::new();
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); segs.segs.len()];
    for (i, s) in segs.segs.iter().enumerate() {
        let i = u32::try_from(i).ok()?;
        for &p in &s.sinks {
            seg_of.insert(p, i);
        }
        if let Some(p) = s.parent {
            children[p as usize].push(i);
        }
    }
    let mut b = Build {
        hier,
        faults,
        segs,
        children,
        targets: vec![BTreeSet::new(); bufs.len()],
        terms: vec![Vec::new(); bufs.len()],
        nets: Vec::new(),
        moves: Vec::new(),
        punches: Vec::new(),
        input: vec![None; bufs.len()],
        blocked: None,
    };
    let mut parent: Vec<Option<usize>> = vec![None; bufs.len()];
    for (j, o) in bufs.iter().enumerate() {
        for it in &o.items {
            if let Item::Buffer(c) = *it {
                parent[c] = Some(j);
            }
        }
    }
    // Children before parents.
    let level = |mut j: usize| {
        let mut n = 0;
        while let Some(p) = parent[j] {
            j = p;
            n += 1;
        }
        n
    };
    let mut order: Vec<usize> = (0..bufs.len()).collect();
    order.sort_by_key(|&j| std::cmp::Reverse(level(j)));
    let mut loc: Vec<u32> = vec![0; bufs.len()];
    for &j in &order {
        let mut at: Option<u32> = None;
        for it in &bufs[j].items {
            let (s, term) = match *it {
                Item::Load(k) => {
                    let pin = (*sink_pins.get(k)?)?;
                    b.targets[j].insert(pin);
                    (*seg_of.get(&pin)?, Term::Pin(pin))
                }
                Item::Buffer(c) => {
                    let t = b.targets[c].clone();
                    b.targets[j].extend(t);
                    (loc[c], Term::Buf(c))
                }
            };
            at = Some(match at {
                None => s,
                Some(a) => b.lca(a, s)?,
            });
            b.terms[j].push((s, term));
        }
        loc[j] = at?;
    }
    for &j in &loc {
        b.nets.push(b.segs.segs[j as usize].module);
    }
    for j in 0..bufs.len() {
        if parent[j].is_none() {
            b.input[j] = Some(NetRef::Existing(b.segs.segs[loc[j] as usize].net));
        }
        let idx: Vec<usize> = (0..b.terms[j].len()).collect();
        let here = u32::try_from(j).ok()?;
        if b.serve(j, loc[j], here, true, &idx, &mut false).is_none() {
            *blocked = b.blocked;
            return None;
        }
    }
    finish(b, bufs, cells, &loc, net)
}

/// The plan from the served buffers.
fn finish(
    b: Build<'_>,
    bufs: &[BufferOut],
    cells: &[LibCellId],
    loc: &[u32],
    net: NetId,
) -> Option<BufferPlan> {
    let buffers = bufs
        .iter()
        .enumerate()
        .map(|(j, o)| {
            Some(NewBuffer {
                module: b.segs.segs[loc[j] as usize].module,
                cell: cells[o.size],
                at: o.at,
                input: b.input[j]?,
                output: NetRef::New(u32::try_from(j).ok()?),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(BufferPlan {
        net: Some(net),
        nets: b.nets,
        buffers,
        moves: b.moves,
        punches: b.punches,
        port_moves: Vec::new(),
    })
}
