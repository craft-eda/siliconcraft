//! The facts about nets that the lookup of the constraints reads: whether a net is a constant,
//! and whether a pin reads it. The graph answers them, and so does a [`GraphInput`] on its own,
//! so that a lookup needs no timing graph (`cons::clock_sources`).

use crate::delay::PackedLib;
use crate::graph::Graph;
use crate::graph::build::net_tie;
use crate::source::{GraphInput, SrcPin};

/// What the lookup reads of the nets of a design, by the index of the net in
/// [`GraphInput::nets`].
pub trait LookupNets {
    /// Whether the design has the net `net`.
    fn has_net(&self, net: u32) -> bool;
    /// Whether the net is a constant: tied to 0 or 1, or driven by the output of a tie cell
    /// (the rule of [`Graph::build`]). `false` for a net the design does not have.
    fn tie(&self, net: u32) -> bool;
    /// Whether `pin` reads the net.
    fn has_sink(&self, net: u32, pin: SrcPin) -> bool;
}

impl LookupNets for Graph {
    fn has_net(&self, net: u32) -> bool {
        (net as usize) < self.nets.sinks.rows()
    }

    fn tie(&self, net: u32) -> bool {
        self.nets.tie.get(net as usize).copied().unwrap_or(false)
    }

    fn has_sink(&self, net: u32, pin: SrcPin) -> bool {
        self.has_net(net)
            && self
                .vertex(pin)
                .is_some_and(|v| self.nets.sinks.row(net as usize).binary_search(&v).is_ok())
    }
}

/// The nets of a [`GraphInput`], read as the graph made of it would answer. It builds nothing:
/// each answer is one lookup in the input. Memory: none of its own.
#[derive(Clone, Copy)]
pub struct InputNets<'a> {
    input: &'a GraphInput,
    lib: &'a PackedLib,
}

impl<'a> InputNets<'a> {
    /// The view of `input`, whose tie cells `lib` knows.
    #[must_use]
    pub fn new(input: &'a GraphInput, lib: &'a PackedLib) -> Self {
        InputNets { input, lib }
    }
}

impl LookupNets for InputNets<'_> {
    fn has_net(&self, net: u32) -> bool {
        (net as usize) < self.input.nets.len()
    }

    fn tie(&self, net: u32) -> bool {
        let Some(n) = self.input.nets.get(net as usize) else {
            return false;
        };
        // The pins of an input are in strictly ascending order of ID.
        let driver = n.driver.and_then(|d| {
            self.input
                .pins
                .binary_search_by_key(&d.0, |r| r.id.0)
                .ok()
                .map(|i| &self.input.pins[i])
        });
        net_tie(n, driver, &self.input.cells, self.lib).0
    }

    fn has_sink(&self, net: u32, pin: SrcPin) -> bool {
        // The sinks of a net are in ascending ID order.
        self.input
            .nets
            .get(net as usize)
            .is_some_and(|n| n.sinks.binary_search(&pin).is_ok())
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "short names for the pins of a small design"
)]
mod tests {
    use craft_db::library::{DelayKind, FnVar, Function, PinDirection, Thresholds};
    use craft_kernel::Job;

    use super::{InputNets, LookupNets};
    use crate::delay::PackedLib;
    use crate::delay::testlib::{a_y, library, master, pin, set};
    use crate::graph::Graph;
    use crate::source::{CellModel, PinKind, SrcCell, SrcPin};
    use crate::testdb::Toy;

    /// The view of an input answers as the graph built from it, and the tie rule is the one of
    /// the build: a net tied in the design and the output of a tie cell are constants, the
    /// output of a buffer is not.
    #[test]
    fn the_view_of_an_input_answers_as_the_graph_does() {
        let mut tie = master(
            "TIE",
            vec![pin("Y", PinDirection::Output, 0.0, None, None)],
            vec![],
        );
        tie.pins[0].function = Some(Function::TruthTable {
            vars: Vec::<FnVar>::new(),
            bits: 1,
        });
        let buf = master("BUF", a_y(1.0), vec![]);
        let libs = set(vec![library(
            "lib",
            DelayKind::Liberty,
            Thresholds::default(),
            vec![buf, tie],
        )]);
        let lib = PackedLib::build(&libs).unwrap().0;
        let mut t = Toy::default();
        for name in ["BUF", "TIE"] {
            t.input.cells.push(SrcCell {
                model: CellModel::Lib(libs.cell(name).unwrap()),
            });
        }
        let i = t.in_port("i");
        let buf_a = t.add_pin("b/A", PinKind::CellIn, Some((0, 0)));
        let buf_y = t.add_pin("b/Y", PinKind::CellOut, Some((0, 1)));
        let tie_y = t.add_pin("t/Y", PinKind::CellOut, Some((1, 0)));
        let o = t.out_port("o");
        let p = t.out_port("p");
        let q = t.out_port("q");
        t.add_net("n_in", Some(i), &[buf_a]);
        t.add_net("n_buf", Some(buf_y), &[o]);
        t.add_net("n_tie", Some(tie_y), &[p]);
        t.add_net("n_tied", None, &[q]);
        t.input.nets[3].constant = Some(false);
        let (g, _) = Graph::build(&t.input, &lib, &Job::new(None), &t).unwrap();
        let view = InputNets::new(&t.input, &lib);
        let ties: Vec<bool> = (0..5).map(|n| view.tie(n)).collect();
        assert_eq!(ties, [false, false, true, true, false]);
        for n in 0..5 {
            assert_eq!(view.has_net(n), g.has_net(n), "net {n}");
            assert_eq!(view.tie(n), g.tie(n), "net {n}");
            for pin in 0..8 {
                assert_eq!(
                    view.has_sink(n, SrcPin(pin)),
                    g.has_sink(n, SrcPin(pin)),
                    "net {n} pin {pin}"
                );
            }
        }
        assert!(view.has_sink(1, o) && !view.has_sink(1, p));
        assert!(view.has_net(3) && !view.has_net(4));
    }
}
