//! The queries that read connectivity and attributes: `-of_objects`, `-filter`, and the
//! objects a collection joined with names holds. `-leaf` and `-segments` change nothing: the
//! flat source has leaf pins only and one net for all the segments of a net (see `topo`).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_db::constraints::{ObjSpec, Query, SrcSpan};
use sc_text::glob::Pattern;

use super::Cx;
use super::query::{HierUse, Obj, Want};
use super::topo::{Filter, FilterError, Op, Topo, direction, parse_filter};
use crate::codes::{CONNECTIVITY_REQUIRED, FILTER_ATTRIBUTE, FILTER_DEPTH, FILTER_SYNTAX};
use crate::source::{ObjRef, PinKind, QueryKind};
use sc_api::diag::Code;
use std::rc::Rc;

impl<'a> Cx<'a> {
    /// The diagnostic `code` for a form of a query that the timer cannot read.
    fn unread(&mut self, code: Code, what: &str, why: &str, file: u32, at: SrcSpan) {
        let loc = self.loc(file, at);
        self.diags
            .push(Diagnostic::new(code, format!("{what}: {why}")).at(loc));
    }

    /// The connectivity of the flat source, made once for the resolution. `None` when the
    /// resolution has not got the source.
    pub(super) fn topo_index(&mut self) -> Option<Rc<Topo<'a>>> {
        let input = self.topo?;
        Some(Rc::clone(
            self.topo_ix
                .get_or_insert_with(|| Rc::new(Topo::new(input))),
        ))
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
        let Some(topo) = self.topo_index() else {
            self.unread(
                CONNECTIVITY_REQUIRED,
                what,
                "`-of_objects` needs the connectivity of the netlist, which this resolution has not got",
                file,
                q.at,
            );
            return None;
        };
        self.relational = true;
        // The objects it leads from are read as nets, whatever the list around the query takes.
        let outer = std::mem::replace(&mut self.hier_use, HierUse::Net);
        let given = self.object_list(
            &q.of_objects,
            file,
            what,
            &[&[Want::Net, Want::Cell, Want::Pin, Want::Port]],
        );
        self.hier_use = outer;
        let given = given?;
        let mut out: BTreeSet<ObjRef> = BTreeSet::new();
        for o in given {
            let Obj::Src(r) = o else {
                continue;
            };
            // The pins an object stands for: a net its pins, a cell its pins, a pin and a port
            // the pins of their net.
            let pins = |topo: &Topo<'_>| match r {
                ObjRef::Net(n) => topo.pins_of_net(n),
                ObjRef::Cell(c) => topo.pins_of_cell(c),
                ObjRef::Pin(p) | ObjRef::Port(p) => topo
                    .net_of(p)
                    .map(|n| topo.pins_of_net(n))
                    .unwrap_or_default(),
            };
            match want {
                Want::Pin | Want::Port => {
                    for p in pins(&topo) {
                        let port = topo.cell_of(p).is_none();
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
                        out.extend(topo.cell_of(p).map(ObjRef::Cell));
                    }
                    ObjRef::Port(_) => {}
                    ObjRef::Net(_) => {
                        out.extend(
                            pins(&topo)
                                .into_iter()
                                .filter_map(|p| topo.cell_of(p))
                                .map(ObjRef::Cell),
                        );
                    }
                },
                Want::Net => match r {
                    ObjRef::Net(n) => {
                        out.insert(ObjRef::Net(n));
                    }
                    ObjRef::Pin(p) | ObjRef::Port(p) => {
                        out.extend(topo.net_of(p).map(ObjRef::Net));
                    }
                    ObjRef::Cell(c) => {
                        out.extend(
                            topo.pins_of_cell(c)
                                .into_iter()
                                .filter_map(|p| topo.net_of(p))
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
        let Some(topo) = self.topo_index() else {
            self.unread(
                CONNECTIVITY_REQUIRED,
                what,
                "`-filter` needs the connectivity of the netlist, which this resolution has not got",
                file,
                at,
            );
            return None;
        };
        self.relational = true;
        if self.seq_cells.is_none() {
            let mut budget = u64::MAX;
            let found = self
                .src
                .find(QueryKind::Register, &Pattern::parse("*"), &mut budget)
                .unwrap_or_default();
            self.seq_cells = Some(
                found
                    .into_iter()
                    .filter_map(|o| match o {
                        ObjRef::Cell(c) => Some(c),
                        _ => None,
                    })
                    .collect(),
            );
        }
        let mut kept = Vec::new();
        self.budget_over = false;
        for o in objs {
            if self.budget_over {
                break;
            }
            match self.holds(&f, o, &topo) {
                Ok(true) => kept.push(o),
                Ok(false) => {}
                Err(e) => {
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
        if self.budget_over {
            self.budget_spent(filter, file, at);
            return None;
        }
        Some(kept)
    }

    fn holds(&mut self, f: &Filter, o: Obj, topo: &Topo<'_>) -> Result<bool, String> {
        match f {
            Filter::And(a, b) => Ok(self.holds(a, o, topo)? && self.holds(b, o, topo)?),
            Filter::Or(a, b) => Ok(self.holds(a, o, topo)? || self.holds(b, o, topo)?),
            Filter::Flag(name, negate) => {
                let v = match name.as_str() {
                    "is_sequential" => self.is_sequential(o, topo)?,
                    other => return Err(format!("`{other}` is not a flag")),
                };
                Ok(v != *negate)
            }
            Filter::Cmp(name, op, value) => {
                let Obj::Src(r) = o else {
                    return Err("only netlist objects have attributes".to_owned());
                };
                let text = match name.as_str() {
                    "pin_direction" => match r {
                        ObjRef::Pin(p) | ObjRef::Port(p) => topo
                            .kind(p)
                            .map(|k: PinKind| direction(k).to_owned())
                            .unwrap_or_default(),
                        _ => return Err("`pin_direction` is an attribute of pins".to_owned()),
                    },
                    "is_sequential" => self.is_sequential(o, topo)?.to_string(),
                    "full_name" => self.src.name(r),
                    "name" => {
                        let n = self.src.name(r);
                        sc_core::hier_name::split_leaf(&n).1.to_owned()
                    }
                    other => return Err(format!("the attribute `{other}` is not read")),
                };
                Ok(match op {
                    Op::Eq => text == *value,
                    Op::Ne => text != *value,
                    Op::Glob => Pattern::parse(value)
                        .matches(&text, &mut self.budget)
                        .unwrap_or_else(|| {
                            self.budget_over = true;
                            false
                        }),
                })
            }
        }
    }

    fn is_sequential(&self, o: Obj, topo: &Topo<'_>) -> Result<bool, String> {
        let Obj::Src(r) = o else {
            return Err("only netlist objects have attributes".to_owned());
        };
        let cell = match r {
            ObjRef::Cell(c) => Some(c),
            ObjRef::Pin(p) => topo.cell_of(p),
            ObjRef::Port(_) => None,
            ObjRef::Net(_) => {
                return Err("`is_sequential` is an attribute of cells and pins".to_owned());
            }
        };
        Ok(cell.is_some_and(|c| self.seq_cells.as_ref().is_some_and(|s| s.contains(&c))))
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
