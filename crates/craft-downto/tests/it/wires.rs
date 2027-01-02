//! Generated hierarchies of pad wires: ports in parts, records, signals joined to ports, and cells
//! with pins on them, against a model that joins the elements of the port maps.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "test code")]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::generated::Gen;
use crate::pads::{built, entity, lines};
use crate::word::print;

/// One element of a port: the name of its port in the Word IR with the bit there, and its name
/// in VHDL.
#[derive(Clone)]
struct Element {
    port: (String, usize),
    name: String,
}

/// A port, or a part of one, that is a vector or one element.
#[derive(Clone)]
struct Part {
    name: String,
    is_vector: bool,
    /// From the left.
    elements: Vec<Element>,
}

impl Part {
    fn new(name: &str, len: usize, low: usize, falls: bool) -> Self {
        let of = |place: usize| {
            let index = low + if falls { len - 1 - place } else { place };
            Element {
                port: (name.to_owned(), len - 1 - place),
                name: format!("{name}({index})"),
            }
        };
        Self {
            name: name.to_owned(),
            is_vector: true,
            elements: (0..len).map(of).collect(),
        }
    }

    fn single(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            is_vector: false,
            elements: vec![Element {
                port: (name.to_owned(), 0),
                name: name.to_owned(),
            }],
        }
    }
}

/// A unit of a generated hierarchy.
struct Unit {
    parts: Vec<Part>,
    below: Vec<Inner>,
}

/// An instance: its label, the unit in it (`None` for a cell), and what each element of its ports
/// is on.
type Inner = (String, Option<usize>, Vec<(Element, Node)>);

/// A wire in a unit: an element of a port, or a wire without one.
type Node = (String, usize);

/// Sets of names that grow together.
#[derive(Default)]
struct Sets {
    of: BTreeMap<String, usize>,
    up: Vec<usize>,
}

impl Sets {
    fn find(&mut self, name: &str) -> usize {
        let next = self.up.len();
        let mut at = *self.of.entry(name.to_owned()).or_insert(next);
        if at == next {
            self.up.push(next);
        }
        while self.up[at] != at {
            at = self.up[at];
        }
        at
    }

    fn join(&mut self, a: &str, b: &str) {
        let (a, b) = (self.find(a), self.find(b));
        self.up[a] = b;
    }

    /// The sets of the bits of the top and the pins of cells.
    fn all(mut self) -> Vec<Vec<String>> {
        let names: Vec<String> = self.of.keys().cloned().collect();
        let mut all: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for name in names {
            if name.starts_with("|p") || name.contains("|IO|") {
                let set = self.find(&name);
                all.entry(set).or_default().push(name);
            }
        }
        let mut all: Vec<_> = all.into_values().collect();
        all.sort();
        all
    }
}

fn model(units: &[Unit], of: usize, path: &str, sets: &mut Sets) {
    for part in &units[of].parts {
        for Element { port: (p, i), .. } in &part.elements {
            sets.find(&format!("{path}|{p}|{i}"));
        }
    }
    for (label, inner, pins) in &units[of].below {
        let below = format!("{path}/{label}");
        for (pin, (wire, i)) in pins {
            let (p, k) = &pin.port;
            sets.join(&format!("{path}|{wire}|{i}"), &format!("{below}|{p}|{k}"));
        }
        if let Some(inner) = inner {
            model(units, *inner, &below, sets);
        }
    }
}

/// The wires of the module `name` at `path`, read from the text of the Word IR.
fn flat(all: &[String], name: &str, path: &str, sets: &mut Sets) {
    let head = format!("module \"{name}\" {{");
    let Some(from) = all.iter().position(|l| *l == head) else {
        return;
    };
    let own: Vec<&str> = (all[from + 1..].iter())
        .take_while(|l| *l != "}")
        .map(String::as_str)
        .collect();
    let quoted = |text: &str| {
        text.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    };
    for line in &own {
        if line.contains("inst \"") {
            let names: Vec<String> = quoted(line);
            flat(all, &names[0], &format!("{path}/{}", names[1]), sets);
        } else if let Some((port, width)) = line
            .strip_prefix("inout \"")
            .and_then(|l| l.rsplit_once(" : i"))
        {
            for i in 0..width.parse().unwrap() {
                sets.find(&format!("{path}|{}|{i}", port.split('"').next().unwrap()));
            }
        } else if let Some(line) = line.strip_prefix("attach ") {
            let members = line.split_once(' ').unwrap().1;
            let mut first: Option<(String, usize, usize)> = None;
            for member in members.split(", ") {
                let names: Vec<String> = quoted(member);
                let (low, high) = member.rsplit_once(' ').unwrap().1.split_once("..").unwrap();
                let (low, high): (usize, usize) = (low.parse().unwrap(), high.parse().unwrap());
                let prefix = if member.starts_with("port") {
                    format!("{path}|{}", names[0])
                } else {
                    format!("{path}/{}|{}", names[0], names[1])
                };
                let (to, from, len) =
                    first.get_or_insert_with(|| (prefix.clone(), low, high - low));
                assert_eq!(*len, high - low, "{line}");
                for i in 0..*len {
                    sets.join(
                        &format!("{to}|{}", *from + i),
                        &format!("{prefix}|{}", low + i),
                    );
                }
            }
        }
    }
}

fn below(random: &mut Gen, n: usize) -> usize {
    usize::try_from(random.below(u64::try_from(n).unwrap())).unwrap()
}

/// The ports of a unit, in VHDL and as their parts.
fn ports(random: &mut Gen) -> (String, Vec<Part>) {
    let (mut clause, mut parts) = (Vec::new(), Vec::new());
    for i in 0..=below(random, 3) {
        let port = format!("p{i}");
        let ty = match below(random, 4) {
            0 => {
                parts.push(Part::single(&port));
                "std_logic".to_owned()
            }
            1 => {
                parts.push(Part::new(&format!("{port}.f"), 2, 0, false));
                parts.push(Part::single(&format!("{port}.g")));
                parts.push(Part::new(&format!("{port}.h"), 3, 1, true));
                "work.p.pair".to_owned()
            }
            _ => {
                let (len, low) = (1 + below(random, 5), below(random, 4));
                let falls = below(random, 2) == 0;
                parts.push(Part::new(&port, len, low, falls));
                let high = low + len - 1;
                if falls {
                    format!("std_logic_vector({high} downto {low})")
                } else {
                    format!("std_logic_vector({low} to {high})")
                }
            }
        };
        clause.push(format!("{port} : inout {ty}"));
    }
    (clause.join("; "), parts)
}

/// A unit that uses those before it, with its text.
fn unit(random: &mut Gen, units: &[Unit], name: &str) -> (Unit, String) {
    let (clause, parts) = ports(random);
    let (mut declarations, mut statements) = (String::new(), Vec::new());
    // Each port and wire with the signal that stands for it in the port maps, which is itself or
    // one that an assignment joins to it.
    let mut usable: Vec<(Part, Part)> = parts.iter().map(|p| (p.clone(), p.clone())).collect();
    for i in 0..below(random, 3) {
        let wire = format!("w{i}");
        let (len, falls) = (1 + below(random, 3), below(random, 2) == 0);
        let (left, direction, right) = if falls {
            (len, "downto", 1)
        } else {
            (1, "to", len)
        };
        let _ = write!(
            declarations,
            "signal {wire} : std_logic_vector({left} {direction} {right}); "
        );
        let part = Part::new(&wire, len, 1, falls);
        usable.push((part.clone(), part));
    }
    for i in 0..below(random, 3) {
        // A wire without a port can be on no pad in a part, and then it is not joined (RTL0282).
        let at = below(random, parts.len());
        let used = &usable[at].1;
        let wire = format!("j{i}");
        let len = used.elements.len();
        let part = if used.is_vector {
            let _ = write!(
                declarations,
                "signal {wire} : std_logic_vector({len} downto 1); "
            );
            Part::new(&wire, len, 1, true)
        } else {
            let _ = write!(declarations, "signal {wire} : std_logic; ");
            Part::single(&wire)
        };
        statements.push(format!("{wire} <= {};", used.name));
        usable[at].1 = part;
    }
    let mut all = Vec::new();
    for i in 0..=below(random, 4) {
        let inner = (below(random, 4) > 0 && !units.is_empty()).then(|| below(random, units.len()));
        let pin = [Part::single("IO")];
        let pins = inner.map_or(&pin[..], |u| &units[u].parts);
        let (mut map, mut nodes) = (Vec::new(), Vec::new());
        for part in pins {
            let (of, used) = &usable[below(random, usable.len())];
            if part.is_vector && used.is_vector && part.elements.len() == used.elements.len() {
                map.push(format!("{} => {}", part.name, used.name));
                let pairs = part.elements.iter().zip(&of.elements);
                nodes.extend(pairs.map(|(pin, to)| (pin.clone(), to.port.clone())));
                continue;
            }
            for pin in &part.elements {
                let (of, used) = &usable[below(random, usable.len())];
                let at = below(random, of.elements.len());
                map.push(format!("{} => {}", pin.name, used.elements[at].name));
                nodes.push((pin.clone(), of.elements[at].port.clone()));
            }
        }
        let label = format!("u{i}");
        let what = if let Some(u) = inner {
            format!("entity work.e{u}")
        } else {
            map.push("Y => open".to_owned());
            "PAD".to_owned()
        };
        statements.push(format!("{label} : {what} port map ({});", map.join(", ")));
        all.push((label, inner, nodes));
    }
    for i in (1..statements.len()).rev() {
        let other = below(random, i + 1);
        statements.swap(i, other);
    }
    let text = entity(name, &clause, &declarations, &statements.join("\n"));
    (Unit { parts, below: all }, text)
}

/// The bits of the ports of the top and the pins of the cells that are on one wire are those of
/// a model that joins the elements of the port maps and assignments.
#[test]
fn a_generated_hierarchy_has_the_wires_of_its_model() {
    for seed in 0..100 {
        let mut random = Gen { state: seed };
        let mut text = "library ieee; use ieee.std_logic_1164.all; package p is type pair is
            record f : std_logic_vector(0 to 1); g : std_logic; h : std_logic_vector(3 downto 1);
            end record; end;\n"
            .to_owned();
        let mut units = Vec::new();
        let count = 2 + below(&mut random, 4);
        for i in 0..count {
            let name = if i + 1 == count {
                "t".to_owned()
            } else {
                format!("e{i}")
            };
            let (unit, own) = unit(&mut random, &units, &name);
            text += &own;
            units.push(unit);
        }
        let found = built(&text);
        let (mut want, mut got) = (Sets::default(), Sets::default());
        model(&units, units.len() - 1, "", &mut want);
        flat(&lines(&found.ir), "t", "", &mut got);
        assert_eq!(
            got.all(),
            want.all(),
            "seed {seed}\n{text}\n{}",
            print(&found.ir)
        );
    }
}
