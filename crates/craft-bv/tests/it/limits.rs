//! A formula that is too large is an error with a code, and the work stops at the limit.

use craft_bv::blast::Blaster;
use craft_bv::limits::{Caps, Count};
use craft_bv::parse::{parse, parse_with};
use craft_bv::solve::{Options, TOO_LARGE, solve_with};
use craft_bv::{Answer, Arena, Op};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

/// The script of a formula with `terms` in the assertion.
fn script(decls: &str, body: &str) -> String {
    format!("(set-logic QF_BV){decls}(assert {body})(check-sat)")
}

fn run(text: &str, options: &Options) -> Result<Answer, craft_api::diag::Diagnostic> {
    let s = parse(text).unwrap();
    let mut sat = BatSolver::default();
    solve_with(
        &s.arena,
        &s.assertions,
        &mut sat,
        Budget::UNLIMITED,
        &Job::default(),
        options,
    )
    .map(|o| o.answer)
}

/// The options with circuits only and the limits `caps`.
fn with(caps: Caps) -> Options {
    Options {
        caps,
        ..Options::circuits(None)
    }
}

const DECLS: &str = "(declare-const x (_ BitVec 8))(declare-const y (_ BitVec 8))\
                     (declare-const z (_ BitVec 8))";
const BODY: &str = "(= (bvmul (bvadd x y) (bvxor x z)) (bvlshr y (bvadd z #x01)))";

fn is_too_large(r: Result<Answer, craft_api::diag::Diagnostic>, count: Count) {
    let Err(e) = r else {
        panic!("the formula is over its limit: {r:?}");
    };
    assert_eq!(e.code(), &TOO_LARGE, "{}", e.message);
    assert!(e.message.contains(count.name()), "{}", e.message);
}

#[test]
fn a_formula_inside_its_limits_is_decided() {
    let r = run(&script(DECLS, BODY), &with(Caps::default()));
    assert!(matches!(r, Ok(Answer::Sat(_))), "{r:?}");
}

#[test]
fn too_many_terms_is_an_error() {
    let caps = Caps {
        terms: 5,
        ..Caps::default()
    };
    is_too_large(run(&script(DECLS, BODY), &with(caps)), Count::Terms);
}

#[test]
fn too_many_limbs_is_an_error() {
    let c = format!("#x{}", "a5".repeat(32));
    let text = script(
        "(declare-const w (_ BitVec 256))",
        &format!("(not (= (bvadd w {c}) (bvmul w {c})))"),
    );
    let caps = Caps {
        limbs: 3,
        ..Caps::default()
    };
    is_too_large(run(&text, &with(caps)), Count::Limbs);
    assert!(run(&text, &with(Caps::default())).is_ok());
}

#[test]
fn too_many_nodes_is_an_error() {
    let caps = Caps {
        nodes: 60,
        ..Caps::default()
    };
    is_too_large(run(&script(DECLS, BODY), &with(caps)), Count::Nodes);
}

#[test]
fn too_many_bits_is_an_error() {
    let caps = Caps {
        bits: 20,
        ..Caps::default()
    };
    is_too_large(run(&script(DECLS, BODY), &with(caps)), Count::Bits);
}

/// The circuit of a product stops at the limit: the graph has no more nodes than it, whatever the
/// width.
#[test]
fn a_product_stops_at_the_limit_of_nodes() {
    let mut a = Arena::default();
    let (x, y) = (a.var("x", 4096), a.var("y", 4096));
    let p = a.mk_mul(x, y);
    let mut b = Blaster::default();
    b.set_caps(Caps {
        nodes: 1000,
        ..Caps::default()
    });
    b.blast(&a, &[p]);
    assert_eq!(b.too_large().map(|e| e.count), Some(Count::Nodes));
    assert_eq!(b.aig.len(), 1000);
}

/// The limit of the terms is read by the parser too.
#[test]
fn the_arena_keeps_the_first_count_over_its_limit() {
    let mut a = Arena::default();
    a.set_caps(Caps {
        terms: 2,
        ..Caps::default()
    });
    let x = a.var("x", 8);
    let y = a.var("y", 8);
    assert!(a.too_large().is_none());
    a.mk_add(x, y);
    let e = a.too_large().unwrap();
    assert_eq!((e.count, e.limit), (Count::Terms, 2));
}

/// The nodes that a circuit asks for after its graph is full.
fn refused(op: craft_bv::Op, width: u32) -> u64 {
    let mut a = Arena::default();
    let (x, y) = (a.var("x", width), a.var("y", width));
    let t = a.intern(op, width, [x.0, y.0, 0]);
    let mut b = Blaster::default();
    // The inputs fit, and the circuit does not.
    b.set_caps(Caps {
        nodes: 2 * width + 1000,
        ..Caps::default()
    });
    b.blast(&a, &[t]);
    assert_eq!(b.too_large().map(|e| e.count), Some(Count::Nodes));
    b.aig.refused()
}

/// The rows of a product stop at the first one after the graph is full: what is asked after it
/// is about one row, not all of them. Without the exit it is about the square of the width.
#[test]
fn a_product_asks_for_no_node_after_the_graph_is_full() {
    let r = refused(Op::Mul, 512);
    assert!(r < 2 * 512, "{r} nodes were refused");
}

/// The steps of a divider stop in the same way.
#[test]
fn a_divider_asks_for_no_node_after_the_graph_is_full() {
    for op in [Op::Udiv, Op::Urem] {
        let r = refused(op, 256);
        assert!(r < 8 * 256, "{op:?}: {r} nodes were refused");
    }
}

/// The reader stops at the limit of its terms and of its limbs, with the message of the count.
#[test]
fn the_reader_stops_at_the_limit_of_the_terms() {
    let text = script(DECLS, BODY);
    let caps = Caps {
        terms: 5,
        ..Caps::default()
    };
    let e = parse_with(&text, caps).err().expect("over the limit");
    assert!(e.to_string().contains(Count::Terms.name()), "{e}");
    assert!(parse_with(&text, Caps::default()).is_ok());
    let c = format!("#x{}", "a5".repeat(32));
    let text = script(
        "(declare-const w (_ BitVec 256))",
        &format!("(= (bvadd w {c}) {c})"),
    );
    let caps = Caps {
        limbs: 3,
        ..Caps::default()
    };
    let e = parse_with(&text, caps).err().expect("over the limit");
    assert!(e.to_string().contains(Count::Limbs.name()), "{e}");
}
