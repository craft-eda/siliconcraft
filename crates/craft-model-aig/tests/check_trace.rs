//! The trace check through `craft_aiger::read` and `eval`, on models written by the
//! `flussab-aiger` writer of this crate (the reference) and on hand-written files.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_model_aig::{
    Aig, Claim, Evaluation, Form, Init, Lit, ShapeError, Trace, TraceError, TraceFormatError,
    TraceVerdict, check_trace, eval, first_hits, write,
};

/// A 2-bit counter with bads `three` (q1 and q0) and `two` (q1 and not q0).
fn counter() -> Aig {
    let mut b = Aig::builder();
    let q0 = b.latch("q0", Init::Zero);
    let q1 = b.latch("q1", Init::Zero);
    let (l0, l1) = (b.latch_lit(q0), b.latch_lit(q1));
    let both = b.and(l1, l0);
    let none = b.and(!l1, !l0);
    let xor = b.and(!both, !none);
    let two = b.and(l1, !l0);
    b.set_next(q0, !l0);
    b.set_next(q1, xor);
    b.bad("three", both);
    b.bad("two", two);
    b.finish().unwrap()
}

fn bytes(aig: &Aig, form: Form) -> Vec<u8> {
    let mut v = Vec::new();
    write(aig, &mut v, form).unwrap();
    v
}

/// A witness for the counter: `steps` steps of no input, naming `props`.
fn counter_trace(steps: usize, props: &str) -> String {
    format!("1\n{props}\n00\n{}.\n", "\n".repeat(steps))
}

const TOGGLE: &str = "aag 5 1 1 0 3 1\n2\n4 10 0\n4\n6 5 3\n8 4 2\n10 9 7\n";

#[test]
fn counter_trace_confirms_bad() {
    for form in [Form::Ascii, Form::Binary] {
        let m = bytes(&counter(), form);
        // The count is 3 in step 3.
        assert_eq!(
            check_trace(&m, &counter_trace(4, "b0"), Claim::Bad(0)),
            Ok(TraceVerdict::Confirmed { step: 3 })
        );
        assert_eq!(
            check_trace(&m, &counter_trace(4, "b0"), Claim::Cover(0)),
            Ok(TraceVerdict::Confirmed { step: 3 })
        );
        // The count is 2 in step 2.
        assert_eq!(
            check_trace(&m, &counter_trace(3, "b1"), Claim::Bad(1)),
            Ok(TraceVerdict::Confirmed { step: 2 })
        );
    }
}

#[test]
fn an_earlier_hit_is_accepted_and_step_is_the_last() {
    // The count is 3 in steps 3 and 7: eight steps end in a hit, and step 3 is not reported.
    let m = bytes(&counter(), Form::Binary);
    assert_eq!(
        check_trace(&m, &counter_trace(8, "b0"), Claim::Bad(0)),
        Ok(TraceVerdict::Confirmed { step: 7 })
    );
    // Five steps end in a miss although step 3 hits.
    assert_eq!(
        check_trace(&m, &counter_trace(5, "b0"), Claim::Bad(0)),
        Ok(TraceVerdict::NotReached)
    );
}

#[test]
fn short_trace_not_reached() {
    let m = bytes(&counter(), Form::Ascii);
    assert_eq!(
        check_trace(&m, &counter_trace(3, "b0"), Claim::Bad(0)),
        Ok(TraceVerdict::NotReached)
    );
    assert_eq!(
        check_trace(&m, &counter_trace(1, "b0"), Claim::Cover(0)),
        Ok(TraceVerdict::NotReached)
    );
}

#[test]
fn wrong_bad_index_not_reached() {
    let m = bytes(&counter(), Form::Ascii);
    // The trace names both; the count is 3 in step 3, so the second property is not reached.
    let t = counter_trace(4, "b0 b1");
    assert_eq!(
        check_trace(&m, &t, Claim::Bad(1)),
        Ok(TraceVerdict::NotReached)
    );
    assert_eq!(
        check_trace(&m, &t, Claim::Bad(2)),
        Err(TraceError::NoSuchProperty { index: 2, count: 2 })
    );
    // The property line has to name the claim.
    assert_eq!(
        check_trace(&m, &counter_trace(4, "b0"), Claim::Bad(1)),
        Err(TraceError::ClaimNotNamed { index: 1 })
    );
}

#[test]
fn a_model_without_bad_states_has_no_property() {
    // One output and no bad-state section: outputs are not read as bad states.
    assert_eq!(
        check_trace(b"aag 1 1 0 1 0\n2\n2\n", "1\nb0\n1\n.\n", Claim::Bad(0)),
        Err(TraceError::NoSuchProperty { index: 0, count: 0 })
    );
}

#[test]
fn constraint_section_refused() {
    let t = "1\nb0\n0\n1\n.\n";
    let constraint = "aag 5 1 1 0 3 1 1\n2\n4 10 0\n4\n3\n6 5 3\n8 4 2\n10 9 7\n";
    let justice = "aag 1 0 1 0 0 0 0 1 0\n2 3\n1\n2\n";
    let fairness = "aag 1 0 1 0 0 0 0 0 1\n2 3\n2\n";
    for (m, section) in [
        (constraint, "constraint"),
        (justice, "justice"),
        (fairness, "fairness"),
    ] {
        assert_eq!(
            check_trace(m.as_bytes(), t, Claim::Bad(0)),
            Err(TraceError::Unsupported { section })
        );
    }
}

#[test]
fn trace_with_wrong_input_count_is_error() {
    let m = TOGGLE.as_bytes();
    assert_eq!(
        check_trace(m, "1\nb0\n0\n11\n.\n", Claim::Bad(0)),
        Err(TraceError::Shape(ShapeError::StepWidth {
            step: 0,
            expected: 1,
            found: 2
        }))
    );
    assert_eq!(
        check_trace(m, "1\nb0\n00\n1\n.\n", Claim::Bad(0)),
        Err(TraceError::Shape(ShapeError::InitWidth {
            expected: 1,
            found: 2
        }))
    );
}

#[test]
fn toggle_trace_confirms_in_both_orders_of_gates() {
    // The same toggle with its gates listed last to first (ASCII allows any order).
    let shuffled = "aag 5 1 1 0 3 1\n2\n4 10 0\n4\n10 9 7\n8 4 2\n6 5 3\n";
    for m in [TOGGLE, shuffled] {
        assert_eq!(
            check_trace(m.as_bytes(), "1\nb0\n0\n1\n0\n.\n", Claim::Bad(0)),
            Ok(TraceVerdict::Confirmed { step: 1 })
        );
        assert_eq!(
            check_trace(m.as_bytes(), "1\nb0\n0\n1\n.\n", Claim::Bad(0)),
            Ok(TraceVerdict::NotReached)
        );
    }
}

#[test]
fn free_latch_uses_trace_init() {
    // One uninitialised latch that holds its value and is the bad state.
    let free = b"aag 1 0 1 0 0 1\n2 2 2\n2\n";
    assert_eq!(
        check_trace(free, "1\nb0\n1\n\n.\n", Claim::Bad(0)),
        Ok(TraceVerdict::Confirmed { step: 0 })
    );
    assert_eq!(
        check_trace(free, "1\nb0\n0\n\n\n.\n", Claim::Bad(0)),
        Ok(TraceVerdict::NotReached)
    );
    // A latch with a reset refuses a start value that contradicts it.
    let zero = b"aag 1 0 1 0 0 1\n2 2 0\n2\n";
    assert_eq!(
        check_trace(zero, "1\nb0\n1\n\n.\n", Claim::Bad(0)),
        Err(TraceError::Shape(ShapeError::InitContradictsReset {
            latch: 0,
            reset: false
        }))
    );
    let one = b"aag 1 0 1 0 0 1\n2 2 1\n2\n";
    assert_eq!(
        check_trace(one, "1\nb0\n0\n\n.\n", Claim::Bad(0)),
        Err(TraceError::Shape(ShapeError::InitContradictsReset {
            latch: 0,
            reset: true
        }))
    );
}

#[test]
fn malformed_input_gives_exact_errors() {
    let m = TOGGLE.as_bytes();
    // Comment lines count: the property line is line 4.
    assert_eq!(
        check_trace(m, "c a\nc b\n1\nx0\n0\n1\n.\n", Claim::Bad(0)),
        Err(TraceError::Witness(TraceFormatError::BadPropertyLine {
            line: 4,
            token: "x0".to_owned()
        }))
    );
    assert_eq!(
        check_trace(m, "1\nb0\n0\n1\n", Claim::Bad(0)),
        Err(TraceError::Witness(TraceFormatError::MissingTerminator))
    );
    assert_eq!(
        check_trace(m, "1\nb0\n0\n.\n", Claim::Bad(0)),
        Err(TraceError::NoSteps)
    );
    match check_trace(b"aaa 0 0 0 0 0\n", "", Claim::Bad(0)) {
        Err(e @ TraceError::Model(_)) => {
            let TraceError::Model(issues) = &e else {
                unreachable!()
            };
            assert_eq!(issues.len(), 1, "{e}");
            assert_eq!(issues[0].code, "BIT0201");
            assert_eq!(
                issues[0].message,
                "the file does not start with `aag` or `aig`"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// A fixed generator, so the cases are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from(self.0 % u64::from(bound.max(1))).unwrap()
    }
}

fn random_aig(r: &mut Rng) -> Aig {
    let mut b = Aig::builder();
    let inputs = r.next(4);
    let mut lits: Vec<Lit> = (0..inputs).map(|k| b.input(format!("i{k}"))).collect();
    let mut latches = Vec::new();
    for k in 0..=r.next(3) {
        let init = [Init::Zero, Init::One, Init::Free][r.next(3) as usize];
        let id = b.latch(format!("l{k}"), init);
        lits.push(b.latch_lit(id));
        latches.push(id);
    }
    let pick = |r: &mut Rng, lits: &[Lit]| {
        let l = lits[r.next(u32::try_from(lits.len()).unwrap()) as usize];
        if r.next(2) == 1 { !l } else { l }
    };
    for _ in 0..r.next(8) {
        let (x, y) = (pick(r, &lits), pick(r, &lits));
        lits.push(b.and(x, y));
    }
    for id in latches {
        let n = pick(r, &lits);
        b.set_next(id, n);
    }
    for k in 0..=r.next(2) {
        let l = pick(r, &lits);
        b.bad(format!("b{k}"), l);
    }
    b.finish().unwrap()
}

fn random_trace(r: &mut Rng, aig: &Aig) -> Trace {
    let init = aig
        .latches()
        .iter()
        .map(|l| match l.init {
            Init::Zero => false,
            Init::One => true,
            Init::Free => r.next(2) == 1,
        })
        .collect();
    let steps = (0..=r.next(6))
        .map(|_| (0..aig.num_inputs()).map(|_| r.next(2) == 1).collect())
        .collect();
    Trace { init, steps }
}

fn witness(t: &Trace, props: &str) -> String {
    let bits = |v: &[bool]| {
        v.iter()
            .map(|&b| if b { '1' } else { '0' })
            .collect::<String>()
    };
    let mut s = format!("1\n{props}\n{}\n", bits(&t.init));
    for step in &t.steps {
        s += &bits(step);
        s.push('\n');
    }
    s + ".\n"
}

/// The reference: the crate's own evaluation of the graph that the `flussab-aiger` writer was
/// given, against the check on the file the writer produced.
#[test]
fn check_agrees_with_eval_of_the_written_graph() {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut hit, mut miss) = (0, 0);
    for _ in 0..400 {
        let aig = random_aig(&mut r);
        let t = random_trace(&mut r, &aig);
        let e: Evaluation = eval(&aig, &t);
        let last = t.steps.len() - 1;
        for index in 0..aig.bads().len() {
            let want = if e.bad_at(index, last) {
                hit += 1;
                TraceVerdict::Confirmed { step: last }
            } else {
                miss += 1;
                TraceVerdict::NotReached
            };
            let text = witness(&t, &format!("b{index}"));
            let claim = Claim::Bad(u32::try_from(index).unwrap());
            for form in [Form::Ascii, Form::Binary] {
                let got = check_trace(&bytes(&aig, form), &text, claim);
                assert_eq!(got, Ok(want), "{form:?} {text:?}");
            }
        }
    }
    assert!(hit > 50 && miss > 50, "hit {hit}, miss {miss}");
}

/// A shift register of `depth` latches fed by one input, with the last latch as the bad
/// state: the bad state holds in step `t` when the input of step `t - depth` was 1.
fn shift(depth: usize, init: Init) -> Aig {
    let mut b = Aig::builder();
    let input = b.input("i");
    let ids: Vec<_> = (0..depth).map(|k| b.latch(format!("l{k}"), init)).collect();
    let mut from = input;
    for &id in &ids {
        b.set_next(id, from);
        from = b.latch_lit(id);
    }
    b.bad("end", from);
    b.finish().unwrap()
}

/// A witness with the given latch values and one input value per step.
fn shift_trace(init: &str, inputs: &str) -> String {
    let mut s = format!("1\nb0\n{init}\n");
    for c in inputs.chars() {
        s.push(c);
        s.push('\n');
    }
    s + ".\n"
}

/// Values worked out by hand, not by the evaluator: a latch holds the input of the step
/// before, so the end of a register of depth `d` holds in step `t` exactly when the input of
/// step `t - d` is 1 (a register that starts at 0 holds nothing before).
#[test]
fn a_latch_shows_the_input_of_the_step_before() {
    for form in [Form::Ascii, Form::Binary] {
        for (depth, inputs, hits) in [
            (1, "100", vec![1]),
            (1, "011", vec![2]),
            (2, "100", vec![2]),
            (2, "1010", vec![2]),
            (3, "1000", vec![3]),
            (3, "0100", vec![]),
        ] {
            let m = bytes(&shift(depth, Init::Zero), form);
            let zeros = "0".repeat(depth);
            // Every prefix of the trace ends in one step: step `len - 1` is a hit exactly
            // when it is in `hits`.
            for len in 1..=inputs.len() {
                let prefix = shift_trace(&zeros, &inputs[..len]);
                let want = if hits.contains(&(len - 1)) {
                    TraceVerdict::Confirmed { step: len - 1 }
                } else {
                    TraceVerdict::NotReached
                };
                assert_eq!(
                    check_trace(&m, &prefix, Claim::Bad(0)),
                    Ok(want),
                    "{form:?} depth {depth} inputs {inputs} prefix {len}"
                );
            }
        }
    }
}

/// A free latch starts at the value of the trace; a latch with a reset value starts at the
/// reset value, and a trace that says otherwise is refused.
#[test]
fn the_start_state_of_a_latch_comes_from_the_reset() {
    for form in [Form::Ascii, Form::Binary] {
        let free = bytes(&shift(1, Init::Free), form);
        assert_eq!(
            check_trace(&free, &shift_trace("1", "0"), Claim::Bad(0)),
            Ok(TraceVerdict::Confirmed { step: 0 })
        );
        assert_eq!(
            check_trace(&free, &shift_trace("0", "0"), Claim::Bad(0)),
            Ok(TraceVerdict::NotReached)
        );
        let one = bytes(&shift(1, Init::One), form);
        assert_eq!(
            check_trace(&one, &shift_trace("1", "0"), Claim::Bad(0)),
            Ok(TraceVerdict::Confirmed { step: 0 })
        );
        assert_eq!(
            check_trace(&one, &shift_trace("0", "0"), Claim::Bad(0)),
            Err(TraceError::Shape(ShapeError::InitContradictsReset {
                latch: 0,
                reset: true
            }))
        );
        let zero = bytes(&shift(1, Init::Zero), form);
        assert_eq!(
            check_trace(&zero, &shift_trace("1", "0"), Claim::Bad(0)),
            Err(TraceError::Shape(ShapeError::InitContradictsReset {
                latch: 0,
                reset: false
            }))
        );
    }
}

/// The path of the pinned `aigsim`: next to the `check` script of the certifaiger package in
/// the tool manifest `SC_EQUIV_TOOLS`, where the package links its tools.
fn pinned_aigsim() -> std::path::PathBuf {
    let manifest = std::env::var("SC_EQUIV_TOOLS")
        .unwrap_or_else(|_| panic!("SC_EQUIV_TOOLS is not set: run under `nix develop .#synth`"));
    let text = std::fs::read_to_string(&manifest).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let check = json["tools"]["certifaiger"]["path"]
        .as_str()
        .expect("the manifest lists no certifaiger");
    let aigsim = std::path::Path::new(check).parent().unwrap().join("aigsim");
    assert!(aigsim.is_file(), "no aigsim at {}", aigsim.display());
    aigsim
}

/// Whether `aigsim -c` accepts the witness `wit` for the model `model`: the named bad-state
/// property holds in some step of the trace (exit code 0), or not (exit code 1).
fn aigsim_accepts(
    aigsim: &std::path::Path,
    model: &std::path::Path,
    wit: &std::path::Path,
) -> bool {
    let out = std::process::Command::new(aigsim)
        .arg("-c")
        .arg(model)
        .arg(wit)
        .output()
        .unwrap();
    match out.status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!(
            "aigsim exit {other:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    }
}

/// The control the format authors' simulator gives. `aigsim -c` accepts a witness when its
/// property holds in some step, so the first hit is the shortest prefix it accepts. On random
/// models and traces `check_trace` must say `Confirmed` on exactly that prefix and
/// `NotReached` on every shorter one.
#[test]
#[ignore = "needs the pinned aigsim of nix develop .#synth"]
fn aigsim_real_agrees_with_check_trace_on_the_first_hit() {
    let aigsim = pinned_aigsim();
    let dir = std::env::temp_dir().join(format!("sc-aigsim-real-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    let (mut hit, mut miss) = (0, 0);
    for _ in 0..100 {
        let aig = random_aig(&mut r);
        let t = random_trace(&mut r, &aig);
        for form in [Form::Ascii, Form::Binary] {
            let model = dir.join(match form {
                Form::Ascii => "m.aag",
                Form::Binary => "m.aig",
            });
            let m = bytes(&aig, form);
            std::fs::write(&model, &m).unwrap();
            let wit = dir.join("w.txt");
            for index in 0..aig.bads().len() {
                let claim = Claim::Bad(u32::try_from(index).unwrap());
                let prefix = |len: usize| Trace {
                    init: t.init.clone(),
                    steps: t.steps[..len].to_vec(),
                };
                let mut first = None;
                for len in 1..=t.steps.len() {
                    let text = witness(&prefix(len), &format!("b{index}"));
                    std::fs::write(&wit, &text).unwrap();
                    if aigsim_accepts(&aigsim, &model, &wit) {
                        first = Some(len - 1);
                        break;
                    }
                    assert_eq!(
                        check_trace(&m, &text, claim),
                        Ok(TraceVerdict::NotReached),
                        "{form:?} prefix {len} of {:?}",
                        witness(&t, &format!("b{index}"))
                    );
                    miss += 1;
                }
                if let Some(step) = first {
                    let text = witness(&prefix(step + 1), &format!("b{index}"));
                    assert_eq!(
                        check_trace(&m, &text, claim),
                        Ok(TraceVerdict::Confirmed { step }),
                        "{form:?} {text:?}"
                    );
                    hit += 1;
                }
            }
        }
    }
    assert!(hit > 50 && miss > 50, "hit {hit}, miss {miss}");
    std::fs::remove_dir_all(&dir).ok();
}

/// One trace that names two properties: each is looked for in every step, and nothing else is.
#[test]
fn hits_says_which_of_the_named_properties_a_trace_shows() {
    let m = bytes(&counter(), Form::Binary);
    let model = craft_model_aig::Model::read(&m).unwrap_or_else(|e| panic!("{e}"));
    let hits = |t: &str| model.hits(t);
    let long = counter_trace(4, "b0 b1");
    assert_eq!(hits(&long), Ok(vec![(0, true), (1, true)]));
    assert_eq!(hits(&counter_trace(4, "b1")), Ok(vec![(1, true)]));
    // Three steps end before the first property holds.
    let short = counter_trace(3, "b0 b1");
    assert_eq!(hits(&short), Ok(vec![(0, false), (1, true)]));
    let none = TraceError::NoSuchProperty { index: 7, count: 2 };
    assert_eq!(hits(&counter_trace(4, "b7")), Err(none));
    assert!(matches!(hits("1\nb0\n01\n.\n"), Err(TraceError::Shape(_))));
}

#[test]
fn first_hits_names_the_first_step_of_each_property() {
    let m = bytes(&counter(), Form::Binary);
    // `two` holds in step 2 and `three` in step 3 (and `two` again in step 6).
    let t = counter_trace(7, "b0");
    assert_eq!(first_hits(&m, &t, &[0, 1]), Ok(vec![Some(3), Some(2)]));
    assert_eq!(first_hits(&m, &t, &[1]), Ok(vec![Some(2)]));
    // A property that holds in no step of a short trace.
    assert_eq!(
        first_hits(&m, &counter_trace(2, "b0"), &[0, 1]),
        Ok(vec![None, None])
    );
    assert_eq!(first_hits(&m, &t, &[]), Ok(vec![]));
    assert_eq!(
        first_hits(&m, &t, &[0, 7]),
        Err(TraceError::NoSuchProperty { index: 7, count: 2 })
    );
    assert_eq!(
        first_hits(&m, "1\nb0\n00\n.\n", &[0]),
        Err(TraceError::NoSteps)
    );
}

/// Many checks on one `Model` give what `check_trace` gives for each: verdicts, and the errors
/// of a claim that does not exist, a property line that does not name the claim and a trace of
/// the wrong shape.
#[test]
fn many_checks_on_one_model_equal_check_trace_each() {
    for form in [Form::Ascii, Form::Binary] {
        let m = bytes(&counter(), form);
        let model = craft_model_aig::Model::read(&m).unwrap();
        let cases = [
            (counter_trace(4, "b0"), Claim::Bad(0)),
            (counter_trace(4, "b0"), Claim::Cover(0)),
            (counter_trace(3, "b1"), Claim::Bad(1)),
            (counter_trace(8, "b0"), Claim::Bad(0)),
            (counter_trace(5, "b0"), Claim::Bad(0)),
            (counter_trace(4, "b0"), Claim::Bad(1)),
            (counter_trace(4, "b0"), Claim::Bad(7)),
            (counter_trace(0, "b0"), Claim::Bad(0)),
            ("1\nb0\n0\n\n.\n".to_owned(), Claim::Bad(0)),
            ("not a witness".to_owned(), Claim::Bad(0)),
        ];
        for (text, claim) in cases {
            assert_eq!(
                model.check(&text, claim),
                check_trace(&m, &text, claim),
                "{text:?}"
            );
        }
    }
    // A model the reader refuses is refused by `read` as by `check_trace`.
    assert_eq!(
        craft_model_aig::Model::read(b"not aiger").err(),
        check_trace(b"not aiger", &counter_trace(1, "b0"), Claim::Bad(0)).err()
    );
}
