//! The AIGER 1.9 writer.
//!
//! The writer renumbers the variables into the order of the format (inputs, latches, gates) and
//! keeps the creation order inside each group. It does not optimise: no hashing, no folding,
//! no trimming. Every gate, input, latch, output and bad of the graph is written, with the
//! symbol table. It writes no constraint, justice or fairness section, and no time stamp.

use std::io::{self, Write};

use flussab::DeferredWriter;
use flussab_aiger::aig::{OrderedAig, OrderedAndGate, OrderedLatch, Symbol, SymbolTarget};
use flussab_aiger::{ascii, binary};

use crate::aig::{Aig, Init, Lit, Node};

/// The text of the comment section. It is the same for every graph.
pub const COMMENT: &str = "sc-equiv-aig";

/// The encoding of the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// The binary form (`aig`).
    Binary,
    /// The text form (`aag`).
    Ascii,
}

/// Writes `aig` as AIGER 1.9.
///
/// # Errors
///
/// Returns the error of `w`, or `InvalidInput` for a name that holds a line break (it would
/// end the symbol line) or for a graph with more variables than the format codes in 32 bits.
pub fn write(aig: &Aig, mut w: impl Write, form: Form) -> io::Result<()> {
    let ordered = ordered(aig)?;
    match form {
        Form::Ascii => {
            let mut out = DeferredWriter::from_write(&mut w);
            ascii::Writer::<u32>::new(&mut out).write_ordered_aig(&ordered);
            out.flush()?;
        }
        Form::Binary => {
            let mut writer = binary::Writer::<u32>::new(DeferredWriter::from_write(&mut w));
            writer.write_ordered_aig(&ordered);
            writer.writer.flush()?;
        }
    }
    Ok(())
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// The variable number in the written file of every variable of `aig` (index: the variable
/// of `aig`, 0 for the constant): inputs, then latches, then gates, each group in creation
/// order, as [`write()`] numbers them. `O(V)`.
#[must_use]
pub fn file_vars(aig: &Aig) -> Vec<u64> {
    let num = usize::try_from(aig.num_vars()).unwrap_or(usize::MAX);
    let mut new_var = vec![0u64; num.saturating_add(1)];
    let mut next = 1u64;
    for kind in 0..3 {
        for var in 1..=aig.num_vars() {
            let group = match aig.node(var) {
                Some(Node::Input(_)) => 0,
                Some(Node::Latch(_)) => 1,
                Some(Node::And(..)) => 2,
                None => continue,
            };
            if group == kind {
                new_var[var as usize] = next;
                next += 1;
            }
        }
    }
    new_var
}

fn ordered(aig: &Aig) -> io::Result<OrderedAig<u32>> {
    let too_big = || invalid("the graph has more variables than AIGER codes in 32 bits".to_owned());
    let num = usize::try_from(aig.num_vars()).map_err(|_| too_big())?;
    // New variable number of every variable, in the order of the format.
    let new_var = file_vars(aig)
        .into_iter()
        .map(|v| {
            u32::try_from(v)
                .ok()
                .filter(|&v| v <= u32::MAX >> 2)
                .ok_or_else(too_big)
        })
        .collect::<io::Result<Vec<u32>>>()?;
    let map = |lit: Lit| -> u32 { new_var[lit.var() as usize] << 1 | u32::from(lit.is_negated()) };

    let latches = aig
        .latches()
        .iter()
        .map(|l| OrderedLatch {
            next_state: map(l.next),
            initialization: match l.init {
                Init::Zero => Some(false),
                Init::One => Some(true),
                Init::Free => None,
            },
        })
        .collect();
    let and_gates = aig
        .ands()
        .map(|(_, a, b)| {
            let (mut x, mut y) = (map(a), map(b));
            if x < y {
                std::mem::swap(&mut x, &mut y);
            }
            OrderedAndGate { inputs: [x, y] }
        })
        .collect();

    let mut symbols = Vec::new();
    let mut symbol = |target: SymbolTarget, name: &str| -> io::Result<()> {
        if name.contains(['\n', '\r']) {
            return Err(invalid(format!("the name {name:?} holds a line break")));
        }
        if !name.is_empty() {
            symbols.push(Symbol {
                target,
                name: name.to_owned().into(),
            });
        }
        Ok(())
    };
    for (i, (name, _)) in aig.inputs().enumerate() {
        symbol(SymbolTarget::Input(i), name)?;
    }
    for (i, l) in aig.latches().iter().enumerate() {
        symbol(SymbolTarget::Latch(i), &l.name)?;
    }
    for (i, (name, _)) in aig.outputs().iter().enumerate() {
        symbol(SymbolTarget::Output(i), name)?;
    }
    for (i, (name, _)) in aig.bads().iter().enumerate() {
        symbol(SymbolTarget::BadStateProperty(i), name)?;
    }

    Ok(OrderedAig {
        max_var_index: num,
        input_count: aig.num_inputs(),
        latches,
        outputs: aig.outputs().iter().map(|(_, l)| map(*l)).collect(),
        bad_state_properties: aig.bads().iter().map(|(_, l)| map(*l)).collect(),
        invariant_constraints: Vec::new(),
        justice_properties: Vec::new(),
        fairness_constraints: Vec::new(),
        and_gates,
        symbols,
        comment: Some(COMMENT.to_owned()),
    })
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use super::*;
    use crate::testutil::counter;
    use flussab_aiger::aig::{Aig as FAig, SymbolTarget};

    fn bytes(aig: &Aig, form: Form) -> Vec<u8> {
        let mut v = Vec::new();
        write(aig, &mut v, form).unwrap_or_else(|e| panic!("{e}"));
        v
    }

    fn mixed() -> Aig {
        let mut b = Aig::builder();
        let x = b.input("x");
        let z = b.latch("z", Init::Zero);
        let o = b.latch("o", Init::One);
        let f = b.latch("f", Init::Free);
        let y = b.input("y");
        let g = b.and(x, y);
        let dup = b.and(x, y);
        let h = b.and(!g, dup);
        b.set_next(z, g);
        b.set_next(o, !h);
        let lf = b.latch_lit(f);
        b.set_next(f, lf);
        b.output("out", h);
        b.bad("bad", !g);
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    fn read_ascii(data: &[u8]) -> FAig<u32> {
        let p = flussab_aiger::ascii::Parser::<u32>::from_read(
            data,
            flussab_aiger::ascii::Config::default(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        p.parse().unwrap_or_else(|e| panic!("{e}"))
    }

    fn read_binary(data: &[u8]) -> FAig<u32> {
        let p = flussab_aiger::binary::Parser::<u32>::from_read(
            data,
            flussab_aiger::binary::Config::default(),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        p.parse().unwrap_or_else(|e| panic!("{e}")).into()
    }

    #[test]
    fn round_trip_through_flussab_reader() {
        let aig = mixed();
        let a = read_ascii(&bytes(&aig, Form::Ascii));
        let b = read_binary(&bytes(&aig, Form::Binary));
        for r in [&a, &b] {
            // New numbering: inputs x=1 y=2, latches z=3 o=4 f=5, gates g=6 dup=7 h=8.
            assert_eq!(r.max_var_index, 8);
            assert_eq!(r.inputs, vec![2, 4]);
            let latches: Vec<_> = r
                .latches
                .iter()
                .map(|l| (l.state, l.next_state, l.initialization))
                .collect();
            assert_eq!(
                latches,
                vec![(6, 12, Some(false)), (8, 17, Some(true)), (10, 10, None)]
            );
            assert_eq!(r.outputs, vec![16]);
            assert_eq!(r.bad_state_properties, vec![13]);
            let gates: Vec<_> = r.and_gates.iter().map(|g| (g.output, g.inputs)).collect();
            assert_eq!(gates, vec![(12, [4, 2]), (14, [4, 2]), (16, [14, 13])]);
            assert_eq!(r.invariant_constraints.len(), 0);
            assert_eq!(
                (r.justice_properties.len(), r.fairness_constraints.len()),
                (0, 0)
            );
            let syms: Vec<_> = r
                .symbols
                .iter()
                .map(|s| (s.target, s.name.to_string()))
                .collect();
            assert_eq!(
                syms,
                vec![
                    (SymbolTarget::Input(0), "x".to_owned()),
                    (SymbolTarget::Input(1), "y".to_owned()),
                    (SymbolTarget::Latch(0), "z".to_owned()),
                    (SymbolTarget::Latch(1), "o".to_owned()),
                    (SymbolTarget::Latch(2), "f".to_owned()),
                    (SymbolTarget::Output(0), "out".to_owned()),
                    (SymbolTarget::BadStateProperty(0), "bad".to_owned()),
                ]
            );
            assert_eq!(r.comment.as_deref(), Some(COMMENT));
        }
    }

    #[test]
    fn file_vars_are_the_numbers_the_writer_uses() {
        let aig = mixed();
        // Creation order x, z, o, f, y, g, dup, h; the file puts the inputs, then the latches,
        // then the gates (see `round_trip_through_flussab_reader`).
        let fv = file_vars(&aig);
        let file = read_ascii(&bytes(&aig, Form::Ascii));
        let mut seen: Vec<u64> = fv[1..].to_vec();
        seen.sort_unstable();
        assert_eq!(seen, (1..=file.max_var_index as u64).collect::<Vec<_>>());
        let bad = aig.bads()[0].1;
        let lit = fv[bad.var() as usize] << 1 | u64::from(bad.is_negated());
        assert_eq!(lit, u64::from(file.bad_state_properties[0]));
        let next = aig.latches()[1].next;
        let lit = fv[next.var() as usize] << 1 | u64::from(next.is_negated());
        assert_eq!(lit, u64::from(file.latches[1].next_state));
    }

    #[test]
    fn ascii_matches_hand_written_aag() {
        let (aig, _) = counter();
        let want = "aag 5 0 2 1 3 1\n2 3\n4 10\n4\n6\n6 4 2\n8 5 3\n10 9 7\nl0 q0\nl1 q1\no0 hi\nb0 three\nc\nsc-equiv-aig\n";
        assert_eq!(String::from_utf8_lossy(&bytes(&aig, Form::Ascii)), want);
    }

    #[test]
    fn binary_matches_hand_derived_bytes() {
        // Header, latch next states (reset 0 is not written), output, bad, then the gates
        // 6 = 6 4 2, 8 = 5 3, 10 = 9 7 as the deltas lhs - rhs0 and rhs0 - rhs1, then the
        // symbols and the comment.
        let (aig, _) = counter();
        let mut want = b"aig 5 0 2 1 3 1\n3\n10\n4\n6\n".to_vec();
        want.extend([2, 2, 3, 2, 1, 2]);
        want.extend(b"l0 q0\nl1 q1\no0 hi\nb0 three\nc\nsc-equiv-aig\n");
        assert_eq!(bytes(&aig, Form::Binary), want);
    }

    #[test]
    fn binary_delta_above_127_takes_two_bytes() {
        // 70 inputs, the gate 142 = 4 2: delta 138 is 0x8a 0x01, delta 2 is 0x02.
        let mut b = Aig::builder();
        let ins: Vec<Lit> = (0..70).map(|_| b.input("")).collect();
        b.and(ins[0], ins[1]);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut want = b"aig 71 70 0 0 1\n".to_vec();
        want.extend([0x8a, 0x01, 0x02]);
        want.extend(b"c\nsc-equiv-aig\n");
        assert_eq!(bytes(&aig, Form::Binary), want);
    }

    #[test]
    fn no_constraint_section_is_written() {
        let (aig, _) = counter();
        let text = String::from_utf8_lossy(&bytes(&aig, Form::Ascii)).into_owned();
        let header: Vec<_> = text.lines().next().unwrap_or("").split(' ').collect();
        assert_eq!(header, ["aag", "5", "0", "2", "1", "3", "1"]);
        let binary = bytes(&aig, Form::Binary);
        assert!(binary.starts_with(b"aig 5 0 2 1 3 1\n"));
        // Without a bad property the header is the five-field form of AIGER 1.0.
        let mut b = Aig::builder();
        let x = b.input("x");
        b.output("o", x);
        let plain = b.finish().unwrap_or_else(|e| panic!("{e}"));
        assert!(bytes(&plain, Form::Ascii).starts_with(b"aag 1 1 0 1 0\n"));
    }

    #[test]
    fn free_latch_written_as_self_reset() {
        let mut b = Aig::builder();
        let f = b.latch("f", Init::Free);
        let l = b.latch_lit(f);
        b.set_next(f, !l);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8_lossy(&bytes(&aig, Form::Ascii)).into_owned();
        assert!(text.starts_with("aag 1 0 1 0 0\n2 3 2\n"), "{text}");
    }

    #[test]
    fn writing_twice_gives_the_same_bytes() {
        let aig = mixed();
        for form in [Form::Ascii, Form::Binary] {
            assert_eq!(bytes(&aig, form), bytes(&aig, form));
        }
    }

    #[test]
    fn line_break_in_a_name_is_refused() {
        let mut b = Aig::builder();
        b.input("a\nb");
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let err = write(&aig, Vec::new(), Form::Ascii).err();
        let err = err.unwrap_or_else(|| panic!("accepted"));
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("a\\nb"), "{err}");
    }
}
