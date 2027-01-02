//! The faults of the base with each option on: a gate read wrongly, and a call without an answer
//! that counts as unsatisfiable. The new solvers and calls of the options are among those.

use fc_ic3::{Config, Fault, Ic3Error};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::Outcome;

use crate::common::{cfg, run};

pub(crate) fn options() -> Vec<(&'static str, Config)> {
    vec![
        ("inn", Config { inn: true, ..cfg() }),
        (
            "pred_prop",
            Config {
                pred_prop: true,
                ..cfg()
            },
        ),
        (
            "abs_trans",
            Config {
                abs_trans: true,
                ..cfg()
            },
        ),
        (
            "abs_cst",
            Config {
                abs_cst: true,
                ..cfg()
            },
        ),
    ]
}

#[test]
fn a_mistake_in_the_encoder_is_refused_with_each_option() {
    for (name, base) in options() {
        let (mut refused, mut replayed) = (0, 0);
        for seed in 0..1500 {
            let ts = generate(seed).ts;
            let Ok(rep) = fc_oracle::check(&ts, &OracleLimits::default()) else {
                continue;
            };
            for (k, want) in rep.safety.iter().enumerate() {
                let c = Config {
                    property: k as u32,
                    fault: Some(Fault::WrongGate),
                    ..base.clone()
                };
                match (run(&ts, &c), want) {
                    (Err(Ic3Error::InvariantRejected(_)), _) => refused += 1,
                    (Err(Ic3Error::TraceRejected(_)), _) => replayed += 1,
                    (Ok((Outcome::Holds(_), _)), Verdict::Holds)
                    | (Ok((Outcome::Fails(_), _)), Verdict::Fails { .. })
                    | (Ok((Outcome::Unknown { .. }, _)), _) => {}
                    (o, v) => panic!("{name}, seed {seed} property {k}: {o:?} but {v:?}"),
                }
            }
        }
        println!("{name}: refused invariants {refused}, refused traces {replayed}");
        assert!(refused + replayed > 50, "{name}: {refused} {replayed}");
    }
}

#[test]
fn a_call_without_an_answer_that_counts_as_unsatisfiable_with_each_option() {
    for (name, base) in options() {
        let mut caught = 0;
        for seed in 0..1000 {
            let ts = generate(seed).ts;
            let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
            for (k, want) in rep.safety.iter().enumerate() {
                let mut conf = Config {
                    property: k as u32,
                    fault: Some(Fault::ExhaustedIsUnsat),
                    self_check: false,
                    ..base.clone()
                };
                conf.limits.conflicts_per_query = Some(0);
                // The planted mistake may end in a failed assertion of the engine.
                let res =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&ts, &conf)));
                caught += match (
                    res.unwrap_or_else(|_| Err(Ic3Error::BadInput("panic"))),
                    want,
                ) {
                    (
                        Err(
                            Ic3Error::BadInput("panic")
                            | Ic3Error::InvariantRejected(_)
                            | Ic3Error::TraceRejected(_),
                        ),
                        _,
                    ) => 1,
                    (
                        Ok((Outcome::Unknown { bound: Some(b) }, _)),
                        Verdict::Fails { depth, .. },
                    ) => u32::from(*depth <= b),
                    (Ok(_), _) => 0,
                    (Err(e), _) => panic!("{name}: {e}"),
                };
            }
        }
        println!("{name}: caught {caught}");
        assert!(caught > 0, "{name}");
    }
}

/// Without the fault a call that ends without an answer is `Unknown`, whatever the option.
#[test]
fn a_call_without_an_answer_is_unknown_with_each_option() {
    for (name, base) in options() {
        let mut unknown = 0;
        for seed in 0..300 {
            let ts = generate(seed).ts;
            for k in 0..ts.safety().len() {
                let mut conf = Config {
                    property: k as u32,
                    self_check: false,
                    ..base.clone()
                };
                conf.limits.conflicts_per_query = Some(0);
                match run(&ts, &conf) {
                    Ok((Outcome::Unknown { .. }, _)) => unknown += 1,
                    Ok(_) => {}
                    Err(e) => panic!("{name}: {e}"),
                }
            }
        }
        assert!(unknown > 20, "{name}: {unknown}");
    }
}
