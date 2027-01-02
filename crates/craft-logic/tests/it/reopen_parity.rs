//! Spike (#1716): does each command of the script, run in its own session on the committed and
//! compacted body, give the network the one-session run gives? For every row, every command is
//! run once in the continuing session (the reference) and once after a commit with compaction and
//! a reopen of the same prefix; the networks are compared node for node.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers on small fixed inputs"
)]

use craft_aiger::Aig;
use craft_bit::BitIr;
use craft_bit::aiger::{aig_to_module, module_to_aig};
use craft_bit::flat::Serial;
use craft_kernel::Job;
use craft_logic::dar::{Dc2Params, dc2_in};
use craft_logic::net::from_aig;
use craft_logic::network::{LocalLit, Reader};
use craft_logic::parity::{data_dir, read_aig, rows};
use craft_logic::prelude::*;
use craft_logic::recipe::{RECIPE_A_COMMANDS, command_in, fraig_script_in};
use craft_logic::script_cases::groups;
use craft_logic::{BitNet, OpenReport, isomorphic};

type Net<'a> = BitNet<&'a mut BitIr>;

fn step(net: &mut Net, cmd: &str) {
    match cmd {
        "&get -n; &fraig" => fraig_script_in(net, 3000, &Job::default()).unwrap(),
        "&dc2" => dc2_in(net, Dc2Params::default()),
        c => command_in(net, c).unwrap(),
    }
}

/// What a session holds that a pass can read, by the rank of the live nodes in id order.
#[derive(Debug, PartialEq, Eq)]
struct Snap {
    aig: Vec<(u32, u32, u32)>,
    gates: Vec<(bool, [(u32, bool); 2])>,
    levels: Vec<u32>,
    fanouts: Vec<Vec<(bool, u32)>>,
    outputs: Vec<(u32, bool)>,
}

fn snap(net: &Net) -> Snap {
    let n = net.num_ids();
    let live: Vec<u32> = (0..n).filter(|&i| net.is_live(i)).collect();
    let mut rank = vec![u32::MAX; n as usize];
    for (r, &id) in live.iter().enumerate() {
        rank[id as usize] = u32::try_from(r).unwrap();
    }
    let lit = |l: LocalLit| (rank[l.node() as usize], l.is_compl());
    let aig = craft_logic::plain::aig_of(net).unwrap();
    Snap {
        aig: aig.ands.iter().map(|g| (g.lhs, g.rhs0, g.rhs1)).collect(),
        gates: live
            .iter()
            .map(|&i| match net.and_fanins(i) {
                Some(f) => (true, [lit(f[0]), lit(f[1])]),
                None => (false, [(0, false); 2]),
            })
            .collect(),
        levels: live.iter().map(|&i| net.level(i)).collect(),
        fanouts: live
            .iter()
            .map(|&i| {
                net.fanouts(i)
                    .iter()
                    .map(|r| match r {
                        Reader::Gate(g) => (true, rank[g as usize]),
                        Reader::Out(s) => (false, s.0),
                    })
                    .collect()
            })
            .collect(),
        outputs: (0..net.num_outputs()).map(|k| lit(net.output(k))).collect(),
    }
}

fn module(aig: &Aig) -> (BitIr, craft_bit::BModuleId) {
    let x = from_aig(aig).unwrap();
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").unwrap();
    (ir, m)
}

fn open(ir: &mut BitIr, m: craft_bit::BModuleId) -> Net<'_> {
    let (net, rep) = BitNet::open(ir, m, &Serial).unwrap();
    assert_eq!(rep, OpenReport::default(), "the reopen is not clean");
    net
}

/// The result of each step in the continuing session.
fn reference(aig: &Aig, cmds: &[&str]) -> Vec<Snap> {
    let (mut ir, m) = module(aig);
    let mut net = open(&mut ir, m);
    cmds.iter()
        .map(|c| {
            step(&mut net, c);
            snap(&net)
        })
        .collect()
}

/// Step `k` after a reopen of the committed, compacted result of steps `0..k` run in one
/// session: the snapshot after the step.
fn isolated(aig: &Aig, cmds: &[&str], k: usize) -> (Snap, Snap) {
    let (mut ir, m) = module(aig);
    {
        let mut net = open(&mut ir, m);
        for c in &cmds[..k] {
            step(&mut net, c);
        }
        net.commit_compact_with(&Serial).unwrap();
    }
    let mut net = open(&mut ir, m);
    let pre = snap(&net);
    step(&mut net, cmds[k]);
    (pre, snap(&net))
}

/// Every command in its own session, chained: the final answer.
fn chained(aig: &Aig, cmds: &[&str]) -> Aig {
    let (mut ir, m) = module(aig);
    for c in cmds {
        let mut net = open(&mut ir, m);
        step(&mut net, c);
        net.commit_compact_with(&Serial).unwrap();
    }
    from_aig(&module_to_aig(&ir, m).unwrap()).unwrap().to_aig()
}

fn one_session(aig: &Aig, cmds: &[&str]) -> Aig {
    let (mut ir, m) = module(aig);
    {
        let mut net = open(&mut ir, m);
        for c in cmds {
            step(&mut net, c);
        }
        net.commit().unwrap();
    }
    from_aig(&module_to_aig(&ir, m).unwrap()).unwrap().to_aig()
}

/// The recorded rows: every pass folder with the commands of its script group, and the whole
/// script (both recipes) on the inputs of every pass folder.
fn inputs() -> Vec<(String, Aig, Vec<&'static str>)> {
    let mut full: Vec<&str> = RECIPE_A_COMMANDS.to_vec();
    full.push("&get -n; &fraig");
    full.push("&dc2");
    let mut inputs = Vec::new();
    for g in groups() {
        for r in rows(&data_dir(), &g.pass()).unwrap() {
            let a = read_aig(&r.input).unwrap();
            inputs.push((format!("{}/{}", g.pass(), r.name), a, g.commands.to_vec()));
        }
    }
    for pass in [
        "balance",
        "rewrite",
        "rewrite_z",
        "refactor",
        "refactor_z",
        "resub_k6n2",
        "dc2",
        "fraig",
        "strash",
    ] {
        for r in rows(&data_dir(), pass).unwrap() {
            if let Ok(a) = read_aig(&r.input)
                && from_aig(&a).is_ok()
            {
                inputs.push((format!("{pass}/{}", r.name), a, full.clone()));
            }
        }
    }
    inputs
}

/// A session reopened on the committed and compacted result of the commands before it gives,
/// for every command of every recorded row, the answer of the session that continues: the same
/// answer as an AIG, node for node, and the same fanout sets (the order of a list differs after
/// a reopen, which is why the serial reference mode stays one session for the whole script), and
/// the chain of one session for each command ends in the network of the one-session run.
#[test]
fn reopen_chain_equals_one_session_on_every_recorded_row() {
    let (mut rows_n, mut transitions) = (0, 0);
    for (name, aig, cmds) in &inputs() {
        rows_n += 1;
        let refs = reference(aig, cmds);
        for k in 0..cmds.len() {
            transitions += 1;
            let (pre, post) = isolated(aig, cmds, k);
            assert_eq!(
                post.aig, refs[k].aig,
                "{name} command {k} `{}`: the answer",
                cmds[k]
            );
            assert_eq!(
                post.outputs, refs[k].outputs,
                "{name} command {k}: the outputs"
            );
            assert_eq!(
                post.levels, refs[k].levels,
                "{name} command {k}: the levels"
            );
            let sorted = |s: &Snap| {
                let mut f = s.fanouts.clone();
                for v in &mut f {
                    v.sort_unstable();
                }
                f
            };
            assert_eq!(
                sorted(&post),
                sorted(&refs[k]),
                "{name} command {k}: the fanout sets"
            );
            if k > 0 {
                assert_eq!(
                    pre.aig,
                    refs[k - 1].aig,
                    "{name} before command {k}: the answer"
                );
                assert_eq!(
                    sorted(&pre),
                    sorted(&refs[k - 1]),
                    "{name} before command {k}"
                );
            }
        }
        let (one, chain) = (one_session(aig, cmds), chained(aig, cmds));
        assert!(
            isomorphic(&from_aig(&one).unwrap(), &from_aig(&chain).unwrap()),
            "{name}: the chain of sessions is not the one-session network"
        );
    }
    assert!(rows_n >= 100, "the recorded rows are read: {rows_n}");
    assert!(
        transitions >= 1000,
        "the transitions are run: {transitions}"
    );
}
