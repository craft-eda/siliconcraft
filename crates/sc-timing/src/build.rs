//! Checked input counts and cancellation boundaries for source, library and graph building.
//!
//! Counts are conservative element bounds, not heap-byte admission. Sorts, copies, allocation
//! and kernel CSR operations remain interruptible only at their boundaries.

use craft_api::diag::Diagnostic;
use craft_core::id::InstId;
use craft_db::{LibSet, MasterRef, Snapshot};
use craft_kernel::Job;

use crate::codes::BUILD_COUNT_OVERFLOW;

/// Raw row extents and conservative packing/graph counts, including unused library data.
/// No collection or flattened name is built while inspecting the snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BuildCensus {
    /// Module table high-water extent, including dead rows.
    pub module_rows: u32,
    /// Instance table high-water extent, including dead rows.
    pub instance_rows: u32,
    /// Pin table high-water extent, including dead rows.
    pub pin_rows: u32,
    /// Port table high-water extent, including dead rows.
    pub port_rows: u32,
    /// Net table high-water extent, including dead rows.
    pub net_rows: u32,
    /// I/O pin table high-water extent, including dead rows.
    pub io_pin_rows: u32,
    /// Pin and port row extents together; bounds the source-ID lookup arrays.
    pub source_id_extent: u32,
    /// All raw instance name bytes, including unreachable/dead rows.
    pub instance_name_bytes: usize,
    /// All raw module name bytes.
    pub module_name_bytes: usize,
    /// All pin, port and net name bytes.
    pub object_name_bytes: usize,
    /// All loaded masters, including unused ones.
    pub library_masters: u32,
    /// All loaded master pins.
    pub library_pins: u32,
    /// All loaded timing arcs.
    pub library_arcs: u32,
    /// Arcs with fits, counted even when shared or unusable.
    pub library_fits: u32,
    /// All master and pin name bytes copied by packing.
    pub library_name_bytes: usize,
    /// Axis elements of the six tables, counted per arc even when shared.
    pub table_axis_elements: u32,
    /// Value elements of the six tables, counted per arc even when shared.
    pub table_value_elements: u32,
    /// Combined axis and value upper bound for packed offsets.
    pub table_elements: u32,
    /// Upper bound on graph vertices, including disconnected and dead pin/port rows.
    pub graph_vertices: u32,
    /// Master arc counts summed over all live leaf instances, including unreachable ones.
    pub graph_cell_arcs: u32,
    /// Pin and port row extent, an upper bound on net sinks.
    pub graph_net_arcs: u32,
    /// Combined upper bound on graph arcs.
    pub graph_arcs: u32,
    /// Conservative total bytes of flattened object names, including separators and bus bits.
    pub hierarchy_name_bytes: usize,
}

fn overflow(name: &str) -> Diagnostic {
    Diagnostic::new(
        BUILD_COUNT_OVERFLOW,
        format!("build census count `{name}` overflows its address range"),
    )
}

fn add(a: usize, b: usize, name: &str) -> Result<usize, Diagnostic> {
    a.checked_add(b).ok_or_else(|| overflow(name))
}

fn mul(a: usize, b: usize, name: &str) -> Result<usize, Diagnostic> {
    a.checked_mul(b).ok_or_else(|| overflow(name))
}

fn narrow(n: usize, name: &str) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| overflow(name))
}

fn accumulate(slot: &mut u32, n: usize, name: &str) -> Result<(), Diagnostic> {
    *slot = narrow(add(*slot as usize, n, name)?, name)?;
    Ok(())
}

/// Adds the packed size of a driver waveform: its axes, levels and reference as axis elements,
/// its times and currents as value elements.
fn wave_elements<E>(
    c: &mut BuildCensus,
    tables: &craft_db::library::Nldm,
    visit: &mut impl FnMut(&'static str) -> Result<(), E>,
    overflow: &impl Fn(&'static str) -> E,
) -> Result<(), E> {
    let add = |slot: &mut u32, n: usize, name: &'static str| -> Result<(), E> {
        *slot = (*slot as usize)
            .checked_add(n)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| overflow(name))?;
        Ok(())
    };
    for w in [&tables.rise_wave, &tables.fall_wave].into_iter().flatten() {
        visit("census.wave")?;
        let axes = w
            .slew
            .len()
            .saturating_add(w.load.len())
            .saturating_add(w.levels.len())
            .saturating_add(w.reference.len());
        add(&mut c.table_axis_elements, axes, "table_axis_elements")?;
        let values = w.time.len().saturating_add(w.current.len());
        add(&mut c.table_value_elements, values, "table_value_elements")?;
    }
    Ok(())
}

/// Shared fixed-size library walk. The caller chooses allocation-free failures
/// or rendered legacy diagnostics without changing the visits or counted input.
pub(crate) fn inspect_libraries<E>(
    libs: &LibSet,
    mut visit: impl FnMut(&'static str) -> Result<(), E>,
    overflow: impl Fn(&'static str) -> E,
) -> Result<BuildCensus, E> {
    fn plus<E>(
        slot: &mut u32,
        n: usize,
        name: &'static str,
        overflow: &impl Fn(&'static str) -> E,
    ) -> Result<(), E> {
        *slot = (*slot as usize)
            .checked_add(n)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| overflow(name))?;
        Ok(())
    }
    let mut c = BuildCensus::default();
    for loaded in &libs.libs {
        visit("census.library")?;
        for master in &loaded.library.masters {
            visit("census.master")?;
            plus(&mut c.library_masters, 1, "library_masters", &overflow)?;
            plus(
                &mut c.library_pins,
                master.pins.len(),
                "library_pins",
                &overflow,
            )?;
            plus(
                &mut c.library_arcs,
                master.arcs.len(),
                "library_arcs",
                &overflow,
            )?;
            c.library_name_bytes = c
                .library_name_bytes
                .checked_add(master.name.len())
                .ok_or_else(|| overflow("library_name_bytes"))?;
            for pin in &master.pins {
                visit("census.library_pin")?;
                c.library_name_bytes = c
                    .library_name_bytes
                    .checked_add(pin.name.len())
                    .ok_or_else(|| overflow("library_name_bytes"))?;
            }
            for arc in &master.arcs {
                visit("census.arc")?;
                plus(
                    &mut c.library_fits,
                    usize::from(arc.fit.is_some()),
                    "library_fits",
                    &overflow,
                )?;
                let tables = &arc.tables;
                for table in [
                    &tables.cell_rise,
                    &tables.cell_fall,
                    &tables.rise_transition,
                    &tables.fall_transition,
                    &tables.rise_constraint,
                    &tables.fall_constraint,
                ]
                .into_iter()
                .flatten()
                {
                    visit("census.table")?;
                    for axis in [&table.index_1, &table.index_2] {
                        for _ in axis {
                            visit("census.axis")?;
                        }
                        plus(
                            &mut c.table_axis_elements,
                            axis.len(),
                            "table_axis_elements",
                            &overflow,
                        )?;
                    }
                    for _ in &table.values {
                        visit("census.value")?;
                    }
                    plus(
                        &mut c.table_value_elements,
                        table.values.len(),
                        "table_value_elements",
                        &overflow,
                    )?;
                }
                wave_elements(&mut c, tables, &mut visit, &overflow)?;
            }
        }
    }
    plus(
        &mut c.table_elements,
        c.table_axis_elements as usize,
        "table_elements",
        &overflow,
    )?;
    plus(
        &mut c.table_elements,
        c.table_value_elements as usize,
        "table_elements",
        &overflow,
    )?;
    Ok(c)
}

impl BuildCensus {
    /// Counts immutable input rows and conservative library/graph elements without flattening.
    /// Broken master references retain the database's out-of-range diagnostic and location.
    ///
    /// # Errors
    /// `TIM0003` names a count outside its address range; `KRN0003` means cancellation.
    /// `DB0002` names an invalid library-cell reference in a malformed snapshot.
    #[allow(
        clippy::too_many_lines,
        reason = "allocation-free scans of the immutable input tables and checked bounds"
    )]
    pub fn inspect(snap: &Snapshot, job: &Job) -> Result<Self, Diagnostic> {
        checkpoint(Some(job), "census.entry")?;
        let d = &snap.design;
        let extent = narrow(
            add(
                d.pins.len() as usize,
                d.ports.len() as usize,
                "source_id_extent",
            )?,
            "source_id_extent",
        )?;
        let mut c = Self {
            module_rows: d.modules.len(),
            instance_rows: d.insts.len(),
            pin_rows: d.pins.len(),
            port_rows: d.ports.len(),
            net_rows: d.nets.len(),
            io_pin_rows: d.io_pins.len(),
            source_id_extent: extent,
            graph_vertices: extent,
            graph_net_arcs: extent,
            ..Self::default()
        };
        for m in 0..d.modules.len() {
            checkpoint(Some(job), "census.module")?;
            c.module_name_bytes = add(
                c.module_name_bytes,
                d.names.get(d.modules.name.get(m).raw()).len(),
                "module_name_bytes",
            )?;
        }
        for i in 0..d.insts.len() {
            checkpoint(Some(job), "census.instance")?;
            c.instance_name_bytes = add(
                c.instance_name_bytes,
                d.inst_name(i).len(),
                "instance_name_bytes",
            )?;
            if d.insts.is_alive(InstId::new(i))
                && let MasterRef::LibCell(id) = *d.insts.master.get(i)
            {
                let mut remaining = id.raw() as usize;
                let mut master = None;
                if let Some(libs) = &d.libs {
                    for l in &libs.libs {
                        checkpoint(Some(job), "census.master_reference")?;
                        if remaining < l.library.masters.len() {
                            master = l.library.masters.get(remaining);
                            break;
                        }
                        remaining -= l.library.masters.len();
                    }
                }
                let master = master.ok_or_else(|| {
                    Diagnostic::from(craft_db::DbError::OutOfRange(
                        craft_api::diag::ObjRef::LibCell(id),
                    ))
                })?;
                accumulate(&mut c.graph_cell_arcs, master.arcs.len(), "graph_cell_arcs")?;
            }
        }
        for names in [&d.pins.port, &d.ports.name] {
            for n in 0..names.len() {
                checkpoint(Some(job), "census.name")?;
                c.object_name_bytes = add(
                    c.object_name_bytes,
                    d.names.get(names.get(n).raw()).len(),
                    "object_name_bytes",
                )?;
            }
        }
        for n in 0..d.nets.len() {
            checkpoint(Some(job), "census.name")?;
            c.object_name_bytes = add(
                c.object_name_bytes,
                d.net_local(n).len(),
                "object_name_bytes",
            )?;
        }
        if let Some(libs) = &d.libs {
            let library = inspect_libraries(libs, |stage| checkpoint(Some(job), stage), overflow)?;
            c.library_masters = library.library_masters;
            c.library_pins = library.library_pins;
            c.library_arcs = library.library_arcs;
            c.library_fits = library.library_fits;
            c.library_name_bytes = library.library_name_bytes;
            c.table_axis_elements = library.table_axis_elements;
            c.table_value_elements = library.table_value_elements;
        }
        c.table_elements = narrow(
            add(
                c.table_axis_elements as usize,
                c.table_value_elements as usize,
                "table_elements",
            )?,
            "table_elements",
        )?;
        c.graph_arcs = narrow(
            add(
                c.graph_cell_arcs as usize,
                c.graph_net_arcs as usize,
                "graph_arcs",
            )?,
            "graph_arcs",
        )?;
        // Each unique path uses at most all instance name bytes plus one slash per instance.
        // The longest signed i32 bus bit with brackets needs 13 bytes.
        let path = add(
            c.instance_name_bytes,
            c.instance_rows as usize,
            "hierarchy_name_bytes",
        )?;
        let objects = add(
            add(
                c.source_id_extent as usize,
                c.instance_rows as usize,
                "hierarchy_name_bytes",
            )?,
            c.net_rows as usize,
            "hierarchy_name_bytes",
        )?;
        c.hierarchy_name_bytes = add(
            mul(
                objects,
                add(path, 14, "hierarchy_name_bytes")?,
                "hierarchy_name_bytes",
            )?,
            add(
                c.object_name_bytes,
                c.instance_name_bytes,
                "hierarchy_name_bytes",
            )?,
            "hierarchy_name_bytes",
        )?;
        checkpoint(Some(job), "census.done")?;
        Ok(c)
    }
}

pub(crate) fn checkpoint(job: Option<&Job>, stage: &'static str) -> Result<(), Diagnostic> {
    #[cfg(test)]
    tests::visit(stage);
    let _ = stage;
    job.map_or(Ok(()), Job::check)
}

pub(crate) fn cancelled_at(job: &Job, stage: &'static str) -> bool {
    #[cfg(test)]
    tests::visit(stage);
    let _ = stage;
    job.is_cancelled()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Trace {
        stage: &'static str,
        remaining: usize,
        job: Job,
        visits: Vec<&'static str>,
    }
    thread_local! { static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) }; }
    pub(crate) struct TraceGuard;
    impl Drop for TraceGuard {
        fn drop(&mut self) {
            TRACE.with(|t| *t.borrow_mut() = None);
        }
    }
    pub(crate) fn trace(stage: &'static str, at: usize, job: &Job) -> TraceGuard {
        TRACE.with(|t| {
            assert!(t.borrow().is_none());
            *t.borrow_mut() = Some(Trace {
                stage,
                remaining: at,
                job: job.clone(),
                visits: Vec::new(),
            });
        });
        TraceGuard
    }
    pub(super) fn visit(stage: &'static str) {
        TRACE.with(|t| {
            if let Some(t) = &mut *t.borrow_mut() {
                t.visits.push(stage);
                if t.stage == stage && t.remaining > 0 {
                    t.remaining -= 1;
                    if t.remaining == 0 {
                        t.job.cancel();
                    }
                }
            }
        });
    }
    pub(crate) fn visits() -> Vec<&'static str> {
        TRACE.with(|t| t.borrow().as_ref().unwrap().visits.clone())
    }
    pub(crate) fn stopped(e: &Diagnostic, stage: &'static str, count: usize) {
        assert_eq!(e.code().as_str(), "KRN0003");
        assert_eq!(e.message, "job cancelled");
        let seen = visits();
        assert_eq!(seen.last(), Some(&stage), "{seen:?}");
        assert_eq!(seen.iter().filter(|&&s| s == stage).count(), count);
    }

    #[test]
    fn count_arithmetic_reports_its_own_code_and_exact_count() {
        for (result, name) in [
            (add(usize::MAX, 1, "sum"), "sum"),
            (mul(usize::MAX, 2, "product"), "product"),
            (
                narrow(u32::MAX as usize + 1, "extent").map(|n| n as usize),
                "extent",
            ),
        ] {
            let e = result.unwrap_err();
            assert_eq!(e.code().as_str(), "TIM0003");
            assert_eq!(
                e.message,
                format!("build census count `{name}` overflows its address range")
            );
        }
        assert_eq!(add(usize::MAX - 1, 1, "sum").unwrap(), usize::MAX);
        assert_eq!(mul(usize::MAX, 1, "product").unwrap(), usize::MAX);
        assert_eq!(narrow(u32::MAX as usize, "extent").unwrap(), u32::MAX);
        let mut count = u32::MAX;
        let e = accumulate(&mut count, 1, "combined").unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0003");
        assert_eq!(
            e.message,
            "build census count `combined` overflows its address range"
        );
        assert_eq!(count, u32::MAX);
    }

    #[test]
    fn census_rejects_invalid_master_with_the_database_diagnostic() {
        use crate::testdb::{Fixture, leaf};
        use craft_core::id::LibCellId;
        let mut fx = Fixture::new();
        let top = fx.top;
        let cell = fx.cell("INV");
        let inst = fx.edit(|tx| leaf(tx, top, "one", cell, &[]));
        let mut snap = fx.snap();
        let bad = LibCellId::new(u32::MAX);
        snap.design
            .insts
            .master
            .set(inst.raw(), MasterRef::LibCell(bad));
        let expected = Diagnostic::from(craft_db::DbError::OutOfRange(
            craft_api::diag::ObjRef::LibCell(bad),
        ));
        assert_eq!(
            BuildCensus::inspect(&snap, &Job::default()).unwrap_err(),
            expected
        );
        assert_eq!(expected.code().as_str(), "DB0002");
        assert_eq!(expected.message, "libcell#4294967295 is out of range");
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "short object names in the hand-counted design"
    )]
    fn census_includes_dead_extents_unused_masters_and_shared_tables_per_arc() {
        use crate::delay::testlib::*;
        use crate::testdb::leaf;
        use craft_core::id::LibCellId;
        use craft_db::PortDir;
        use craft_db::library::{DelayKind, Sense, TableVar, Thresholds};
        let fit = fitted(fit(1.0, 2.0, 3.0, 1.0, 4.0), 0.0, 1.0);
        let a = arc(
            Sense::Positive,
            None,
            nldm(constant(1.0), constant(2.0)),
            Some(fit),
        );
        let t = table(
            TableVar::InputSlewPs,
            &[1.0, 2.0],
            TableVar::LoadFf,
            &[1.0, 2.0],
            &[1.0; 4],
        );
        let libs = set(vec![library(
            "test",
            DelayKind::Liberty,
            Thresholds::default(),
            vec![
                master("C", a_y(1.0), vec![a.clone(), a]),
                master(
                    "U",
                    a_y(1.0),
                    vec![arc(Sense::Positive, None, nldm(t.clone(), t), None)],
                ),
            ],
        )]);
        let mut db = craft_db::Db::new();
        {
            let mut tx = db.begin();
            tx.set_libs(libs).unwrap();
            let top = tx.add_module("top");
            tx.add_module("unused");
            tx.set_top(Some(top)).unwrap();
            let n = tx.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
            let q = tx.add_net(craft_db::ROOT_SCOPE, "q", top).unwrap();
            leaf(
                &mut tx,
                top,
                "one",
                LibCellId::new(0),
                &[("A", n), ("Y", q)],
            );
            let two = leaf(&mut tx, top, "two", LibCellId::new(0), &[("A", q)]);
            tx.add_pin(two, "Y").unwrap();
            let dead = leaf(
                &mut tx,
                top,
                "dead",
                LibCellId::new(0),
                &[("A", n), ("Y", q)],
            );
            tx.delete_inst(dead).unwrap();
            let i = tx.add_port(top, "i", None, PortDir::Input).unwrap();
            let o = tx.add_port(top, "o", None, PortDir::Output).unwrap();
            tx.connect_port(i, Some(n)).unwrap();
            tx.connect_port(o, Some(q)).unwrap();
            tx.add_io_pin(i).unwrap();
            let _ = tx.commit("census");
        }
        let job = Job::default();
        let c = BuildCensus::inspect(&db.snapshot(), &job).unwrap();
        assert_eq!(
            c,
            BuildCensus {
                module_rows: 2,
                instance_rows: 3,
                pin_rows: 6,
                port_rows: 2,
                net_rows: 2,
                io_pin_rows: 1,
                source_id_extent: 8,
                instance_name_bytes: 10,
                module_name_bytes: 9,
                object_name_bytes: 10,
                library_masters: 2,
                library_pins: 4,
                library_arcs: 3,
                library_fits: 2,
                library_name_bytes: 6,
                table_axis_elements: 16,
                table_value_elements: 24,
                table_elements: 40,
                graph_vertices: 8,
                graph_cell_arcs: 4,
                graph_net_arcs: 8,
                graph_arcs: 12,
                hierarchy_name_bytes: 371,
            }
        );
        assert_eq!(job.progress().done, 0);
        let libs = db.snapshot().design.libs.unwrap();
        let (packed, _) = crate::delay::PackedLib::build(&libs).unwrap();
        assert!(c.table_elements as usize > packed.data.len());
        assert_eq!(packed.data.len(), 36);
    }
}
