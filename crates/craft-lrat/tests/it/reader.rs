//! The reader of the binary form: what it gives to the checker, and each kind of broken proof.

use std::io::{self, Read};

use craft_lrat::proved::{Checker, Error};
use craft_lrat::reader::{ReadError, check_proof};

fn number(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n & 0x7f) as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn signed(out: &mut Vec<u8>, n: i64) {
    number(out, 2 * n.unsigned_abs() + u64::from(n < 0));
}

fn add(out: &mut Vec<u8>, id: i64, clause: &[i64], hints: &[i64]) {
    out.push(b'a');
    signed(out, id);
    for &l in clause {
        signed(out, l);
    }
    out.push(0);
    for &h in hints {
        signed(out, h);
    }
    out.push(0);
}

fn delete(out: &mut Vec<u8>, ids: &[i64]) {
    out.push(b'd');
    for &i in ids {
        signed(out, i);
    }
    out.push(0);
}

const SQUARE: [&[i32]; 4] = [&[1, 2], &[1, -2], &[-1, 2], &[-1, -2]];

fn run_on(problem: &[&[i32]], proof: impl Read) -> Result<(), String> {
    let mut c = Checker::new(300).unwrap();
    for k in problem {
        c.add_problem(k).unwrap();
    }
    let r = check_proof(&mut c, proof);
    assert_eq!(r.is_ok(), c.is_refuted());
    r.map_err(|e| format!("{e:?}"))
}

fn run(proof: &[u8]) -> Result<(), String> {
    run_on(&SQUARE, proof)
}

/// A proof for [`SQUARE`], with one step changed by `change`.
fn proof(change: impl Fn(usize, &mut Vec<i64>, &mut Vec<i64>, &mut i64)) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, (id, clause, hints)) in [
        (5, vec![1], vec![1, 2]),
        (6, vec![2], vec![5, 3]),
        (7, vec![], vec![5, 6, 4]),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut id, mut clause, mut hints) = (id, clause, hints);
        change(i, &mut clause, &mut hints, &mut id);
        add(&mut out, id, &clause, &hints);
        if i == 0 {
            delete(&mut out, &[1, 2]);
        }
    }
    out
}

#[test]
fn a_right_proof_is_accepted() {
    assert_eq!(run(&proof(|_, _, _, _| {})), Ok(()));
}

#[test]
fn each_broken_proof_is_refused() {
    let left_out = proof(|i, _, h, _| {
        if i == 1 {
            h.remove(0);
        }
    });
    assert_eq!(run(&left_out), Err("Add(6, NotImplied)".into()));
    let last_hint = proof(|i, _, h, _| {
        if i == 2 {
            h.pop();
        }
    });
    assert_eq!(run(&last_hint), Err("Add(7, NotImplied)".into()));
    let literal = proof(|i, k, _, _| {
        if i == 0 {
            k[0] = -1;
        }
    });
    assert_eq!(run(&literal), Err("Add(5, NotUnit)".into()));
    let order = proof(|i, _, _, id| {
        if i == 1 {
            *id = 8;
        }
    });
    assert_eq!(run(&order), Err("Add(8, Order)".into()));
    let deleted = proof(|i, _, h, _| {
        if i == 1 {
            h[0] = 1;
        }
    });
    assert_eq!(run(&deleted), Err("Add(6, Unknown)".into()));
    let other = run_on(&[&[1, 2], &[1, -2], &[-1, 2]], &proof(|_, _, _, _| {})[..]);
    assert_eq!(other, Err("Add(5, Order)".into()));
    let other = run_on(
        &[&[1, 2], &[1, -2], &[-1, 2], &[-1, 3]],
        &proof(|_, _, _, _| {})[..],
    );
    assert_eq!(other, Err("Add(7, NotImplied)".into()));
}

#[test]
fn a_deletion_of_an_unknown_clause_is_refused() {
    let mut p = Vec::new();
    add(&mut p, 5, &[1], &[1, 2]);
    delete(&mut p, &[6]);
    assert_eq!(run(&p), Err("Delete(6, Unknown)".into()));
}

#[test]
fn every_cut_is_refused() {
    let full = proof(|_, _, _, _| {});
    let mut incomplete = 0;
    for n in 0..full.len() {
        let e = run(&full[..n]).unwrap_err();
        // Between two steps the input ends well, but without the empty clause.
        if e == "Incomplete" {
            incomplete += 1;
        } else {
            assert_eq!(e, format!("Syntax({n})"));
        }
    }
    assert_eq!(incomplete, 4);
}

#[test]
fn a_rat_step_is_refused() {
    let rat = proof(|i, _, h, _| {
        if i == 1 {
            h.push(-3);
        }
    });
    assert_eq!(run(&rat), Err("Rat(6)".into()));
    assert!(ReadError::Rat(6).to_string().contains("RAT"));
}

#[test]
fn numbers_out_of_range_are_refused() {
    // The text form, a literal above 32 bits, and a number of eleven bytes.
    assert_eq!(run(b"5 1 0 1 2 0\n"), Err("Syntax(1)".into()));
    let mut p = Vec::new();
    add(&mut p, 5, &[1 << 31], &[1]);
    assert!(run(&p).unwrap_err().starts_with("Syntax("));
    let mut p = vec![b'a'];
    p.extend([0xff; 10]);
    p.push(1);
    assert!(run(&p).unwrap_err().starts_with("Syntax("));
    // An identifier of 62 bits allocates nothing.
    let mut p = Vec::new();
    add(&mut p, 1 << 61, &[1], &[1, 2]);
    assert_eq!(run(&p), Err(format!("Add({}, Order)", 1_u64 << 61)));
    let mut p = Vec::new();
    delete(&mut p, &[1 << 61]);
    assert_eq!(run(&p), Err("Delete(5, Unknown)".into()));
}

/// Gives one byte for each call, and an interruption before each.
struct Slow<'a>(&'a [u8], bool);

impl Read for Slow<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.1 = !self.1;
        if self.1 {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = self.0.len().min(1);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

#[test]
fn a_slow_input_gives_the_same_answer() {
    let p = proof(|_, _, _, _| {});
    assert_eq!(run_on(&SQUARE, Slow(&p, false)), Ok(()));
}

#[test]
fn an_input_error_is_reported() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("gone"))
        }
    }
    let mut c = Checker::new(1).unwrap();
    let e = check_proof(&mut c, Broken).unwrap_err();
    assert_eq!(e.to_string(), "cannot read the proof: gone");
    assert!(matches!(e, ReadError::Io(_)));
}

#[test]
fn a_long_proof_crosses_the_buffer() {
    let mut p = Vec::new();
    for i in 0..40_000 {
        add(&mut p, 5 + i, &[1, 200 + i % 90], &[1, 2]);
        delete(&mut p, &[5 + i]);
    }
    add(&mut p, 40_005, &[1], &[1, 2]);
    assert!(p.len() > 3 * (1 << 16));
    assert_eq!(run(&p), Err("Incomplete".into()));
    add(&mut p, 40_006, &[], &[40_005, 3, 4]);
    assert_eq!(run(&p), Ok(()));
    assert_eq!(
        ReadError::Add(7, Error::NotUnit).to_string(),
        "step 7 is refused: a hint has two literals that are not false"
    );
}
