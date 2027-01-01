//! A clock that is one bit of an input port of the top.
//!
//! A clock of the run is an input port of one bit. A design can have its clock in a wider port, as a member of a
//! packed struct: `input tag_s tag_i`, with the clock `tag_i.clk`. The run names it by its position in the
//! port, `tag_i[2]`, where bit 0 is the least significant bit whatever range the port declares, as it is for
//! the pairs of the ports. [`split`] then cuts the port of the model into ports of one bit, `tag_i[0]`, `tag_i[1]`
//! and so on, and their concatenation drives the signal of the port. No other signal changes, and every value of
//! the port is a value of its bits, so the model is the same design under another list of inputs. The
//! clock is a port like any other from here on, and the bits beside it are data. Both designs of a run are cut in the
//! same way, so their inputs are paired bit by bit as before.
//!
//! A port with the whole text as its name comes first, in either design, and a port is cut in both designs or in
//! none. A name that is neither a port nor a bit of one in both stays as it is, and the check of the clocks
//! refuses it (`EQV0319`). Cost: the ports and the bits of the ports that are cut.

use std::collections::BTreeSet;

use crate::ir::{DeclName, Dir, Model, NamePiece, Node, Op, Port, Sig, SigId};
use crate::name::Selector;
use crate::seq::ClockSpec;

/// The port and the bit that `text` names as `port[bit]`.
fn bit_of(text: &str) -> Option<(&str, u32)> {
    let (port, bit) = text.strip_suffix(']')?.rsplit_once('[')?;
    let number: u32 = bit.parse().ok()?;
    // One text for each bit: no sign and no leading zero.
    (number.to_string() == bit && !port.is_empty()).then_some((port, number))
}

/// The name of bit `bit` of the port with the key `port`: its key is `port[bit]`.
fn bit_name(port: &str, bit: u32) -> DeclName {
    let mut prefix = String::with_capacity(port.len());
    for c in port.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            prefix.push('\\');
        }
        prefix.push(c);
    }
    DeclName::from_pieces(vec![NamePiece {
        prefix,
        selectors: vec![Selector::Index(i64::from(bit))],
        written: None,
    }])
}

/// Cuts each input port of the tops of `models`, the two designs of a run, of which `clock` names a bit into ports
/// of one bit.
pub fn split(mut models: [&mut Model; 2], clock: &ClockSpec) {
    // The names of both designs: a port with the name of a bit stays the one that the name means, and never pairs
    // with a bit of a port of the other design.
    let ports = models.iter().filter_map(|m| m.modules.get(m.top.index()));
    let keys: BTreeSet<String> = { ports.flat_map(|top| &top.ports) }
        .map(|p| p.name.key())
        .collect();
    let mut cut: BTreeSet<&str> = BTreeSet::new();
    let clocks = clock.ports();
    for c in &clocks {
        let Some((port, bit)) = bit_of(&c.port) else {
            continue;
        };
        let has_bit = |m: &&mut Model| {
            let width = input(m, port).map_or(0, |(_, _, w)| w);
            bit < width && (0..width).all(|b| !keys.contains(&bit_name(port, b).key()))
        };
        if models.iter().all(has_bit) && cut.insert(port) {
            for m in &mut models {
                cut_port(m, port);
            }
        }
    }
}

/// The place of the input port `port` of the top, its signal and its width.
fn input(m: &Model, port: &str) -> Option<(usize, SigId, u32)> {
    let top = m.modules.get(m.top.index())?;
    let is_it = |p: &Port| p.dir == Dir::In && p.name.key() == port;
    let at = top.ports.iter().position(is_it)?;
    let sig = top.ports[at].sig;
    Some((at, sig, top.sigs.get(sig.index())?.width))
}

fn cut_port(m: &mut Model, port: &str) {
    let Some((at, whole, width)) = input(m, port) else {
        return;
    };
    let top = &mut m.modules[m.top.index()];
    let bits: Vec<Port> = (0..width)
        .zip(top.sigs.len()..)
        .map(|(b, k)| Port {
            name: bit_name(port, b),
            dir: Dir::In,
            sig: SigId(u32::try_from(k).unwrap_or(u32::MAX)),
        })
        .collect();
    top.sigs.extend(bits.iter().map(|_| Sig {
        width: 1,
        name: None,
    }));
    top.nodes.push(Node {
        op: Op::Concat,
        args: bits.iter().rev().map(|p| p.sig).collect(),
        out: whole,
    });
    top.ports.splice(at..=at, bits);
}
