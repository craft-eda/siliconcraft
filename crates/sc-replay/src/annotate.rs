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
        let rows: Vec<Option<Row>> = sc_kernel::map_range(nl.nets.len(), |n| {
            let c = self.net(n)?;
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
