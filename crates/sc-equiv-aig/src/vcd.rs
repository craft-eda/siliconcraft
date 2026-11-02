//! Waveform output of an evaluation, as VCD. The writer is the `vcd` crate (MIT, no
//! dependencies, writes only what it is told: no date, no host). The output is a function of
//! the evaluation and the signal list.

use std::io::{self, Write};

use crate::aig::Lit;
use crate::trace::Evaluation;

/// The text of the `$version` command. It is the same for every file.
pub const VERSION: &str = "sc-equiv-aig";

/// Writes a VCD of the signals. A signal is a name and its literals, least significant first;
/// step `t` is time `t`. A signal with no literal is left out, white space in a name becomes
/// `_`. After time 0 only the changes are written.
///
/// # Errors
///
/// Returns the error of `w`, or `InvalidInput` for a literal that is not in the evaluated
/// graph (a variable past its last one) or a signal that is too wide.
pub fn write_vcd(
    eval: &Evaluation,
    signals: &[(String, Vec<Lit>)],
    w: impl Write,
) -> io::Result<()> {
    for (name, lits) in signals {
        if let Some(l) = lits.iter().find(|&&l| eval.get(0, l).is_none())
            && eval.num_steps() > 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("signal {name:?} holds the literal {l:?}, which is not in the graph"),
            ));
        }
    }
    let mut vcd = ::vcd::Writer::new(w);
    vcd.version(VERSION)?;
    vcd.timescale(1, ::vcd::TimescaleUnit::NS)?;
    vcd.add_module("top")?;
    let mut ids = Vec::new();
    for (name, lits) in signals {
        if lits.is_empty() {
            continue;
        }
        let name: String = name
            .chars()
            .map(|c| if c.is_whitespace() { '_' } else { c })
            .collect();
        let width = u32::try_from(lits.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "signal too wide"))?;
        ids.push((vcd.add_wire(width, &name)?, lits));
    }
    vcd.upscope()?;
    vcd.enddefinitions()?;
    let mut last: Vec<Vec<bool>> = Vec::new();
    for step in 0..eval.num_steps() {
        let mut changes = Vec::new();
        for (k, (id, lits)) in ids.iter().enumerate() {
            let now: Vec<bool> = lits.iter().map(|&l| eval.value(step, l)).collect();
            if last.get(k) != Some(&now) {
                changes.push((*id, now.clone()));
            }
            if k < last.len() {
                last[k] = now;
            } else {
                last.push(now);
            }
        }
        vcd.timestamp(step as u64)?;
        for (id, now) in changes {
            let to_value = |b: bool| {
                if b {
                    ::vcd::Value::V1
                } else {
                    ::vcd::Value::V0
                }
            };
            if now.len() == 1 {
                vcd.change_scalar(id, to_value(now[0]))?;
            } else {
                vcd.change_vector(id, now.iter().rev().map(|&b| to_value(b)))?;
            }
        }
    }
    vcd.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aig::Aig;
    use crate::testutil::counter;
    use crate::trace::{Trace, eval};

    fn run() -> String {
        let (aig, [l0, l1]) = counter();
        let t = Trace {
            init: vec![false, false],
            steps: vec![vec![]; 4],
        };
        let e = eval(&aig, &t);
        let signals = vec![
            ("count value".to_owned(), vec![l0, l1]),
            ("lsb".to_owned(), vec![l0]),
            ("empty".to_owned(), vec![]),
        ];
        let mut out = Vec::new();
        write_vcd(&e, &signals, &mut out).unwrap_or_else(|e| panic!("{e}"));
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn vcd_is_deterministic() {
        let a = run();
        assert_eq!(a, run());
        assert!(!a.contains("$date"), "{a}");
    }

    #[test]
    fn literal_outside_the_graph_is_refused() {
        let (aig, [l0, _]) = counter();
        let e = eval(
            &aig,
            &Trace {
                init: vec![false, false],
                steps: vec![vec![]; 2],
            },
        );
        let mut b = Aig::builder();
        let mut far = l0;
        for i in 0..9 {
            far = b.input(format!("i{i}"));
        }
        let signals = vec![("far".to_owned(), vec![far])];
        let err = write_vcd(&e, &signals, Vec::new()).err();
        let err = err.unwrap_or_else(|| panic!("accepted"));
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(err.to_string().contains("\"far\""), "{err}");
    }

    #[test]
    fn vcd_holds_the_values() {
        let want = "$version\n    sc-equiv-aig\n$end\n$timescale 1 ns $end\n$scope module top $end\n$var wire 2 ! count_value $end\n$var wire 1 \" lsb $end\n$upscope $end\n$enddefinitions $end\n#0\nb00 !\n0\"\n#1\nb01 !\n1\"\n#2\nb10 !\n0\"\n#3\nb11 !\n1\"\n";
        assert_eq!(run(), want);
    }
}
