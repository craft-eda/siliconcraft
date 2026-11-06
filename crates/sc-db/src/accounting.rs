//! Bounded accounting of allocations retained by a snapshot.

use std::alloc::Layout;
use std::mem::{align_of, size_of};

use crate::constraints::{ClockSel, Cmd, ObjSpec, PathSpec, Unit};
use crate::library::{Function, Library, Nldm, RefSlewSource, Table};
use crate::{Design, Snapshot};

/// Why a retained-size walk could not produce a bound.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountingError {
    /// View accounting has not been configured on the database.
    #[error("view accounting is not configured")]
    Unconfigured,
    /// The compiler or target has no verified container layout.
    #[error("retained size unavailable for this compiler or target layout")]
    UnsupportedLayout,
    /// The byte total or an allocation layout overflowed.
    #[error("retained size overflow")]
    Overflow,
    /// The caller's traversal allowance was exhausted.
    #[error("retained size work limit exhausted")]
    WorkLimit,
    /// The extension or its map has no supported allocation bound.
    #[error("retained size unavailable for extension {0}")]
    UnavailableExtension(&'static str),
}

/// Whether the compiler and target match the audited retained-layout model.
#[must_use]
pub const fn supported_layout() -> bool {
    cfg!(sc_db_supported_layout)
}

/// Requested backing layout for a fresh vector reserved exactly once.
///
/// # Errors
/// Refuses an unaudited compiler/target or an overflowing layout.
pub fn fresh_vec_layout<T>(capacity: usize) -> Result<Layout, AccountingError> {
    if !supported_layout() || cfg!(miri) {
        return Err(AccountingError::UnsupportedLayout);
    }
    Layout::array::<T>(capacity).map_err(|_| AccountingError::Overflow)
}

/// Complete source Arc allocation retained by an equality-only weak identity token.
/// This includes the inline `RwLock` and `Snapshot` storage, padding and `Arc` counters.
/// The weak token retains no nested `Snapshot` value or its allocations.
/// # Errors
/// Refuses an unaudited compiler/target or an overflowing layout.
pub fn source_identity_retained_layout() -> Result<Layout, AccountingError> {
    if !supported_layout() || cfg!(miri) {
        return Err(AccountingError::UnsupportedLayout);
    }
    Layout::new::<[usize; 2]>()
        .extend(Layout::new::<std::sync::RwLock<Snapshot>>())
        .map(|(layout, _)| layout.pad_to_align())
        .map_err(|_| AccountingError::Overflow)
}

/// Conservative requested layout for one reserve on a fresh empty `HashMap`.
///
/// This is the pinned std hashbrown 0.17.1 layout, taking the maximum over its
/// 8-byte and 16-byte control groups on the supported 64-bit targets. Application
/// target features do not establish the features used to compile std. The caller
/// must use a fresh empty map, reserve once, and insert at most `entries` distinct
/// keys. Deletion, cloning, shrinking and later reservation are outside this model.
///
/// # Errors
/// Refuses an unaudited compiler/target or an overflowing layout.
pub fn fresh_hash_map_layout<K, V>(entries: usize) -> Result<Layout, AccountingError> {
    if !supported_layout() || cfg!(miri) {
        return Err(AccountingError::UnsupportedLayout);
    }
    let eight = map_layout::<(K, V)>(entries, 8)?;
    let sixteen = map_layout::<(K, V)>(entries, 16)?;
    Layout::from_size_align(
        eight.size().max(sixteen.size()),
        eight.align().max(sixteen.align()),
    )
    .map_err(|_| AccountingError::Overflow)
}

fn map_layout<T>(entries: usize, group: usize) -> Result<Layout, AccountingError> {
    let alignment = align_of::<T>().max(group);
    if entries == 0 {
        return Layout::from_size_align(0, alignment).map_err(|_| AccountingError::Overflow);
    }
    let buckets = if entries < 15 {
        let minimum = match (group, size_of::<T>()) {
            (16, 0..=1) => 14,
            (16, 2..=3) | (8, 0..=1) => 7,
            _ => 3,
        };
        match entries.max(minimum) {
            0..=3 => 4,
            4..=7 => 8,
            _ => 16,
        }
    } else {
        (entries.checked_mul(8).ok_or(AccountingError::Overflow)? / 7)
            .checked_next_power_of_two()
            .ok_or(AccountingError::Overflow)?
    };
    let control = size_of::<T>()
        .checked_mul(buckets)
        .and_then(|n| n.checked_add(alignment - 1))
        .ok_or(AccountingError::Overflow)?
        & !(alignment - 1);
    let bytes = control
        .checked_add(buckets)
        .and_then(|n| n.checked_add(group))
        .ok_or(AccountingError::Overflow)?;
    Layout::from_size_align(bytes, alignment).map_err(|_| AccountingError::Overflow)
}

/// Separate retained byte totals for the design and its library set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetainedSize {
    /// Snapshot data other than the library set.
    pub core: usize,
    /// The library set and its owned data.
    pub library: usize,
}

/// Checked byte accumulator with a caller-supplied traversal allowance.
#[derive(Debug)]
pub struct Accounting {
    bytes: usize,
    remaining: usize,
}
impl Accounting {
    /// Start a walk with at most `work` visits.
    #[must_use]
    pub fn new(work: usize) -> Self {
        Self {
            bytes: 0,
            remaining: work,
        }
    }
    /// Count one visit.
    ///
    /// # Errors
    /// Returns an error when the allowance is exhausted.
    pub fn visit(&mut self) -> Result<(), AccountingError> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(AccountingError::WorkLimit)?;
        Ok(())
    }
    /// Add bytes, rejecting overflow.
    ///
    /// # Errors
    /// Returns an error when the sum overflows.
    pub fn add(&mut self, bytes: usize) -> Result<(), AccountingError> {
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or(AccountingError::Overflow)?;
        Ok(())
    }
    /// Accumulated bytes.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    /// Charge a vector backing allocation at its capacity.
    ///
    /// # Errors
    /// Returns an error on overflow or work exhaustion.
    pub fn vec<T>(&mut self, v: &Vec<T>) -> Result<(), AccountingError> {
        self.visit()?;
        self.add(
            v.capacity()
                .checked_mul(size_of::<T>())
                .ok_or(AccountingError::Overflow)?,
        )
    }
    /// Charge a string backing allocation at its capacity.
    ///
    /// # Errors
    /// Returns an error on overflow or work exhaustion.
    pub fn string(&mut self, s: &String) -> Result<(), AccountingError> {
        self.visit()?;
        self.add(s.capacity())
    }
    /// Charge an Arc header and its inline value, once per retained reference.
    ///
    /// # Errors
    /// Returns an error on overflow or work exhaustion.
    pub fn arc<T>(&mut self) -> Result<(), AccountingError> {
        self.visit()?;
        let header = Layout::new::<[usize; 2]>();
        let (layout, _) = header
            .extend(Layout::new::<T>())
            .map_err(|_| AccountingError::Overflow)?;
        self.add(layout.pad_to_align().size())
    }
    /// Charge a `BTreeMap` using the verified maximum-size node bound.
    ///
    /// # Errors
    /// Returns an error for an unsupported layout, overflow or work exhaustion.
    pub fn btree_map<K, V>(
        &mut self,
        map: &std::collections::BTreeMap<K, V>,
    ) -> Result<(), AccountingError> {
        if !cfg!(sc_db_supported_layout) {
            return Err(AccountingError::UnsupportedLayout);
        }
        self.visit()?;
        let nodes = map.len().checked_add(1).ok_or(AccountingError::Overflow)?;
        self.add(
            nodes
                .checked_mul(size_of::<MapNode<K, V>>())
                .ok_or(AccountingError::Overflow)?,
        )
    }

    /// Charge an Arc string header and its text.
    ///
    /// # Errors
    /// Returns an error on overflow or work exhaustion.
    pub fn arc_str(&mut self, s: &str) -> Result<(), AccountingError> {
        self.visit()?;
        let layout = Layout::array::<u8>(s.len()).map_err(|_| AccountingError::Overflow)?;
        let (layout, _) = Layout::new::<[usize; 2]>()
            .extend(layout)
            .map_err(|_| AccountingError::Overflow)?;
        self.add(layout.pad_to_align().size())
    }
}

fn strings(a: &mut Accounting, values: &Vec<String>) -> Result<(), AccountingError> {
    a.vec(values)?;
    for s in values {
        a.string(s)?;
    }
    Ok(())
}
fn obj(a: &mut Accounting, o: &ObjSpec) -> Result<(), AccountingError> {
    a.visit()?;
    match o {
        ObjSpec::Name { text, .. } => a.string(text),
        ObjSpec::Query(q) => {
            strings(a, &q.patterns)?;
            strings(a, &q.reg_clocks)?;
            strings(a, &q.reg_rise_clocks)?;
            strings(a, &q.reg_fall_clocks)
        }
    }
}
fn objs(a: &mut Accounting, v: &Vec<ObjSpec>) -> Result<(), AccountingError> {
    a.vec(v)?;
    for o in v {
        obj(a, o)?;
    }
    Ok(())
}
fn opt_obj(a: &mut Accounting, o: Option<&ObjSpec>) -> Result<(), AccountingError> {
    if let Some(o) = o {
        obj(a, o)?;
    }
    Ok(())
}
fn opt_string(a: &mut Accounting, s: Option<&String>) -> Result<(), AccountingError> {
    if let Some(s) = s {
        a.string(s)?;
    }
    Ok(())
}
fn path(a: &mut Accounting, p: &PathSpec) -> Result<(), AccountingError> {
    objs(a, &p.from)?;
    objs(a, &p.to)?;
    a.vec(&p.through)?;
    for v in &p.through {
        objs(a, v)?;
    }
    Ok(())
}
fn clock(a: &mut Accounting, c: Option<&ClockSel>) -> Result<(), AccountingError> {
    if let Some(c) = c {
        objs(a, &c.clocks)?;
    }
    Ok(())
}
fn unit(a: &mut Accounting, u: Option<&Unit>) -> Result<(), AccountingError> {
    if let Some(u) = u {
        a.string(&u.unit)?;
    }
    Ok(())
}
#[allow(clippy::too_many_lines, reason = "one arm per command")]
fn constraints(a: &mut Accounting, c: &crate::Constraints) -> Result<(), AccountingError> {
    a.arc::<crate::Constraints>()?;
    strings(a, &c.files)?;
    a.vec(&c.cmds)?;
    for c in &c.cmds {
        a.visit()?;
        match &c.cmd {
            Cmd::CurrentDesign { name } => a.string(name)?,
            Cmd::SetUnits {
                time,
                capacitance,
                resistance,
                voltage,
                current,
                power,
            } => {
                for u in [time, capacitance, resistance, voltage, current, power] {
                    unit(a, u.as_ref())?;
                }
            }
            Cmd::CreateClock {
                name,
                waveform,
                sources,
                ..
            } => {
                opt_string(a, name.as_ref())?;
                if let Some(v) = waveform {
                    a.vec(v)?;
                }
                objs(a, sources)?;
            }
            Cmd::CreateGeneratedClock {
                name,
                source,
                master,
                edges,
                targets,
                ..
            } => {
                opt_string(a, name.as_ref())?;
                objs(a, source)?;
                opt_obj(a, master.as_ref())?;
                if let Some(v) = edges {
                    a.vec(v)?;
                }
                objs(a, targets)?;
            }
            Cmd::SetClockLatency {
                clocks, objects, ..
            } => {
                objs(a, clocks)?;
                objs(a, objects)?;
            }
            Cmd::SetClockUncertainty {
                from, to, objects, ..
            } => {
                clock(a, from.as_ref())?;
                clock(a, to.as_ref())?;
                objs(a, objects)?;
            }
            Cmd::SetClockGroups { name, groups, .. } => {
                opt_string(a, name.as_ref())?;
                a.vec(groups)?;
                for g in groups {
                    objs(a, g)?;
                }
            }
            Cmd::SetIoDelay { clock, ports, .. } => {
                opt_obj(a, clock.as_ref())?;
                objs(a, ports)?;
            }
            Cmd::SetLoad { objects, .. }
            | Cmd::SetIdealNetwork { objects, .. }
            | Cmd::SetCaseAnalysis { objects, .. }
            | Cmd::SetPropagatedClock { objects }
            | Cmd::SetMaxTransition { objects, .. }
            | Cmd::SetMaxCapacitance { objects, .. }
            | Cmd::SetMaxFanout { objects, .. } => {
                objs(a, objects)?;
            }
            Cmd::SetDrivingCell {
                lib_cell,
                library,
                pin,
                from_pin,
                ports,
                ..
            } => {
                a.string(lib_cell)?;
                opt_string(a, library.as_ref())?;
                opt_string(a, pin.as_ref())?;
                opt_string(a, from_pin.as_ref())?;
                objs(a, ports)?;
            }
            Cmd::SetInputTransition { ports, .. } => objs(a, ports)?,
            Cmd::SetFalsePath { path: p, .. }
            | Cmd::SetMulticyclePath { path: p, .. }
            | Cmd::SetMaxDelay { path: p, .. } => path(a, p)?,
        }
    }
    Ok(())
}
fn function(a: &mut Accounting, f: Option<&Function>) -> Result<(), AccountingError> {
    if let Some(f) = f {
        a.visit()?;
        match f {
            Function::TruthTable { vars, .. } => a.vec(vars)?,
            Function::Aig(g) => {
                a.vec(&g.vars)?;
                a.vec(&g.ands)?;
            }
        }
    }
    Ok(())
}
fn table(a: &mut Accounting, t: Option<&Table>) -> Result<(), AccountingError> {
    if let Some(t) = t {
        a.vec(&t.index_1)?;
        a.vec(&t.index_2)?;
        a.vec(&t.values)?;
    }
    Ok(())
}
fn nldm(a: &mut Accounting, n: &Nldm) -> Result<(), AccountingError> {
    a.arc::<Nldm>()?;
    for t in [
        &n.cell_rise,
        &n.cell_fall,
        &n.rise_transition,
        &n.fall_transition,
        &n.rise_constraint,
        &n.fall_constraint,
    ] {
        table(a, t.as_ref())?;
    }
    Ok(())
}
#[cfg(test)]
thread_local! {
    static VIA_RECT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_via_rect_visits() -> usize {
    VIA_RECT_VISITS.with(|visits| visits.replace(0))
}

fn via_rect(
    a: &mut Accounting,
    rects: &[(sc_core::id::LayerId, sc_core::geom::Rect)],
) -> Result<(), AccountingError> {
    #[cfg(test)]
    VIA_RECT_VISITS.with(|visits| visits.set(visits.get() + 1));
    a.visit()?;
    let values = Layout::array::<(sc_core::id::LayerId, sc_core::geom::Rect)>(rects.len())
        .map_err(|_| AccountingError::Overflow)?;
    let (layout, _) = Layout::new::<[usize; 2]>()
        .extend(values)
        .map_err(|_| AccountingError::Overflow)?;
    a.add(layout.pad_to_align().size())
}

fn via_rects(a: &mut Accounting, vias: &crate::ViaDefTable) -> Result<(), AccountingError> {
    for rects in vias.rects.iter() {
        via_rect(a, rects)?;
    }
    Ok(())
}

pub(crate) fn certify_appended_via_rects(
    previous: Result<usize, AccountingError>,
    vias: &crate::ViaDefTable,
    from: u32,
    limit: Option<usize>,
) -> Result<usize, AccountingError> {
    let remaining = limit
        .ok_or(AccountingError::Unconfigured)?
        .checked_sub(from as usize)
        .ok_or(AccountingError::WorkLimit)?;
    let mut a = Accounting::new(remaining);
    a.add(previous?)?;
    for row in from..vias.rects.len() {
        via_rect(&mut a, vias.rects.get(row))?;
    }
    Ok(a.bytes())
}

pub(crate) fn certify_via_rects(
    vias: &crate::ViaDefTable,
    limit: Option<usize>,
) -> Result<usize, AccountingError> {
    let mut a = Accounting::new(limit.ok_or(AccountingError::Unconfigured)?);
    via_rects(&mut a, vias)?;
    Ok(a.bytes())
}

fn route(a: &mut Accounting, r: &crate::library::route::RouteRules) -> Result<(), AccountingError> {
    use crate::library::route::SpacingTable;
    a.vec(&r.vias)?;
    for via in &r.vias {
        a.string(&via.name)?;
        a.vec(&via.shapes)?;
        if let Some(params) = &via.generated {
            a.string(&params.rule)?;
            opt_string(a, params.pattern.as_ref())?;
        }
    }
    a.vec(&r.via_rules)?;
    for rule in &r.via_rules {
        a.string(&rule.name)?;
        a.vec(&rule.layers)?;
        a.vec(&rule.vias)?;
    }
    a.vec(&r.layers)?;
    for layer in &r.layers {
        a.vec(&layer.spacing)?;
        a.vec(&layer.spacing_tables)?;
        for table in &layer.spacing_tables {
            match table {
                SpacingTable::ParallelRunLength {
                    lengths,
                    widths,
                    spacing,
                } => {
                    a.vec(lengths)?;
                    a.vec(widths)?;
                    a.vec(spacing)?;
                }
                SpacingTable::TwoWidths { rows } => {
                    a.vec(rows)?;
                    for row in rows {
                        a.vec(&row.spacing)?;
                    }
                }
                SpacingTable::Influence { rows } => a.vec(rows)?,
                SpacingTable::Orthogonal { rows } => a.vec(rows)?,
            }
        }
        a.vec(&layer.min_step)?;
        a.vec(&layer.min_enclosed_area)?;
        a.vec(&layer.enclosure)?;
    }
    Ok(())
}

fn library(a: &mut Accounting, l: &Library) -> Result<(), AccountingError> {
    a.arc::<Library>()?;
    a.string(&l.name)?;
    if let Some(r) = &l.ref_slew {
        match &r.source {
            RefSlewSource::Fo4Inverter { master } => a.string(master)?,
            RefSlewSource::MedianSlewRow => {}
        }
    }
    a.vec(&l.inputs)?;
    a.vec(&l.layers)?;
    for x in &l.layers {
        a.string(&x.name)?;
    }
    a.vec(&l.sites)?;
    for x in &l.sites {
        a.string(&x.name)?;
    }
    a.vec(&l.masters)?;
    for m in &l.masters {
        a.visit()?;
        a.string(&m.name)?;
        opt_string(a, m.liberty_footprint.as_ref())?;
        a.vec(&m.special)?;
        a.vec(&m.buses)?;
        for bus in &m.buses {
            a.string(&bus.name)?;
            a.vec(&bus.pins)?;
        }
        a.vec(&m.pins)?;
        for p in &m.pins {
            a.visit()?;
            a.string(&p.name)?;
            function(a, p.function.as_ref())?;
            function(a, p.three_state.as_ref())?;
            a.vec(&p.shapes)?;
        }
        a.vec(&m.obstructions)?;
        if let Some(s) = &m.seq {
            function(a, s.clocked_on.as_ref())?;
            function(a, s.next_state.as_ref())?;
            function(a, s.clear.as_ref())?;
            function(a, s.preset.as_ref())?;
            function(a, s.clocked_on_also.as_ref())?;
        }
        a.vec(&m.arcs)?;
        for arc in &m.arcs {
            a.visit()?;
            opt_string(a, arc.when.as_ref())?;
            nldm(a, &arc.tables)?;
            if arc.fit.is_some() {
                a.arc::<crate::library::FittedDelay>()?;
            }
        }
    }
    route(a, &l.route)?;
    a.vec(&l.families)?;
    for f in &l.families {
        a.vec(&f.members)?;
    }
    a.vec(&l.footprints)?;
    for f in &l.footprints {
        a.vec(&f.members)?;
    }
    Ok(())
}

#[repr(C)]
struct MapLeaf<K, V> {
    parent: usize,
    parent_index: u16,
    len: u16,
    keys: [std::mem::MaybeUninit<K>; 11],
    values: [std::mem::MaybeUninit<V>; 11],
}

#[repr(C)]
struct MapNode<K, V> {
    leaf: MapLeaf<K, V>,
    edges: [usize; 12],
}

type EmptyExtensionLeaf = MapNode<&'static str, std::sync::Arc<dyn crate::Extension>>;

impl Design {
    /// Walk retained allocations. Call on a worker, not a publication thread.
    ///
    /// # Errors
    /// Returns an error on overflow, work exhaustion, or unsupported extension storage.
    pub fn retained_size(&self, work: usize) -> Result<RetainedSize, AccountingError> {
        self.retained_size_with_layout(work, cfg!(sc_db_supported_layout))
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn retained_size_with_layout(
        &self,
        work: usize,
        supported: bool,
    ) -> Result<RetainedSize, AccountingError> {
        if !supported {
            return Err(AccountingError::UnsupportedLayout);
        }
        let mut a = Accounting::new(work);
        a.visit()?;
        a.add(size_of::<Design>())?;
        // The current standard library can retain an empty leaf after the last removal.
        // Charge one maximum-size node per entry plus one for the root, even for a new map.
        // See the design page for the source layout and node-count bound.
        let nodes = self
            .extensions
            .len()
            .checked_add(1)
            .ok_or(AccountingError::Overflow)?;
        a.add(
            nodes
                .checked_mul(size_of::<EmptyExtensionLeaf>())
                .ok_or(AccountingError::Overflow)?,
        )?;
        for extension in self.extensions.values() {
            a.visit()?;
            let (layout, _) = Layout::new::<[usize; 2]>()
                .extend(Layout::for_value(extension.as_ref()))
                .map_err(|_| AccountingError::Overflow)?;
            a.add(layout.pad_to_align().size())?;
            extension.account_retained(&mut a)?;
        }
        self.names.account_retained(&mut a)?;
        for name in self.names.iter() {
            a.arc_str(name)?;
        }
        self.modules.name.account_retained(&mut a)?;
        self.modules.alive.account_retained(&mut a)?;
        self.insts.name.account_retained(&mut a)?;
        self.insts.parent.account_retained(&mut a)?;
        self.insts.master.account_retained(&mut a)?;
        self.insts.alive.account_retained(&mut a)?;
        self.insts.x.account_retained(&mut a)?;
        self.insts.y.account_retained(&mut a)?;
        self.insts.orient.account_retained(&mut a)?;
        self.insts.status.account_retained(&mut a)?;
        self.insts.last_pin.account_retained(&mut a)?;
        self.insts.group.account_retained(&mut a)?;
        self.insts.dp_region.account_retained(&mut a)?;
        self.insts.origin.account_retained(&mut a)?;
        self.nets.name.account_retained(&mut a)?;
        self.nets.parent.account_retained(&mut a)?;
        self.nets.alive.account_retained(&mut a)?;
        self.nets.bit.account_retained(&mut a)?;
        self.nets.constant.account_retained(&mut a)?;
        self.pins.inst.account_retained(&mut a)?;
        self.pins.port.account_retained(&mut a)?;
        self.pins.net.account_retained(&mut a)?;
        self.pins.alive.account_retained(&mut a)?;
        self.pins.prev_in_inst.account_retained(&mut a)?;
        self.pins.bit.account_retained(&mut a)?;
        self.rows.name.account_retained(&mut a)?;
        self.rows.site.account_retained(&mut a)?;
        self.rows.origin.account_retained(&mut a)?;
        self.rows.orient.account_retained(&mut a)?;
        self.rows.count.account_retained(&mut a)?;
        self.rows.step.account_retained(&mut a)?;
        self.rows.alive.account_retained(&mut a)?;
        self.ports.module.account_retained(&mut a)?;
        self.ports.name.account_retained(&mut a)?;
        self.ports.bit.account_retained(&mut a)?;
        self.ports.dir.account_retained(&mut a)?;
        self.ports.net.account_retained(&mut a)?;
        self.ports.alive.account_retained(&mut a)?;
        self.buses.module.account_retained(&mut a)?;
        self.buses.name.account_retained(&mut a)?;
        self.buses.msb.account_retained(&mut a)?;
        self.buses.lsb.account_retained(&mut a)?;
        self.buses.kind.account_retained(&mut a)?;
        self.buses.alive.account_retained(&mut a)?;
        self.tracks.layer.account_retained(&mut a)?;
        self.tracks.dir.account_retained(&mut a)?;
        self.tracks.start.account_retained(&mut a)?;
        self.tracks.count.account_retained(&mut a)?;
        self.tracks.step.account_retained(&mut a)?;
        self.tracks.alive.account_retained(&mut a)?;
        self.io_pins.port.account_retained(&mut a)?;
        self.io_pins.layer.account_retained(&mut a)?;
        self.io_pins.shape.account_retained(&mut a)?;
        self.io_pins.at.account_retained(&mut a)?;
        self.io_pins.orient.account_retained(&mut a)?;
        self.io_pins.status.account_retained(&mut a)?;
        self.io_pins.alive.account_retained(&mut a)?;
        self.blockages.kind.account_retained(&mut a)?;
        self.blockages.rect.account_retained(&mut a)?;
        self.blockages.max_density.account_retained(&mut a)?;
        self.blockages.layer.account_retained(&mut a)?;
        self.blockages.alive.account_retained(&mut a)?;
        self.regions.name.account_retained(&mut a)?;
        self.regions.kind.account_retained(&mut a)?;
        self.regions.alive.account_retained(&mut a)?;
        self.region_rects.region.account_retained(&mut a)?;
        self.region_rects.rect.account_retained(&mut a)?;
        self.region_rects.alive.account_retained(&mut a)?;
        self.groups.name.account_retained(&mut a)?;
        self.groups.region.account_retained(&mut a)?;
        self.groups.alive.account_retained(&mut a)?;
        self.dp_regions.name.account_retained(&mut a)?;
        self.dp_regions.alive.account_retained(&mut a)?;
        self.segs.net.account_retained(&mut a)?;
        self.segs.layer.account_retained(&mut a)?;
        self.segs.a.account_retained(&mut a)?;
        self.segs.b.account_retained(&mut a)?;
        self.segs.width.account_retained(&mut a)?;
        self.segs.alive.account_retained(&mut a)?;
        self.segs.ext_a.account_retained(&mut a)?;
        self.segs.ext_b.account_retained(&mut a)?;
        self.segs.kind.account_retained(&mut a)?;
        self.segs.status.account_retained(&mut a)?;
        self.segs.shape.account_retained(&mut a)?;
        self.segs.form.account_retained(&mut a)?;
        self.vias.net.account_retained(&mut a)?;
        self.vias.via.account_retained(&mut a)?;
        self.vias.at.account_retained(&mut a)?;
        self.vias.orient.account_retained(&mut a)?;
        self.vias.kind.account_retained(&mut a)?;
        self.vias.status.account_retained(&mut a)?;
        self.vias.shape.account_retained(&mut a)?;
        self.vias.alive.account_retained(&mut a)?;
        self.via_defs.name.account_retained(&mut a)?;
        self.via_defs.bottom.account_retained(&mut a)?;
        self.via_defs.cut.account_retained(&mut a)?;
        self.via_defs.top.account_retained(&mut a)?;
        self.via_defs.rects.account_retained(&mut a)?;
        self.via_defs.generated.account_retained(&mut a)?;
        self.via_defs.params.account_retained(&mut a)?;
        self.via_defs.alive.account_retained(&mut a)?;
        self.gcell_grid.axis.account_retained(&mut a)?;
        self.gcell_grid.start.account_retained(&mut a)?;
        self.gcell_grid.count.account_retained(&mut a)?;
        self.gcell_grid.step.account_retained(&mut a)?;
        self.gcell_grid.alive.account_retained(&mut a)?;
        via_rects(&mut a, &self.via_defs)?;
        constraints(&mut a, &self.constraints)?;
        let core = a.bytes();
        if let Some(set) = &self.libs {
            a.arc::<crate::LibSet>()?;
            a.string(&set.corner)?;
            a.vec(&set.libs)?;
            for lib in &set.libs {
                a.string(&lib.path)?;
                library(&mut a, &lib.library)?;
            }
        }
        Ok(RetainedSize {
            core,
            library: a
                .bytes()
                .checked_sub(core)
                .ok_or(AccountingError::Overflow)?,
        })
    }
}
#[derive(Clone, Debug)]
pub(crate) struct NestedCertificate {
    pub constraints: Result<usize, AccountingError>,
    pub via_rects: Result<usize, AccountingError>,
    pub library: Result<usize, AccountingError>,
    pub limit: Option<usize>,
    pub extensions: std::collections::BTreeMap<&'static str, Result<usize, AccountingError>>,
}

pub(crate) fn certify_constraints(
    value: &crate::Constraints,
    limit: Option<usize>,
) -> Result<usize, AccountingError> {
    let mut a = Accounting::new(limit.ok_or(AccountingError::Unconfigured)?);
    constraints(&mut a, value)?;
    Ok(a.bytes())
}

pub(crate) fn certify_library(
    value: Option<&crate::LibSet>,
    limit: Option<usize>,
) -> Result<usize, AccountingError> {
    let mut a = Accounting::new(limit.ok_or(AccountingError::Unconfigured)?);
    if let Some(set) = value {
        a.arc::<crate::LibSet>()?;
        a.string(&set.corner)?;
        a.vec(&set.libs)?;
        for lib in &set.libs {
            a.string(&lib.path)?;
            library(&mut a, &lib.library)?;
        }
    }
    Ok(a.bytes())
}

pub(crate) fn certify_extension(
    value: &dyn crate::Extension,
    limit: Option<usize>,
) -> Result<usize, AccountingError> {
    let mut a = Accounting::new(limit.ok_or(AccountingError::Unconfigured)?);
    if !value.retained_is_immutable() {
        return Err(AccountingError::UnavailableExtension(value.def().name));
    }
    a.visit()?;
    let (layout, _) = Layout::new::<[usize; 2]>()
        .extend(Layout::for_value(value))
        .map_err(|_| AccountingError::Overflow)?;
    a.add(layout.pad_to_align().size())?;
    value.account_retained(&mut a)?;
    Ok(a.bytes())
}

impl NestedCertificate {
    pub fn new(design: &Design, limit: Option<usize>) -> Self {
        Self {
            constraints: certify_constraints(&design.constraints, limit),
            via_rects: certify_via_rects(&design.via_defs, limit),
            library: certify_library(design.libs.as_deref(), limit),
            limit,
            extensions: design
                .extensions
                .iter()
                .map(|(&name, value)| (name, certify_extension(value.as_ref(), limit)))
                .collect(),
        }
    }
}

impl Design {
    #[allow(
        clippy::too_many_lines,
        reason = "list every retained column explicitly"
    )]
    pub(crate) fn cached_snapshot_bound(
        &self,
        names: Result<usize, AccountingError>,
        nested: &NestedCertificate,
    ) -> Result<RetainedSize, AccountingError> {
        if !cfg!(sc_db_supported_layout) {
            return Err(AccountingError::UnsupportedLayout);
        }
        let mut a = Accounting::new(usize::MAX);
        a.arc::<Snapshot>()?;
        // BTreeMap may retain an empty root after removal.
        a.btree_map(&self.extensions)?;
        for certificate in nested.extensions.values() {
            a.add(certificate.clone()?)?;
        }
        a.add(self.names.cached_retained_size()?)?;
        a.add(self.modules.name.cached_retained_size()?)?;
        a.add(self.modules.alive.cached_retained_size()?)?;
        a.add(self.insts.name.cached_retained_size()?)?;
        a.add(self.insts.parent.cached_retained_size()?)?;
        a.add(self.insts.master.cached_retained_size()?)?;
        a.add(self.insts.alive.cached_retained_size()?)?;
        a.add(self.insts.x.cached_retained_size()?)?;
        a.add(self.insts.y.cached_retained_size()?)?;
        a.add(self.insts.orient.cached_retained_size()?)?;
        a.add(self.insts.status.cached_retained_size()?)?;
        a.add(self.insts.last_pin.cached_retained_size()?)?;
        a.add(self.insts.group.cached_retained_size()?)?;
        a.add(self.insts.dp_region.cached_retained_size()?)?;
        a.add(self.insts.origin.cached_retained_size()?)?;
        a.add(self.nets.name.cached_retained_size()?)?;
        a.add(self.nets.parent.cached_retained_size()?)?;
        a.add(self.nets.alive.cached_retained_size()?)?;
        a.add(self.nets.bit.cached_retained_size()?)?;
        a.add(self.nets.constant.cached_retained_size()?)?;
        a.add(self.pins.inst.cached_retained_size()?)?;
        a.add(self.pins.port.cached_retained_size()?)?;
        a.add(self.pins.net.cached_retained_size()?)?;
        a.add(self.pins.alive.cached_retained_size()?)?;
        a.add(self.pins.prev_in_inst.cached_retained_size()?)?;
        a.add(self.pins.bit.cached_retained_size()?)?;
        a.add(self.rows.name.cached_retained_size()?)?;
        a.add(self.rows.site.cached_retained_size()?)?;
        a.add(self.rows.origin.cached_retained_size()?)?;
        a.add(self.rows.orient.cached_retained_size()?)?;
        a.add(self.rows.count.cached_retained_size()?)?;
        a.add(self.rows.step.cached_retained_size()?)?;
        a.add(self.rows.alive.cached_retained_size()?)?;
        a.add(self.ports.module.cached_retained_size()?)?;
        a.add(self.ports.name.cached_retained_size()?)?;
        a.add(self.ports.bit.cached_retained_size()?)?;
        a.add(self.ports.dir.cached_retained_size()?)?;
        a.add(self.ports.net.cached_retained_size()?)?;
        a.add(self.ports.alive.cached_retained_size()?)?;
        a.add(self.buses.module.cached_retained_size()?)?;
        a.add(self.buses.name.cached_retained_size()?)?;
        a.add(self.buses.msb.cached_retained_size()?)?;
        a.add(self.buses.lsb.cached_retained_size()?)?;
        a.add(self.buses.kind.cached_retained_size()?)?;
        a.add(self.buses.alive.cached_retained_size()?)?;
        a.add(self.tracks.layer.cached_retained_size()?)?;
        a.add(self.tracks.dir.cached_retained_size()?)?;
        a.add(self.tracks.start.cached_retained_size()?)?;
        a.add(self.tracks.count.cached_retained_size()?)?;
        a.add(self.tracks.step.cached_retained_size()?)?;
        a.add(self.tracks.alive.cached_retained_size()?)?;
        a.add(self.io_pins.port.cached_retained_size()?)?;
        a.add(self.io_pins.layer.cached_retained_size()?)?;
        a.add(self.io_pins.shape.cached_retained_size()?)?;
        a.add(self.io_pins.at.cached_retained_size()?)?;
        a.add(self.io_pins.orient.cached_retained_size()?)?;
        a.add(self.io_pins.status.cached_retained_size()?)?;
        a.add(self.io_pins.alive.cached_retained_size()?)?;
        a.add(self.blockages.kind.cached_retained_size()?)?;
        a.add(self.blockages.rect.cached_retained_size()?)?;
        a.add(self.blockages.max_density.cached_retained_size()?)?;
        a.add(self.blockages.layer.cached_retained_size()?)?;
        a.add(self.blockages.alive.cached_retained_size()?)?;
        a.add(self.regions.name.cached_retained_size()?)?;
        a.add(self.regions.kind.cached_retained_size()?)?;
        a.add(self.regions.alive.cached_retained_size()?)?;
        a.add(self.region_rects.region.cached_retained_size()?)?;
        a.add(self.region_rects.rect.cached_retained_size()?)?;
        a.add(self.region_rects.alive.cached_retained_size()?)?;
        a.add(self.groups.name.cached_retained_size()?)?;
        a.add(self.groups.region.cached_retained_size()?)?;
        a.add(self.groups.alive.cached_retained_size()?)?;
        a.add(self.dp_regions.name.cached_retained_size()?)?;
        a.add(self.dp_regions.alive.cached_retained_size()?)?;
        a.add(self.segs.net.cached_retained_size()?)?;
        a.add(self.segs.layer.cached_retained_size()?)?;
        a.add(self.segs.a.cached_retained_size()?)?;
        a.add(self.segs.b.cached_retained_size()?)?;
        a.add(self.segs.width.cached_retained_size()?)?;
        a.add(self.segs.alive.cached_retained_size()?)?;
        a.add(self.segs.ext_a.cached_retained_size()?)?;
        a.add(self.segs.ext_b.cached_retained_size()?)?;
        a.add(self.segs.kind.cached_retained_size()?)?;
        a.add(self.segs.status.cached_retained_size()?)?;
        a.add(self.segs.shape.cached_retained_size()?)?;
        a.add(self.segs.form.cached_retained_size()?)?;
        a.add(self.vias.net.cached_retained_size()?)?;
        a.add(self.vias.via.cached_retained_size()?)?;
        a.add(self.vias.at.cached_retained_size()?)?;
        a.add(self.vias.orient.cached_retained_size()?)?;
        a.add(self.vias.kind.cached_retained_size()?)?;
        a.add(self.vias.status.cached_retained_size()?)?;
        a.add(self.vias.shape.cached_retained_size()?)?;
        a.add(self.vias.alive.cached_retained_size()?)?;
        a.add(self.via_defs.name.cached_retained_size()?)?;
        a.add(self.via_defs.bottom.cached_retained_size()?)?;
        a.add(self.via_defs.cut.cached_retained_size()?)?;
        a.add(self.via_defs.top.cached_retained_size()?)?;
        a.add(self.via_defs.rects.cached_retained_size()?)?;
        a.add(self.via_defs.generated.cached_retained_size()?)?;
        a.add(self.via_defs.params.cached_retained_size()?)?;
        a.add(self.via_defs.alive.cached_retained_size()?)?;
        a.add(self.gcell_grid.axis.cached_retained_size()?)?;
        a.add(self.gcell_grid.start.cached_retained_size()?)?;
        a.add(self.gcell_grid.count.cached_retained_size()?)?;
        a.add(self.gcell_grid.step.cached_retained_size()?)?;
        a.add(self.gcell_grid.alive.cached_retained_size()?)?;
        a.add(nested.via_rects.clone()?)?;
        a.add(names?)?;
        a.add(nested.constraints.clone()?)?;
        Ok(RetainedSize {
            core: a.bytes(),
            library: nested.library.clone()?,
        })
    }
}

impl Snapshot {
    /// Count this snapshot's retained data with at most `work` visits.
    ///
    /// # Errors
    /// Returns an error on overflow, work exhaustion, or unsupported extension storage.
    pub fn retained_size(&self, work: usize) -> Result<RetainedSize, AccountingError> {
        let mut size = self.design.retained_size(work)?;
        size.core = size
            .core
            .checked_add(size_of::<Snapshot>() - size_of::<Design>())
            .ok_or(AccountingError::Overflow)?;
        Ok(size)
    }
}
