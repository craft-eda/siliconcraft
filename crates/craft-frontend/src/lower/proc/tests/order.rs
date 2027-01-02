//! Reads before an assignment (`RTL0285`): random programs against a reference that runs the
//! statements from the values of a previous run.

use super::*;

/// The variables `y` and `z` that the warnings with `code` name.
fn named(l: &Lowered, code: &craft_api::diag::Code) -> [bool; 2] {
    ["y", "z"].map(|n| {
        of(&l.diags, code)
            .iter()
            .any(|d| d.payload["variable"] == n)
    })
}

/// A random `always_comb` with selections, loops with `break` and `continue`, nonblocking
/// assignments when `nonblocking` is set, and calls of a function that reads and writes the
/// variables of the module: the function, the statement and the exchange.
fn comb(rng: &mut Rng, nonblocking: bool) -> (St, St, Exchange) {
    let func = Gen {
        rng: &mut *rng,
        ff: false,
        checks: false,
        in_fn: true,
    }
    .st(3, 0);
    let st = Gen {
        rng,
        ff: nonblocking,
        checks: false,
        in_fn: false,
    }
    .st(4, 0);
    let ex = program(0, &func, |m, v| build_st(m, v, &st));
    (func, st, ex)
}

/// A run of the statements on every input shows which variables are read before they are
/// assigned. Each of them has the warning. Where no variable has it, the logic (with the old
/// values in its latches) is what the run leaves, whatever the previous run left.
#[test]
fn a_program_without_the_warning_is_the_logic_from_any_previous_run() {
    let mut rng = Rng(0x0285_0285_0285_0285);
    // Programs with the warning and without it, and variables with the warning that a run shows
    // and that no run does (a condition that is never true, which the lowering does not know).
    let (mut warned, mut clean, mut seen, mut unseen) = (0, 0, 0, 0);
    for round in 0..300 {
        let (func, st, ex) = comb(&mut rng, round % 2 == 1);
        let Ok(l) = lower(&ex, &OPTS, None) else {
            continue;
        };
        // A variable that only drives itself is an error of the verifier.
        let cycle = verify(&l)
            .diags
            .iter()
            .any(|d| d.code().as_str() == "WRD0104");
        let early = named(&l, &RTL0285);
        let holds = named(&l, &RTL0204);
        // A variable that is read and never assigned is undriven logic.
        let undriven = named(&l, &RTL0203) != [false; 2];
        let latches: Vec<(u32, bool)> = storage(&l, OpKind::Latch)
            .into_iter()
            .map(|o| {
                let op = craft_word::OpId::new(o);
                let name = l.ir.str(craft_word::StrId::new(l.ir.op_attr(op)[1]));
                (o, name.starts_with('y'))
            })
            .collect();
        let fail = || format!("round {round}\n{func:#?}\n{st:#?}\n{}", text(&l));
        let mut stale = [false; 2];
        let mut ends = true;
        for bits in 0..512u16 {
            let small = |x: u16| u8::try_from(x & 15).unwrap();
            let ins = (small(bits), small(bits >> 4), bits >> 8 == 1);
            let old = (rng.small(16), rng.small(16));
            let mut sim = Sim::new(ins, old);
            if sim.st(&st, &func).is_none() {
                ends = false;
                break;
            }
            sim.settle();
            for (s, now) in stale.iter_mut().zip(sim.stale) {
                *s |= now;
            }
            // The logic of some of the inputs is enough, and is what takes the time.
            if early == [false; 2] && !cycle && !undriven && bits % 61 == 0 {
                let held: Storage = latches
                    .iter()
                    .map(|(o, y)| (*o, u128::from(if *y { old.0 } else { old.1 })))
                    .collect();
                let ins = [
                    ("a", u128::from(ins.0)),
                    ("b", u128::from(ins.1)),
                    ("c", u128::from(ins.2)),
                ];
                let (out, _) = run_state(&l, &ins, &held);
                for (k, (n, want)) in [("y", sim.y), ("z", sim.z)].into_iter().enumerate() {
                    if sim.assigned[k] || holds[k] {
                        assert_eq!(out[n], u128::from(want), "{n} {ins:?} {old:?} {}", fail());
                    }
                }
            }
        }
        if !ends {
            continue;
        }
        for k in 0..2 {
            assert!(!stale[k] || early[k], "variable {k}: {}", fail());
            seen += u32::from(stale[k]);
            unseen += u32::from(early[k] && !stale[k]);
        }
        if early == [false; 2] {
            clean += 1;
        } else {
            warned += 1;
        }
    }
    assert!(
        warned > 100 && clean > 100,
        "{warned} warned, {clean} clean"
    );
    assert!(seen > 4 * unseen, "{seen} seen, {unseen} not");
}
