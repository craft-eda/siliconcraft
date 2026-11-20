//! The annotation a replay stores in the design.

use sc_api::diag::Diagnostic;
use sc_power::annotation::{
    Annotation, AnnotationSource, DesignNets, Row, SourceKind, fingerprint,
};

use crate::netlist::Netlist;
use crate::run::Replay;

impl Replay {
    /// The annotation of the simulated nets: the density is the toggles over the duration of the
    /// replay in ns, the probability the cycles at 1 over the cycles. Rows are made in parallel
    /// and are in net order.
    ///
    /// # Errors
    /// `PWR0104` for a design with a module of more than one instance, as the names
    /// of its nets are ambiguous.
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts of cycles and toggles are far below 2^52"
    )]
    pub fn annotation(
        &self,
        nl: &Netlist<'_>,
        file: &str,
        scope: &str,
    ) -> Result<Annotation, Diagnostic> {
        let nets = DesignNets::of_source(nl.design, SourceKind::Replay)?;
        let fp = fingerprint(nl.design, &nets);
        let duration = self.duration_ticks();
        let ns = duration * self.tick_fs as f64 / 1e6;
        let cycles = self.cycles as f64;
        // The clock port nets are no simulated nets: a clock changes twice in a cycle, which a
        // sample per cycle does not see. They take the period of the trace (two toggles per
        // period, half of the time at 1), so that the clock nets and the data densities of the
        // activity share one time base.
        let clock_density = 2.0 * self.cycles as f64 / ns;
        let rows: Vec<Option<Row>> = sc_kernel::map_range(nl.nets.len(), |n| {
            let Some(c) = self.net(n) else {
                return u32::try_from(n)
                    .ok()
                    .filter(|n| self.clock_nets.binary_search(n).is_ok())
                    .map(|_| Row {
                        net: nl.net_name(n),
                        density: clock_density,
                        prob: 0.5,
                        ig: 0.0,
                        tg: 0.0,
                        txz: 0.0,
                        exc: 0.0,
                    });
            };
            Some(Row {
                net: nl.net_name(n),
                density: c.toggles as f64 / ns,
                prob: c.ones as f64 / cycles,
                ig: 0.0,
                tg: 0.0,
                txz: 0.0,
                exc: 0.0,
            })
        });
        let rows: Vec<Row> = rows.into_iter().flatten().collect();
        Ok(Annotation::new(
            &AnnotationSource {
                kind: SourceKind::Replay,
                file,
                scope,
                design: "",
                fingerprint: &fp,
                duration,
                unit_fs: self.tick_fs,
                design_nets: nets.len() as u64,
            },
            &rows,
        )
        .with_cells(&self.cell_rows(nl)?))
    }
}
