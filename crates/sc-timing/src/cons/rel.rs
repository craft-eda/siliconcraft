//! The queries that read connectivity and attributes: `-of_objects`, `-filter`, and the
//! objects a collection joined with names holds. `-leaf` and `-segments` change nothing: the
//! flat source has leaf pins only and one net for all the segments of a net (see `topo`).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_db::constraints::{ObjSpec, Query, SrcSpan};
use sc_text::glob::Pattern;

use super::Cx;
use super::fault::fault;
use super::log::Recording;
use super::query::{HierUse, Obj, Want};
use super::topo::{FilterError, ObjAttrs, direction, holds, parse_filter};
use crate::codes::{CONNECTIVITY_REQUIRED, FILTER_ATTRIBUTE, FILTER_DEPTH, FILTER_SYNTAX};
use crate::source::{ObjRef, ObjectIndex};
use sc_api::diag::Code;

impl Cx<'_> {
    /// The diagnostic `code` for a form of a query that the timer cannot read.
    fn unread(&mut self, code: Code, what: &str, why: &str, file: u32, at: SrcSpan) {
        let loc = self.loc(file, at);
        self.diags
            .push(Diagnostic::new(code, format!("{what}: {why}")).at(loc));
    }

    /// The objects of kind `want` that `q.of_objects` lead to: the pins on a net or of a cell,
    /// the cells of pins and nets, the nets of pins and cells. `None` after a diagnostic.
    #[allow(
        clippy::too_many_lines,
        reason = "one match over the kinds of the two ends"
    )]
    pub(super) fn of_objects(
        &mut self,
        q: &Query,
        want: Want,
        file: u32,
        what: &str,
    ) -> Option<Vec<Obj>> {
        let src = self.src;
        if !src.has_topo() {
            self.unread(
                CONNECTIVITY_REQUIRED,
                what,
                "`-of_objects` needs the connectivity of the netlist, which this resolution has not got",
                file,
                q.at,
            );
            return None;
        }
        // The objects it leads from are read as nets, whatever the list around the query takes.
        // The filter of this query does not apply to them: their lookups have no guard.
        let outer = std::mem::replace(&mut self.hier_use, HierUse::Net);
        let leak = fault!(GuardOnAnchor) && q.filter.is_some();
        if leak && let Some(f) = &q.filter {
            src.begin_guard(f);
        }
        let given = self.object_list(
            &q.of_objects,
            file,
            what,
            &[&[Want::Net, Want::Cell, Want::Pin, Want::Port]],
        );
        if leak {
            src.end_guard(false);
        }
        self.hier_use = outer;
        let given = given?;
        let mut out: BTreeSet<ObjRef> = BTreeSet::new();
        for o in given {
            let Obj::Src(r) = o else {
                continue;
            };
            // What each end reads of the connectivity is written down by the read itself
            // (`Recording`): a net its pins, a pin its net, a cell its pins and their nets.
            let is_port = |p: crate::source::SrcPin| src.cell_of(p).is_none();
            match want {
                Want::Pin | Want::Port => {
                    let pins = match r {
                        ObjRef::Net(n) => src.pins_of_net(n),
                        ObjRef::Cell(c) => src.pins_of_cell(c),
                        ObjRef::Pin(p) | ObjRef::Port(p) => src
                            .net_of(p)
                            .map(|n| src.pins_of_net(n))
                            .unwrap_or_default(),
                    };
                    for p in pins {
                        let port = is_port(p);
                        if port == (want == Want::Port) {
                            out.insert(if port {
                                ObjRef::Port(p)
                            } else {
                                ObjRef::Pin(p)
                            });
                        }
                    }
                }
                Want::Cell => match r {
                    ObjRef::Cell(c) => {
                        out.insert(ObjRef::Cell(c));
                    }
                    ObjRef::Pin(p) => {
                        out.extend(src.cell_of(p).map(ObjRef::Cell));
                    }
                    ObjRef::Port(_) => {}
                    ObjRef::Net(n) => {
                        out.extend(
                            src.pins_of_net(n)
                                .into_iter()
                                .filter_map(|p| src.cell_of(p))
                                .map(ObjRef::Cell),
                        );
                    }
                },
                Want::Net => match r {
                    ObjRef::Net(n) => {
                        out.insert(ObjRef::Net(n));
                    }
                    ObjRef::Pin(p) | ObjRef::Port(p) => {
                        out.extend(src.net_of(p).map(ObjRef::Net));
                    }
                    ObjRef::Cell(c) => {
                        out.extend(
                            src.pins_of_cell(c)
                                .into_iter()
                                .filter_map(|p| src.net_of_cell_pin(p))
                                .map(ObjRef::Net),
                        );
                    }
                },
                Want::Clock | Want::Design => {}
            }
        }
        let mut found: Vec<Obj> = out.into_iter().map(Obj::Src).collect();
        if !q.patterns.is_empty() {
            let pats: Vec<Pattern> = q.patterns.iter().map(|p| Pattern::parse(p)).collect();
            let mut kept = Vec::new();
            for o in found {
                let Obj::Src(r) = o else { continue };
                let mut hit = false;
                for n in self.src.all_names(r) {
                    for p in &pats {
                        let Some(h) = p.matches(&n, &mut self.budget) else {
                            self.budget_spent(p.as_str(), file, q.at);
                            return None;
                        };
                        hit |= h;
                    }
                }
                if hit {
                    kept.push(o);
                }
            }
            found = kept;
        }
        Some(found)
    }

    /// The objects that stay when `filter` holds.
    pub(super) fn filter_objects(
        &mut self,
        objs: Vec<Obj>,
        filter: &str,
        file: u32,
        what: &str,
        at: SrcSpan,
    ) -> Option<Vec<Obj>> {
        let f = match parse_filter(filter) {
            Ok(f) => f,
            Err(e) => {
                let code = match e {
                    FilterError::Syntax(_) => FILTER_SYNTAX,
                    FilterError::Attribute(_) => FILTER_ATTRIBUTE,
                    FilterError::Depth => FILTER_DEPTH,
                };
                self.unread(code, what, &format!("`-filter` `{filter}`: {e}"), file, at);
                return None;
            }
        };
        let src = self.src;
        if !src.has_topo() {
            self.unread(
                CONNECTIVITY_REQUIRED,
                what,
                "`-filter` needs the connectivity of the netlist, which this resolution has not got",
                file,
                at,
            );
            return None;
        }
        if self.seq_cells.is_none() {
            self.seq_cells = Some(src.register_cells());
        }
        let seq_cells = self.seq_cells.take();
        let seq = seq_cells.as_ref();
        let mut kept = Vec::new();
        self.budget_over = false;
        for o in objs {
            if self.budget_over {
                break;
            }
            let attrs = ResAttrs { o, src, seq };
            match holds(&f, &attrs, &mut self.budget) {
                Ok(Some(true)) => kept.push(o),
                Ok(Some(false)) => {}
                Ok(None) => self.budget_over = true,
                Err(e) => {
                    self.seq_cells = seq_cells;
                    self.unread(
                        FILTER_ATTRIBUTE,
                        what,
                        &format!("`-filter` `{filter}`: {e}"),
                        file,
                        at,
                    );
                    return None;
                }
            }
        }
        self.seq_cells = seq_cells;
        if self.budget_over {
            self.budget_spent(filter, file, at);
            return None;
        }
        Some(kept)
    }

    /// The objects of `q.objects`, the collection joined with names, of the kinds `tiers`
    /// name.
    pub(super) fn joined_objects(
        &mut self,
        specs: &[ObjSpec],
        file: u32,
        what: &str,
        tiers: &[&[Want]],
    ) -> Option<Vec<Obj>> {
        let outer = std::mem::replace(&mut self.hier_use, HierUse::Net);
        let out = self.object_list(specs, file, what, tiers);
        self.hier_use = outer;
        out
    }
}

/// The attributes of an object of the resolution, read from the recording view: the pin kind,
/// the cell of a pin and the name are fixed for the object, so they are no reads of the log.
struct ResAttrs<'x, 'y> {
    o: Obj,
    src: &'x Recording<'y>,
    seq: Option<&'x BTreeSet<u32>>,
}

impl ResAttrs<'_, '_> {
    fn netlist_object(&self) -> Result<ObjRef, String> {
        match self.o {
            Obj::Src(r) => Ok(r),
            _ => Err("only netlist objects have attributes".to_owned()),
        }
    }
}

impl ObjAttrs for ResAttrs<'_, '_> {
    fn pin_direction(&self) -> Result<&'static str, String> {
        match self.netlist_object()? {
            ObjRef::Pin(p) | ObjRef::Port(p) => {
                Ok(self.src.pin_kind(p).map(direction).unwrap_or_default())
            }
            _ => Err("`pin_direction` is an attribute of pins".to_owned()),
        }
    }

    fn is_sequential(&self) -> Result<bool, String> {
        let cell = match self.netlist_object()? {
            ObjRef::Cell(c) => Some(c),
            ObjRef::Pin(p) => self.src.cell_of(p),
            ObjRef::Port(_) => None,
            ObjRef::Net(_) => {
                return Err("`is_sequential` is an attribute of cells and pins".to_owned());
            }
        };
        Ok(cell.is_some_and(|c| self.seq.is_some_and(|s| s.contains(&c))))
    }

    fn full_name(&self) -> Result<String, String> {
        Ok(self.src.name(self.netlist_object()?))
    }
}
