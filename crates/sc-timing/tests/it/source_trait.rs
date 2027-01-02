//! The `TimingSource` trait needs no database tables (#117): a source made of plain vectors
//! builds a graph.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_kernel::Job;
use craft_text::glob::Pattern;
use sc_timing::Graph;
use sc_timing::delay::{ArcModel, PackedLib};
use sc_timing::graph::ArcKind;
use sc_timing::source::{
    CellModel, GraphInput, Names, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcCell,
    SrcNet, SrcPin, SrcPinRec, TimingSource,
};

/// A chain of logical-effort stages: an input, `stages` gates and an output. Pin `2 * i + 1`
/// is the input of stage `i` and `2 * i + 2` its output; pin 0 is the port, the last pin the
/// output port.
struct ToySource {
    stages: u32,
}

impl ToySource {
    fn last(&self) -> u32 {
        2 * self.stages + 1
    }
}

impl Names for ToySource {
    fn pin(&self, pin: SrcPin) -> String {
        format!("p{}", pin.0)
    }

    fn net_bit(&self, name_id: u32) -> (String, Option<i32>) {
        (format!("n{name_id}"), None)
    }
}

impl ObjectIndex for ToySource {
    fn kinds(&self) -> ObjKinds {
        ObjKinds::none().with(QueryKind::Port)
    }

    fn find(
        &self,
        kind: QueryKind,
        pattern: &Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        let mut out = Vec::new();
        if kind == QueryKind::Port {
            for p in [0, self.last()] {
                if pattern.matches(&self.pin(SrcPin(p)), budget) == Some(true) {
                    out.push(ObjRef::Port(SrcPin(p)));
                }
            }
        }
        Ok(out)
    }

    fn name(&self, obj: ObjRef) -> String {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self.pin(p),
            ObjRef::Cell(c) => format!("c{c}"),
            ObjRef::Net(n) => format!("n{n}"),
        }
    }

    fn all_names(&self, obj: ObjRef) -> Vec<String> {
        vec![self.name(obj)]
    }

    fn port_kind(&self, pin: SrcPin) -> Option<PinKind> {
        match pin.0 {
            0 => Some(PinKind::InPort),
            p if p == self.last() => Some(PinKind::OutPort),
            _ => None,
        }
    }

    fn lib_cell(&self, _cell: u32) -> Option<craft_core::id::LibCellId> {
        None
    }
}

impl TimingSource for ToySource {
    fn input(&self, _lib: &PackedLib, _job: &Job) -> Result<GraphInput, Diagnostic> {
        let mut pins = vec![SrcPinRec {
            id: SrcPin(0),
            kind: PinKind::InPort,
            cell: None,
            lib_pin: None,
        }];
        let mut cells = Vec::new();
        for i in 0..self.stages {
            cells.push(SrcCell {
                model: CellModel::Arcs(vec![(
                    0,
                    1,
                    ArcModel::Line {
                        p_ps: 4.0,
                        g_ps: 2.0,
                    },
                )]),
            });
            for (k, kind) in [(0, PinKind::CellIn), (1, PinKind::CellOut)] {
                pins.push(SrcPinRec {
                    id: SrcPin(2 * i + 1 + k),
                    kind,
                    cell: Some(i),
                    lib_pin: Some(u16::try_from(k).unwrap()),
                });
            }
        }
        pins.push(SrcPinRec {
            id: SrcPin(self.last()),
            kind: PinKind::OutPort,
            cell: None,
            lib_pin: None,
        });
        // Net `i` joins the output of stage `i - 1` (or the port) to the input of stage `i`.
        let nets = (0..=self.stages)
            .map(|i| SrcNet {
                name_id: i,
                driver: Some(SrcPin(2 * i)),
                sinks: vec![SrcPin(2 * i + 1)],
                constant: None,
            })
            .collect();
        Ok(GraphInput { pins, nets, cells })
    }

    fn objects(&self) -> &dyn ObjectIndex {
        self
    }

    fn names(&self) -> &dyn Names {
        self
    }

    fn location(&self, pin: SrcPin, _at: &sc_timing::para::Placed<'_>) -> Option<Point> {
        Some(Point {
            x: i32::try_from(pin.0).unwrap() * 10,
            y: 0,
        })
    }
}

#[test]
fn toy_source_builds_without_db() {
    let src = ToySource { stages: 4 };
    let lib = PackedLib::default();
    let job = Job::new(None);
    let input = src.input(&lib, &job).unwrap();
    let (g, diags) = Graph::build(&input, &lib, &job, src.names()).unwrap();
    assert!(diags.is_empty(), "{diags:?}");
    // The port, four gates (two pins each) and the output port: ten pins on ten levels.
    assert_eq!(g.vertices(), 10);
    assert_eq!(g.level_start, (0..=10).collect::<Vec<u32>>());
    assert_eq!(g.models.len(), 4);
    assert!(g.models.iter().all(|m| matches!(m, ArcModel::Line { .. })));
    let cell_arcs = g
        .arcs
        .kind
        .iter()
        .filter(|k| matches!(k, ArcKind::Cell(_)))
        .count();
    assert_eq!(cell_arcs, 4);
    // The source answers the questions that it names, and only those.
    let mut budget = 1000;
    let found = src
        .objects()
        .find(QueryKind::Port, &Pattern::parse("p?"), &mut budget)
        .unwrap();
    assert_eq!(found, [ObjRef::Port(SrcPin(0)), ObjRef::Port(SrcPin(9))]);
    assert!(!src.objects().kinds().contains(QueryKind::Cell));
    let snap = craft_db::Db::new().snapshot();
    let at = craft_db::DesignPlacement::new(&snap);
    assert_eq!(
        src.location(SrcPin(3), &sc_timing::para::Placed::of(&at)),
        Some(Point { x: 30, y: 0 })
    );
}
