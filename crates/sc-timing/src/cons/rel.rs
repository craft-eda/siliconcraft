//! The queries that read connectivity and attributes: `-of_objects`, `-filter`, and the
//! objects a collection joined with names holds. `-leaf` and `-segments` change nothing: the
//! flat source has leaf pins only and one net for all the segments of a net (see `topo`).

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_db::constraints::{ObjSpec, Query, SrcSpan};
use craft_text::glob::Pattern;

use super::Cx;
use super::fault::fault;
use super::log::Recording;
use super::query::{HierUse, Obj, Want};
use super::topo::{self, FilterError, ObjAttrs, direction, holds, parse_filter};
use crate::codes::{CONNECTIVITY_REQUIRED, FILTER_ATTRIBUTE, FILTER_DEPTH, FILTER_SYNTAX};
use crate::source::{ObjRef, ObjectIndex};
use craft_api::diag::Code;

/// Objects a filter is judged on at a time in one task: a task is of the order of a millisecond,
/// and the cut never depends on the thread count.
const FILTER_CHUNK: usize = craft_kernel::GRAIN;

/// The filters of this process that were judged in chunks, for the tests.
#[cfg(test)]
pub(super) static CHUNKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The objects the chunks of a filter judged in this process, for the tests.
#[cfg(test)]
pub(super) static JUDGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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
        self.budget_over = false;
        if let Some(kept) = self.filter_in_chunks(&objs, &f, seq) {
            self.seq_cells = seq_cells;
            return Some(kept);
        }
        let mut kept = Vec::new();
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

    /// The objects of `objs` that `f` keeps, judged in parallel over chunks of the list. The
    /// answer is that of the serial loop of [`Cx::filter_objects`], or `None` when the serial
    /// loop must give it: a list too short to split, an attribute the objects have not (a
    /// diagnostic) or more glob steps than the budget has (the loop reports where it ran out).
    ///
    /// Every object is judged on its own and a judgment reads nothing and writes nothing but its
    /// steps, so the chunks, cut by [`FILTER_CHUNK`] and never by the thread count, are
    /// independent; the kept objects are joined in chunk order and the steps summed, so the
    /// result and the budget left are the same at any thread count. Memory: the kept objects of
    /// every chunk, at most the list itself, and the filter and the source are shared.
    fn filter_in_chunks(
        &mut self,
        objs: &[Obj],
        f: &topo::Filter,
        seq: Option<&BTreeSet<u32>>,
    ) -> Option<Vec<Obj>> {
        if objs.len() < 2 * FILTER_CHUNK {
            return None;
        }
        let src = self.src;
        let chunks = objs.len().div_ceil(FILTER_CHUNK);
        // The steps left of the budget, shared by the chunks: an object takes its steps off it
        // when it is judged, and an object that costs more than what is left (so the whole
        // filter costs more than the budget: the steps taken off are a part of the total)
        // stops every chunk. The serial loop then reports where the budget ran out. The values
        // only decide when work stops early, never the answer: a chunk that is cut gives
        // `None`, which is the answer of the serial loop, and a list that fits is judged whole.
        // Work past the budget is bounded by one object per running chunk.
        let remaining = std::sync::atomic::AtomicU64::new(self.budget);
        let stop = std::sync::atomic::AtomicBool::new(false);
        let unbounded = fault!(ChunksUnbounded) || fault!(ChunksIgnoreBudget);
        let parts: Vec<Option<(Vec<Obj>, u64)>> = craft_kernel::map_range(chunks, |c| {
            use std::sync::atomic::Ordering::Relaxed;
            let mut spent = 0_u64;
            let mut kept = Vec::new();
            for &o in &objs[c * FILTER_CHUNK..objs.len().min((c + 1) * FILTER_CHUNK)] {
                if !unbounded && stop.load(Relaxed) {
                    return None;
                }
                let mut left = if unbounded {
                    u64::MAX
                } else {
                    remaining.load(Relaxed)
                };
                let had = left;
                let attrs = ResAttrs { o, src, seq };
                #[cfg(test)]
                JUDGED.fetch_add(1, Relaxed);
                match holds(f, &attrs, &mut left) {
                    Ok(Some(true)) => kept.push(o),
                    Ok(Some(false)) => {}
                    Ok(None) | Err(_) => {
                        stop.store(true, Relaxed);
                        return None;
                    }
                }
                let steps = had - left;
                spent += steps;
                if !unbounded {
                    let _ =
                        remaining.try_update(Relaxed, Relaxed, |r| Some(r.saturating_sub(steps)));
                }
            }
            Some((kept, spent))
        });
        let mut total = 0_u64;
        let mut kept = Vec::new();
        for part in parts {
            let (k, steps) = part?;
            total = total.saturating_add(steps);
            kept.extend(k);
        }
        if total > self.budget && !fault!(ChunksIgnoreBudget) {
            return None;
        }
        self.budget = self.budget.saturating_sub(total);
        #[cfg(test)]
        CHUNKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
