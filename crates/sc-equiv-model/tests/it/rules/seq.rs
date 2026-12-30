//! Per-rule tests of registers, resets and clock gates, from IEEE 1800-2023 [@ieee1800-2023].
//!
//! Every `check_<rule>` encodes a small design with the given rules, runs the AIG on input
//! sequences through `sc_equiv_aig::eval`, and compares the register outputs with expected
//! values written from the clauses: 9.4.2 (the event control of the flip-flop process), 9.2.2.4
//! (`always_ff`: the process runs at the clock event, a reset in the event list acts at once)
//! and 11.4.11 (a conditional on an x condition merges its arms, Table 11-20). The expected
//! values are literal data in the checks, not computed by the encoder. Values are compared bit
//! by bit: an x bit is `None`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::unwrap_used,
    reason = "small test harness"
)]

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{Aig, AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{Encoding, XLit};
use sc_equiv_model::ir::net_inst_name;
use sc_equiv_model::ir::{
    Bit4, Bits4, Conn, DeclName, Dir, Edge, Inst, InstTarget, Latch, Level, Model, Module,
    ModuleId, Node, Op, Port, Reg, RegName, Sig, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};

pub type Res = Result<(), String>;
type Bx = Vec<Option<bool>>;

// ---- builders -----------------------------------------------------------------------------

pub struct B(pub Module);

impl B {
    pub fn new(name: &str) -> B {
        B(Module {
            name: name.to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    pub fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    pub fn input(&mut self, name: &str, width: u32) -> SigId {
        let sig = self.sig(width);
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir: Dir::In,
            sig,
        });
        sig
    }
    pub fn output(&mut self, name: &str, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir: Dir::Out,
            sig,
        });
    }
    pub fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    pub fn konst(&mut self, c: Bits4) -> SigId {
        let w = c.width();
        self.node(Op::Const(c), &[], w)
    }
    /// A register; returns its position and its output.
    pub fn reg(&mut self, clk: SigId, d: SigId, width: u32) -> (usize, SigId) {
        let q = self.sig(width);
        self.0.regs.push(Reg {
            name: RegName(vec![]),
            clk,
            edge: Edge::Pos,
            d,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q,
        });
        (self.0.regs.len() - 1, q)
    }
}

pub fn model(modules: Vec<Module>) -> Model {
    Model {
        modules,
        top: ModuleId(0),
        wires: std::collections::BTreeMap::new(),
    }
}

fn pos(clk: &str) -> ClockSpec {
    ClockSpec::One {
        port: clk.to_owned(),
        edge: Edge::Pos,
    }
}

fn bits(w: u32, v: u64) -> Vec<bool> {
    (0..w).map(|i| v >> i & 1 == 1).collect()
}

fn cat(parts: &[Vec<bool>]) -> Vec<bool> {
    parts.concat()
}

fn num(b: &[Option<bool>]) -> Option<u64> {
    b.iter()
        .enumerate()
        .try_fold(0u64, |acc, (i, bit)| bit.map(|v| acc | (u64::from(v) << i)))
}

fn word(w: u32, v: u64) -> Bx {
    bits(w, v).into_iter().map(Some).collect()
}

fn msgs(d: &[Diagnostic]) -> Vec<(String, String)> {
    d.iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

fn fmt(d: &[Diagnostic]) -> String {
    msgs(d)
        .iter()
        .map(|(c, m)| format!("{c}: {m}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Encodes `m` and returns the AIG with the bits of `outs`.
fn encode(
    m: &Model,
    clock: &ClockSpec,
    enc: Encoding,
    rules: &Rules,
    outs: &[SigId],
) -> Result<(Aig, Vec<Vec<XLit>>), String> {
    let nets = clock_nets_with(m, clock, rules).map_err(|d| fmt(&d))?;
    let mut b = AigBuilder::new();
    let blasted = one_clock(m, &nets, enc, rules, &mut b).map_err(|d| fmt(&d))?;
    let lits = outs
        .iter()
        .map(|s| {
            blasted
                .sigs
                .get(s)
                .cloned()
                .ok_or_else(|| format!("sig {} has no value", s.0))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((b.finish().map_err(|e| e.to_string())?, lits))
}

/// The values of `outs` in every step: per step, per output, per bit (`None` is x).
pub fn run(
    m: &Model,
    clock: &ClockSpec,
    enc: Encoding,
    rules: &Rules,
    steps: &[Vec<bool>],
    init: &[bool],
    outs: &[SigId],
) -> Result<Vec<Vec<Bx>>, String> {
    let (aig, lits) = encode(m, clock, enc, rules, outs)?;
    let init: Vec<bool> = aig
        .latches()
        .iter()
        .enumerate()
        .map(|(i, l)| match l.init {
            Init::One => true,
            Init::Zero => false,
            Init::Free => init.get(i).copied().unwrap_or(false),
        })
        .collect();
    // The bits of a clock beside data are inputs that nothing reads: any value will do.
    let unread = aig.inputs().filter(|i| i.0.starts_with("unread_")).count();
    let row = |(t, row): (usize, &Vec<bool>)| {
        let missing = aig.num_inputs().saturating_sub(row.len()).min(unread);
        let more = (0..missing).map(|k| (t + k) % 2 == 0);
        row.iter().copied().chain(more).collect()
    };
    let trace = Trace {
        init,
        steps: steps.iter().enumerate().map(row).collect(),
    };
    trace.check_shape(&aig).map_err(|e| e.to_string())?;
    let ev = eval(&aig, &trace);
    Ok((0..steps.len())
        .map(|t| {
            lits.iter()
                .map(|bs| {
                    bs.iter()
                        .map(|b| (!ev.value(t, b.x)).then(|| ev.value(t, b.v)))
                        .collect()
                })
                .collect()
        })
        .collect())
}

pub fn expect_nums(what: &str, got: &[Vec<Bx>], out: usize, want: &[Option<u64>]) -> Res {
    let g: Vec<Option<u64>> = got.iter().map(|s| num(&s[out])).collect();
    if g == want {
        Ok(())
    } else {
        Err(format!(
            "{what}: the clause gives {want:?}, the encoding gives {g:?}"
        ))
    }
}

fn expect_bits(what: &str, got: &[Vec<Bx>], out: usize, want: &[Bx]) -> Res {
    let g: Vec<Bx> = got.iter().map(|s| s[out].clone()).collect();
    if g == want {
        Ok(())
    } else {
        Err(format!(
            "{what}: the clause gives {want:?}, the encoding gives {g:?}"
        ))
    }
}

pub fn codes(r: Result<impl Sized, Vec<Diagnostic>>) -> Vec<(String, String)> {
    match r {
        Ok(_) => vec![],
        Err(d) => msgs(&d),
    }
}

fn has(found: &[(String, String)], code: &str, needle: &str) -> Res {
    if found.iter().any(|(c, m)| c == code && m.contains(needle)) {
        Ok(())
    } else {
        Err(format!("expected {code} with `{needle}`, found {found:#?}"))
    }
}

pub const BOTH: [Encoding; 2] = [Encoding::Dual, Encoding::Two];

// ---- registers and resets -------------------------------------------------------------------

/// 9.2.2.4: a reset in the sensitivity list acts at once, not at the next clock event. With
/// `always_ff @(posedge clk or posedge rst)` the output is the reset value in the step where
/// `rst` is 1, and the stored value is the reset value afterwards.
pub fn check_async_reset_visible_in_active_step(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v = b.konst(Bits4::from_u64(2, 2));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    b.output("q", q);
    let m = model(vec![b.0]);
    // (d, rst) per step. Step 1: rst is 1 while the stored value is 1: q shows 2 at once.
    // Step 2: the stored value is the reset value 2. Step 3: d of step 2 is captured.
    let steps =
        [(1, false), (1, true), (3, false), (3, false)].map(|(d, r)| cat(&[bits(2, d), vec![r]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(2), Some(2), Some(3)],
        )?;
    }
    // An active-low reset.
    let mut b2 = B::new("top");
    let clk = b2.input("clk", 1);
    let d = b2.input("d", 2);
    let rst = b2.input("rst", 1);
    let (r, q) = b2.reg(clk, d, 2);
    b2.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v2 = b2.konst(Bits4::from_u64(2, 2));
    b2.0.regs[r].async_rst = Some((rst, Level::Low, v2));
    b2.output("q", q);
    let m2 = model(vec![b2.0]);
    let steps = [(1, true), (1, false), (3, true)].map(|(d, r)| cat(&[bits(2, d), vec![r]]));
    let got = run(&m2, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    expect_nums("active low", &got, 0, &[Some(0), Some(2), Some(2)])
}

/// 9.2.2.4: a synchronous reset is read at the clock event, so it loads at the next step; the
/// control order of the model puts it over the enable.
pub fn check_sync_reset_acts_next_step(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let e = b.input("e", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 3)));
    b.0.regs[r].en = Some(e);
    b.output("q", q);
    let m = model(vec![b.0]);
    // (d, rst, e). Step 1 has rst = 1 and e = 0: q still shows the captured d = 1, and the
    // reset value 3 is loaded although e is 0. Step 3 shows 3 (held, e = 0 in step 2).
    let steps = [
        (1, false, true),
        (1, true, false),
        (2, false, false),
        (2, false, true),
    ]
    .map(|(d, r, e)| cat(&[bits(2, d), vec![r], vec![e]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(3), Some(3)],
        )?;
    }
    Ok(())
}

/// 11.4.11 Table 11-20: an x control merges its two values. An x asynchronous reset merges the
/// reset value with the held value (the visible output) and with the next value (the stored
/// value). The reset is `x & a`: x while the input `a` is 1, a definite 0 while `a` is 0
/// (Table 11-11).
pub fn check_async_reset_x_merges(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let a = b.input("a", 1);
    let x = b.konst(Bits4::repeat(Bit4::X, 1));
    let rst = b.node(Op::And, &[x, a], 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v = b.konst(Bits4::from_u64(2, 1));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps =
        [(1, true), (2, true), (0, false), (0, false)].map(|(d, a)| cat(&[bits(2, d), vec![a]]));
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    // Step 0: reset value 01 against stored 00: bit 0 differs (x), bit 1 agrees (0). Stored
    //   next = merge(01, d = 01) = 01.
    // Step 1: q = merge(01, 01) = 01. Stored next = merge(01, d = 10) = xx.
    // Step 2: the reset is a definite 0, so q is the stored value xx. Stored next = d = 00.
    // Step 3: q = 00.
    expect_bits(
        "x reset",
        &got,
        0,
        &[
            vec![None, Some(false)],
            word(2, 1),
            vec![None, None],
            word(2, 0),
        ],
    )
}

/// 11.4.8 Table 11-13: x is not tracked as a variable. `r ^ r` of a register whose initial
/// value is an x constant is x in step 0 (x ^ x is x), not 0.
pub fn check_reconvergent_x_stays_x(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let (i, r) = b.reg(clk, d, 1);
    b.0.regs[i].init = Some(Bits4::repeat(Bit4::X, 1));
    let q = b.node(Op::Xor, &[r, r], 1);
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [vec![false], vec![false]];
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    // Step 0: r is x, so r ^ r is x. Step 1: r = d = 0, so r ^ r is 0.
    expect_bits("gold", &got, 0, &[vec![None], word(1, 0)])
}

/// Rule "free start" (owner decision): a gold register without an initial value starts at its
/// own arbitrary 0 or 1 per bit, not x. Its value latches are free (they take the value of the
/// trace) and its x rail is 0 in step 0. A register with a synchronous reset only is not reset
/// at the start either. An x constant still gives x: a register that loads one is x after the
/// load.
pub fn check_unreset_gold_starts_free(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 0)));
    b.output("q", q);
    let x = b.konst(Bits4::repeat(Bit4::X, 1));
    let (_, qx) = b.reg(clk, x, 1);
    b.output("qx", qx);
    let m = model(vec![b.0]);
    let (aig, _) = encode(&m, &pos("clk"), Encoding::Dual, rules, &[q, qx])?;
    // Every value latch is free and every x latch starts at 0: a value latch then an x latch
    // per bit.
    let inits: Vec<Init> = aig.latches().iter().map(|l| l.init).collect();
    let want = [Init::Free, Init::Zero].repeat(3);
    if inits != want {
        return Err(format!(
            "free start: the latches start at {inits:?}, the rule gives {want:?}"
        ));
    }
    let steps = [(3, false), (2, false)].map(|(d, r)| cat(&[bits(2, d), vec![r]]));
    for (start, v0) in [(false, 0), (true, 3)] {
        let got = run(
            &m,
            &pos("clk"),
            Encoding::Dual,
            rules,
            &steps,
            &[start; 6],
            &[q, qx],
        )?;
        expect_bits(
            &format!("gold, free start {start}"),
            &got,
            0,
            &[word(2, v0), word(2, 3)],
        )?;
        expect_bits(
            &format!("gold x register, free start {start}"),
            &got,
            1,
            &[word(1, u64::from(start)), vec![None]],
        )?;
    }
    Ok(())
}

/// The implementation side has no x: a register without an initial value starts at a free
/// value, so both values occur in step 0 and nothing else is fixed.
pub fn check_unreset_impl_is_free(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let (_, q) = b.reg(clk, d, 1);
    b.output("q", q);
    let m = model(vec![b.0]);
    let (aig, _) = encode(&m, &pos("clk"), Encoding::Two, rules, &[q])?;
    if aig.latches().len() != 1 {
        return Err(format!("{} latches, want 1", aig.latches().len()));
    }
    let steps = [vec![false], vec![false]];
    let a = run(
        &m,
        &pos("clk"),
        Encoding::Two,
        rules,
        &steps,
        &[false],
        &[q],
    )?;
    let b2 = run(&m, &pos("clk"), Encoding::Two, rules, &steps, &[true], &[q])?;
    if num(&a[0][0]) != Some(0) || num(&b2[0][0]) != Some(1) {
        return Err(format!(
            "step 0 must follow the free initial value, got {:?} and {:?}",
            a[0][0], b2[0][0]
        ));
    }
    Ok(())
}

/// `Reg.init` sets the initial value: dual, the value and x latches start at the value's bits;
/// two-valued, the defined bits start at their value and the x bits are free.
pub fn check_reg_init_sets_initial_value(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 3);
    let (r, q) = b.reg(clk, d, 3);
    b.0.regs[r].init = Some(Bits4::new(vec![Bit4::One, Bit4::Zero, Bit4::X]));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [bits(3, 5), bits(3, 5)];
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    expect_bits(
        "dual",
        &got,
        0,
        &[vec![Some(true), Some(false), None], word(3, 5)],
    )?;
    // Two-valued: bits 0 and 1 are fixed, bit 2 follows the free initial value.
    let lo = run(
        &m,
        &pos("clk"),
        Encoding::Two,
        rules,
        &steps,
        &[false; 3],
        &[q],
    )?;
    let hi = run(
        &m,
        &pos("clk"),
        Encoding::Two,
        rules,
        &steps,
        &[true; 3],
        &[q],
    )?;
    if lo[0][0] != vec![Some(true), Some(false), Some(false)]
        || hi[0][0] != vec![Some(true), Some(false), Some(true)]
    {
        return Err(format!(
            "two-valued init: got {:?} and {:?}",
            lo[0][0], hi[0][0]
        ));
    }
    Ok(())
}

/// The enable holds the register while 0 and no reset is active.
pub fn check_enable_holds(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let e = b.input("e", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.0.regs[r].en = Some(e);
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps =
        [(3, true), (1, false), (2, true), (0, false)].map(|(d, e)| cat(&[bits(2, d), vec![e]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(3), Some(3), Some(2)],
        )?;
    }
    // An x enable merges the held and the next value.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let e = b.konst(Bits4::repeat(Bit4::X, 1));
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 1));
    b.0.regs[r].en = Some(e);
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [bits(2, 1), bits(2, 3), bits(2, 3)];
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    // Held 01, next 01: defined. Then held 01, next 11: bit 1 is x. Then x stays x there.
    expect_bits(
        "x enable",
        &got,
        0,
        &[word(2, 1), word(2, 1), vec![Some(true), None]],
    )
}

// ---- clock tracing --------------------------------------------------------------------------

pub fn check_clock_none_combinational(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let a = b.input("a", 2);
    let c = b.input("c", 2);
    let y = b.node(Op::And, &[a, c], 2);
    b.output("y", y);
    let m = model(vec![b.0]);
    let steps = [(3, 1), (2, 3)].map(|(a, c)| cat(&[bits(2, a), bits(2, c)]));
    for enc in BOTH {
        let (aig, _) = encode(&m, &ClockSpec::None, enc, rules, &[y])?;
        if !aig.latches().is_empty() {
            return Err("a combinational design has no AIG latch".to_owned());
        }
        let got = run(&m, &ClockSpec::None, enc, rules, &steps, &[], &[y])?;
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(1), Some(2)])?;
    }
    Ok(())
}

pub fn check_clock_none_with_register(rules: &Rules) -> Res {
    // A register.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let (_, q) = b.reg(clk, d, 1);
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &ClockSpec::None, rules));
    has(
        &found,
        "EQV0315",
        "has 1 registers, the first is register 0 in the top module",
    )?;
    // A latch.
    let mut b = B::new("top");
    let en = b.input("en", 1);
    let d = b.input("d", 1);
    let q = b.sig(1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en,
        en_level: Level::High,
        d,
        q,
    });
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &ClockSpec::None, rules));
    has(&found, "EQV0315", "has 1 latches")?;
    // A register inside an instance.
    let mut sub = B::new("sub");
    let sc = sub.input("clk", 1);
    let sd = sub.input("d", 1);
    let (_, sq) = sub.reg(sc, sd, 1);
    sub.output("q", sq);
    let mut top = B::new("top");
    let c = top.input("clk", 1);
    let d = top.input("d", 1);
    let q = top.sig(1);
    top.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            Conn {
                port: "clk".into(),
                dir: Dir::In,
                sig: c,
            },
            Conn {
                port: "d".into(),
                dir: Dir::In,
                sig: d,
            },
            Conn {
                port: "q".into(),
                dir: Dir::Out,
                sig: q,
            },
        ],
    });
    top.output("q", q);
    let found = codes(clock_nets_with(
        &model(vec![top.0, sub.0]),
        &ClockSpec::None,
        rules,
    ));
    has(&found, "EQV0315", "instance `u`")
}

pub fn check_clock_traced_through_instance_ports(rules: &Rules) -> Res {
    let mut sub = B::new("sub");
    let sc = sub.input("clk", 1);
    let sd = sub.input("d", 2);
    let (r, sq) = sub.reg(sc, sd, 2);
    sub.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    sub.output("q", sq);
    let mut top = B::new("top");
    let c = top.input("clk", 1);
    let d = top.input("d", 2);
    let q = top.sig(2);
    top.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            Conn {
                port: "clk".into(),
                dir: Dir::In,
                sig: c,
            },
            Conn {
                port: "d".into(),
                dir: Dir::In,
                sig: d,
            },
            Conn {
                port: "q".into(),
                dir: Dir::Out,
                sig: q,
            },
        ],
    });
    top.output("q", q);
    let m = model(vec![top.0, sub.0]);
    let steps = [2, 1, 3].map(|d| bits(2, d));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(0), Some(2), Some(1)])?;
    }
    // A callee can read the clock as data.
    let mut sub = B::new("sub");
    let sc = sub.input("clk", 1);
    let y = sub.node(Op::RedXor, &[sc], 1);
    sub.output("y", y);
    let mut top = B::new("top");
    let c = top.input("clk", 1);
    let y = top.sig(1);
    top.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            Conn {
                port: "clk".into(),
                dir: Dir::In,
                sig: c,
            },
            Conn {
                port: "y".into(),
                dir: Dir::Out,
                sig: y,
            },
        ],
    });
    top.output("y", y);
    let m = model(vec![top.0, sub.0]);
    // The one input is the level of the clock.
    for enc in BOTH {
        let steps = [vec![true], vec![false]];
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[y])?;
        expect_nums(&format!("the level, {enc:?}"), &got, 0, &[Some(1), Some(0)])?;
    }
    Ok(())
}

pub fn check_clock_traced_through_identity_assign(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let c1 = b.node(Op::Concat, &[clk], 1);
    let c2 = b.node(Op::Slice { lo: 0, width: 1 }, &[c1], 1);
    let (r, q) = b.reg(c2, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [2, 1].map(|d| bits(2, d));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(0), Some(2)])?;
    }
    Ok(())
}

/// A clock that logic and registers read has one level in each step: an input after those of the ports. An inverter and
/// a vector on the way hand it on as they hand on any bit.
pub fn check_clock_read_as_data(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let a = b.input("a", 1);
    let y = b.node(Op::And, &[clk, a], 1);
    let not = b.node(Op::Not, &[clk], 1);
    let v = b.node(Op::Concat, &[not, a, clk], 3);
    let same = b.konst(Bits4::from_u64(3, 0b011));
    let is = b.node(Op::Eq, &[v, same], 1);
    // The clock as the data of a register on the clock itself, which is on a bit of the vector.
    let ck = b.node(Op::Slice { lo: 0, width: 1 }, &[v], 1);
    let (r, q) = b.reg(ck, clk, 1);
    b.0.regs[r].init = Some(Bits4::from_u64(1, 0));
    for (n, s) in [("y", y), ("is", is), ("q", q)] {
        b.output(n, s);
    }
    let m = model(vec![b.0]);
    // a and the level.
    let steps = [(1, 1), (1, 0), (0, 1), (0, 0), (1, 1)];
    let rows = steps.map(|(a, l)| vec![a == 1, l == 1]);
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &rows, &[], &[y, is, q])?;
        let of = |v: [u64; 5]| v.map(Some);
        expect_nums(&format!("y, {enc:?}"), &got, 0, &of([1, 0, 0, 0, 1]))?;
        expect_nums(&format!("is, {enc:?}"), &got, 1, &of([1, 0, 0, 0, 1]))?;
        expect_nums(&format!("q, {enc:?}"), &got, 2, &of([0, 1, 0, 1, 0]))?;
    }
    // Logic on the clock that clocks a register is a different refusal.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let a = b.input("a", 1);
    let n = b.node(Op::Or, &[clk, a], 1);
    let (_, q) = b.reg(n, d, 1);
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &pos("clk"), rules));
    has(&found, "EQV0318", "node 0 (Or)")?;
    if found.iter().any(|(c, _)| c == "EQV0316" || c == "EQV0317") {
        return Err(format!("only EQV0318 expected, found {found:#?}"));
    }
    // A clock on the input of a library cell is read as data, and is one of its compared bits.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let y = b.sig(1);
    b.0.insts.push(Inst {
        name: net_inst_name("icg").unwrap(),
        target: InstTarget::Cell(sc_equiv_model::ir::CellTarget::new("ICG")),
        conns: vec![
            Conn {
                port: "CK".into(),
                dir: Dir::In,
                sig: clk,
            },
            Conn {
                port: "Q".into(),
                dir: Dir::Out,
                sig: y,
            },
        ],
    });
    b.output("y", y);
    let found = codes(clock_nets_with(&model(vec![b.0]), &pos("clk"), rules));
    if found.is_empty() {
        Ok(())
    } else {
        Err(format!("the clock at the input of a cell: {found:?}"))
    }
}

/// A gated clock as data is the clock and what the latch shows: the enable of the last opening edge, or, for a reader at
/// this edge, the enable of now. The inputs after those of the ports are the level and whether the latch still follows.
pub fn check_gated_clock_read_as_data(rules: &Rules) -> Res {
    for node in [true, false] {
        let (mut m, _) = gate_design(node);
        let top = &mut m.modules[0];
        let and = top.nodes.iter().find(|n| matches!(n.op, Op::And));
        let g = and.map_or_else(|| top.clock_gates[0].gclk, |n| n.out);
        let y = SigId(u32::try_from(top.sigs.len()).unwrap());
        top.sigs.push(Sig {
            width: 1,
            name: None,
        });
        top.nodes.push(Node {
            // No wiring for the clock trace, so it reads the level.
            op: Op::RedAnd,
            args: vec![g],
            out: y,
        });
        top.ports.push(Port {
            name: DeclName::parse("g").unwrap(),
            dir: Dir::Out,
            sig: y,
        });
        // The enable, the level and whether the latch follows, and the value of the clock. The latch holds the enable of
        // the step before, 0 at the start.
        let steps = [
            (1, 1, 0, 0),
            (0, 1, 0, 1),
            (1, 1, 1, 1),
            (0, 0, 0, 0),
            (0, 1, 1, 0),
            (1, 1, 0, 0),
            (1, 0, 1, 0),
            (0, 1, 0, 1),
        ];
        let row = |&(en, l, w, _): &(u8, u8, u8, u64)| {
            let te = node.then_some(false);
            [Some(en == 1), te, Some(l == 1), Some(w == 1)]
                .into_iter()
                .flatten()
                .collect()
        };
        let rows: Vec<Vec<bool>> = steps.iter().map(row).collect();
        let want: Vec<Option<u64>> = steps.iter().map(|s| Some(s.3)).collect();
        for enc in BOTH {
            let got = run(&m, &pos("clk"), enc, rules, &rows, &[], &[y])?;
            expect_nums(&format!("node {node}, {enc:?}"), &got, 0, &want)?;
        }
    }
    Ok(())
}

// ---- clock gates ----------------------------------------------------------------------------

/// A toggle register behind a gate. With `node` the gate is a `ClockGate` node with `en` and
/// `te` inputs; otherwise it is the standard latch form with one input `en` (and `te` is
/// absent). Returns the model and the register output.
pub fn gate_design(node: bool) -> (Model, SigId) {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let gclk;
    if node {
        let te = b.input("te", 1);
        gclk = b.sig(1);
        b.0.clock_gates
            .push(sc_equiv_model::ir::ClockGate { clk, en, te, gclk });
    } else {
        let q = b.sig(1);
        b.0.latches.push(Latch {
            name: RegName(vec![]),
            en: clk,
            en_level: Level::Low,
            d: en,
            q,
        });
        gclk = b.node(Op::And, &[clk, q], 1);
    }
    let rq = b.sig(1);
    let nq = b.node(Op::Not, &[rq], 1);
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk: gclk,
        edge: Edge::Pos,
        d: nq,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: Some(Bits4::from_u64(1, 0)),
        q: rq,
    });
    b.output("q", rq);
    (model(vec![b.0]), rq)
}

pub fn check_standard_clock_gate_becomes_enable(rules: &Rules) -> Res {
    let (m, q) = gate_design(false);
    let steps: Vec<Vec<bool>> = [true, false, true, true, false]
        .iter()
        .map(|e| vec![*e])
        .collect();
    // The register toggles at the edge of a step whose enable is 1.
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(1), Some(0), Some(1)],
        )?;
    }
    Ok(())
}

/// `&&` of the clock and the latch is `&` of them (11.4.7, 11.4.8), so it is the gate as well. `||`, an
/// inverse and a latch of two bits are none.
pub fn check_gate_by_logical_and(rules: &Rules) -> Res {
    let gate = |op: &Op, args: fn(SigId, SigId) -> Vec<SigId>, width: u32| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let en = b.input("en", width);
        let q = b.sig(width);
        b.0.latches.push(Latch {
            name: RegName(vec![]),
            en: clk,
            en_level: Level::Low,
            d: en,
            q,
        });
        let gclk = b.node(op.clone(), &args(clk, q), 1);
        let rq = b.sig(1);
        let nq = b.node(Op::Not, &[rq], 1);
        b.0.regs.push(Reg {
            name: RegName(vec![]),
            clk: gclk,
            edge: Edge::Pos,
            d: nq,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: Some(Bits4::from_u64(1, 0)),
            q: rq,
        });
        b.output("q", rq);
        (model(vec![b.0]), rq)
    };
    let steps: Vec<Vec<bool>> = [true, false, true, true, false]
        .iter()
        .map(|e| vec![*e])
        .collect();
    for args in [|c, q| vec![c, q], |c, q| vec![q, c]] {
        let (m, q) = gate(&Op::LogAnd, args, 1);
        for enc in BOTH {
            let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
            expect_nums(
                &format!("&& {enc:?}"),
                &got,
                0,
                &[Some(0), Some(1), Some(1), Some(0), Some(1)],
            )?;
        }
    }
    for (op, width) in [(Op::LogOr, 1), (Op::Or, 1), (Op::Xor, 1), (Op::LogAnd, 2)] {
        let (m, _) = gate(&op, |c, q| vec![c, q], width);
        let found = codes(clock_nets_with(&m, &pos("clk"), rules));
        has(&found, "EQV0314", "latch 0 in the top module")
            .map_err(|e| format!("{op:?} of {width} bits: {e}"))?;
    }
    Ok(())
}

/// The latch output may pass a one-bit identity copy (the mapping of a variable) before the `and`.
pub fn check_gate_latch_through_identity_copy(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let q = b.sig(1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en: clk,
        en_level: Level::Low,
        d: en,
        q,
    });
    let copy = b.node(Op::Concat, &[q], 1);
    let gclk = b.node(Op::And, &[clk, copy], 1);
    let rq = b.sig(1);
    let nq = b.node(Op::Not, &[rq], 1);
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk: gclk,
        edge: Edge::Pos,
        d: nq,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: Some(Bits4::from_u64(1, 0)),
        q: rq,
    });
    b.output("q", rq);
    let m = model(vec![b.0]);
    let steps: Vec<Vec<bool>> = [true, false, true, true, false]
        .iter()
        .map(|e| vec![*e])
        .collect();
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[rq])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(1), Some(0), Some(1)],
        )?;
    }
    // A second reader of the copy is not a gate.
    let mut b2 = B::new("top");
    let clk = b2.input("clk", 1);
    let en = b2.input("en", 1);
    let q = b2.sig(1);
    b2.0.latches.push(Latch {
        name: RegName(vec![]),
        en: clk,
        en_level: Level::Low,
        d: en,
        q,
    });
    let copy = b2.node(Op::Concat, &[q], 1);
    let gclk = b2.node(Op::And, &[clk, copy], 1);
    let (_, rq) = b2.reg(gclk, copy, 1);
    b2.output("q", rq);
    let found = codes(clock_nets_with(&model(vec![b2.0]), &pos("clk"), rules));
    has(&found, "EQV0314", "standard clock gate form")
}

pub fn check_gate_latch_holds_no_state(rules: &Rules) -> Res {
    let (m, q) = gate_design(false);
    // The latch of the gate holds no state across steps: only the register has AIG latches.
    let (dual, _) = encode(&m, &pos("clk"), Encoding::Dual, rules, &[q])?;
    let (two, _) = encode(&m, &pos("clk"), Encoding::Two, rules, &[q])?;
    if dual.latches().len() != 2 || two.latches().len() != 1 {
        return Err(format!(
            "AIG latches: dual {}, two-valued {}; want 2 and 1",
            dual.latches().len(),
            two.latches().len()
        ));
    }
    Ok(())
}

pub fn check_clock_gate_te_opens_gate(rules: &Rules) -> Res {
    let (m, q) = gate_design(true);
    // (en, te): closed, te only, en only, closed.
    let steps =
        [(false, false), (false, true), (true, false), (false, false)].map(|(e, t)| vec![e, t]);
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(0), Some(1), Some(0)],
        )?;
    }
    Ok(())
}

pub fn check_x_gate_enable_merges_held_and_next(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let en = b.konst(Bits4::repeat(Bit4::X, 1));
    let te = b.konst(Bits4::repeat(Bit4::Zero, 1));
    let gclk = b.sig(1);
    b.0.clock_gates
        .push(sc_equiv_model::ir::ClockGate { clk, en, te, gclk });
    let (r, q) = b.reg(gclk, d, 1);
    b.0.regs[r].init = Some(Bits4::from_u64(1, 0));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [vec![false], vec![true], vec![true]];
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    // Held 0 and next 0 agree: 0. Held 0 and next 1 differ: x. x stays x while next is 1.
    expect_bits(
        "x gate",
        &got,
        0,
        &[vec![Some(false)], vec![Some(false)], vec![None]],
    )
}

pub fn check_latch_transparent_high_is_refused(rules: &Rules) -> Res {
    let (mut m, _) = gate_design(false);
    m.modules[0].latches[0].en_level = Level::High;
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(
        &found,
        "EQV0314",
        "latch 0 in the top module is not in the standard clock gate form",
    )
}

pub fn check_or_form_is_refused(rules: &Rules) -> Res {
    let (mut m, _) = gate_design(false);
    for n in &mut m.modules[0].nodes {
        if matches!(n.op, Op::And) {
            n.op = Op::Or;
        }
    }
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(&found, "EQV0314", "latch 0")?;
    has(&found, "EQV0318", "node 0 (Or)")
}

/// A bare `clk & enable` without a latch is no clock gate: its enable could change while the
/// clock is high.
pub fn check_and_without_latch_is_refused(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 1);
    let g = b.node(Op::And, &[clk, en], 1);
    let (_, q) = b.reg(g, d, 1);
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &pos("clk"), rules));
    has(&found, "EQV0318", "node 0 (And)")
}

pub fn check_gate_on_other_clock_is_refused(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let clk2 = b.input("clk2", 1);
    let d = b.input("d", 1);
    let (_, q) = b.reg(clk2, d, 1);
    let _ = clk;
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &pos("clk"), rules));
    has(
        &found,
        "EQV0317",
        "register 0 in the top module is not clocked by a clock of the run",
    )?;
    // A clock gate node on the other clock.
    let (mut m, _) = gate_design(true);
    let top = &mut m.modules[0];
    let c2 = SigId(u32::try_from(top.sigs.len()).unwrap());
    top.sigs.push(Sig {
        width: 1,
        name: None,
    });
    top.ports.push(Port {
        name: DeclName::parse("clk2").unwrap(),
        dir: Dir::In,
        sig: c2,
    });
    top.clock_gates[0].clk = c2;
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(&found, "EQV0317", "clock gate 0 in the top module")
}

pub fn check_negedge_reg_is_refused(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let (r, q) = b.reg(clk, d, 1);
    b.0.regs[r].edge = Edge::Neg;
    b.output("q", q);
    let found = codes(clock_nets_with(&model(vec![b.0]), &pos("clk"), rules));
    has(
        &found,
        "EQV0317",
        "clocked on the Neg edge, but the run uses the Pos edge",
    )
}

/// The verifier takes a latch as a cut point of a combinational path, so a loop through a
/// latch passes it. One-clock mode accepts no latch except the standard gate latch, so the
/// loop is refused before any encoding.
pub fn check_loop_through_latch_is_refused(rules: &Rules) -> Res {
    // A data latch whose data depends on its own output.
    let mut b = B::new("top");
    let _clk = b.input("clk", 1);
    let g = b.input("g", 1);
    let a = b.input("a", 1);
    let q = b.sig(1);
    let d = b.node(Op::Xor, &[q, a], 1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en: g,
        en_level: Level::High,
        d,
        q,
    });
    b.output("q", q);
    let m = model(vec![b.0]);
    sc_equiv_model::verify::verify(&m)
        .map_err(|d| format!("the verifier must pass: {}", fmt(&d)))?;
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(&found, "EQV0314", "latch 0 in the top module")?;
    // A gate latch whose output is also read by its own data logic.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let q = b.sig(1);
    let d = b.node(Op::Not, &[q], 1);
    b.0.latches.push(Latch {
        name: RegName(vec![]),
        en: clk,
        en_level: Level::Low,
        d,
        q,
    });
    let g = b.node(Op::And, &[clk, q], 1);
    let a = b.input("a", 1);
    let (_, rq) = b.reg(g, a, 1);
    b.output("q", rq);
    let m = model(vec![b.0]);
    sc_equiv_model::verify::verify(&m)
        .map_err(|d| format!("the verifier must pass: {}", fmt(&d)))?;
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(&found, "EQV0314", "latch 0 in the top module")
}

/// The latch form against the enable form: two half-steps per cycle (the clock low, then high),
/// the clock starting high with every latch state, every enable value in that first high phase
/// and every history of four cycles of (enable while low, enable while high). The reference is
/// a half-step simulation of the latch (transparent while the clock is low; a process on
/// `posedge gclk` with `gclk = clk & q` runs at a 0 to 1 change of `gclk`, IEEE 1800-2023
/// 9.4.2) written here: it holds while the clock is high, so an enable that changes in the high
/// phase makes no edge. The encoding sees only the enable of each cycle. Both encodings.
pub fn check_gate_rule_matches_latch_form_exhaustively(rules: &Rules) -> Res {
    let (m, q) = gate_design(false);
    let (mut count, mut differs) = (0, 0);
    for enc in BOTH {
        let (aig, lits) = encode(&m, &pos("clk"), enc, rules, &[q])?;
        for s in [false, true] {
            for b_init in [false, true] {
                for hist in 0u32..256 {
                    let cycle = |i: usize| -> (bool, bool) {
                        let h = hist >> (2 * i) & 3;
                        (h & 1 == 1, h & 2 == 2)
                    };
                    let (mut clk, mut latch, mut r) = (true, s, false);
                    // The first high phase: the latch holds `s` whatever the enable `b_init`
                    // does. A gate without the latch follows the enable and would see an edge.
                    let mut gclk = clk && latch;
                    let (mut bg, mut br) = (b_init, false);
                    let mut want = Vec::new();
                    let mut broken = Vec::new();
                    for i in 0..4 {
                        let (low_en, high_en) = cycle(i);
                        want.push(r);
                        broken.push(br);
                        for (c, en) in [(false, low_en), (true, high_en)] {
                            let g2 = c && en;
                            if g2 && !bg {
                                br = !br;
                            }
                            bg = g2;
                            clk = c;
                            if !clk {
                                latch = en;
                            }
                            let g = clk && latch;
                            if g && !gclk {
                                r = !r;
                            }
                            gclk = g;
                        }
                    }
                    if broken != want {
                        differs += 1;
                    }
                    let trace = Trace {
                        init: vec![false; aig.latches().len()],
                        steps: (0..4).map(|i| vec![cycle(i).0]).collect(),
                    };
                    let ev = eval(&aig, &trace);
                    let got: Vec<bool> = (0..4).map(|t| ev.value(t, lits[0][0].v)).collect();
                    let x: Vec<bool> = (0..4).map(|t| ev.value(t, lits[0][0].x)).collect();
                    if got != want || x.iter().any(|b| *b) {
                        return Err(format!(
                            "{enc:?}, latch state {s}, history {hist:08b}: the latch form gives \
                             {want:?}, the enable form gives {got:?} (x {x:?})"
                        ));
                    }
                    count += 1;
                }
            }
        }
    }
    // The reference must tell a gate with a latch from one without.
    if count == 2048 && differs > 0 {
        Ok(())
    } else {
        Err(format!(
            "{count} cases, {differs} where a gate without latch differs"
        ))
    }
}

// ---- control order, nested gates, x controls ----------------------------------------------------

/// A `ClockGate` node with a constant 0 test enable; returns the gated clock.
fn gate(b: &mut B, clk: SigId, en: SigId) -> SigId {
    let te = b.konst(Bits4::from_u64(1, 0));
    let gclk = b.sig(1);
    b.0.clock_gates
        .push(sc_equiv_model::ir::ClockGate { clk, en, te, gclk });
    gclk
}

/// A select (`case`) on the output of a register with an asynchronous reset, with a constant x
/// bit in a label that no wildcard covers: 1364.1 5.5 refuses it (`EQV0311`). The label is read
/// by a node that follows the asynchronous reset, so the analysis must see it there.
pub fn check_x_label_on_async_reset_output_is_eqv0311(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v = b.konst(Bits4::from_u64(2, 1));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    let label = b.konst(Bits4::new(vec![Bit4::One, Bit4::X]));
    let one = b.konst(Bits4::from_u64(1, 1));
    let zero = b.konst(Bits4::from_u64(1, 0));
    let y = b.node(
        Op::Select {
            form: sc_equiv_model::ir::SelectForm::Case,
            wild: vec![],
        },
        &[q, label, one, zero],
        1,
    );
    b.output("y", y);
    let m = model(vec![b.0]);
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    has(
        &found,
        "EQV0311",
        "node 4 (Select) in the top module has a label 0 with an x or z at bit 1",
    )
}

/// The output of a register with an asynchronous reset is the reset value in the step where the
/// reset is active, also for the nodes that read it (9.2.2.4: the reset acts at once).
pub fn check_node_reads_async_reset_output(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v = b.konst(Bits4::from_u64(2, 2));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    let y = b.node(Op::Not, &[q], 2);
    b.output("y", y);
    let m = model(vec![b.0]);
    let steps = [(1, false), (1, true), (3, false)].map(|(d, r)| cat(&[bits(2, d), vec![r]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[y])?;
        // q is 0, 2 (reset active), 2 (stored reset value): y = ~q.
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(3), Some(1), Some(1)])?;
    }
    Ok(())
}

/// The verifier takes a register as a cut. A reset that is computed from the output of its own
/// register is a loop: the output shows the reset value while the reset is active.
pub fn check_async_reset_loop_is_eqv0322(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let q = b.sig(1);
    let rst = b.node(Op::Not, &[q], 1);
    let v = b.konst(Bits4::from_u64(1, 1));
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk,
        edge: Edge::Pos,
        d,
        en: None,
        sync_rst: None,
        async_rst: Some((rst, Level::High, v)),
        init: None,
        q,
    });
    b.output("q", q);
    let m = model(vec![b.0]);
    sc_equiv_model::verify::verify(&m)
        .map_err(|d| format!("the verifier must pass: {}", fmt(&d)))?;
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    has(
        &found,
        "EQV0322",
        "the asynchronous reset of register 0 in the top module depends on the output",
    )?;
    if found.iter().any(|(c, _)| c == "EQV0320") {
        return Err(format!("EQV0322 only, found {found:#?}"));
    }
    Ok(())
}

/// A closed gate means no edge: a synchronous reset is read at the edge, so it does not load
/// while the gate is closed (9.4.2: the process does not run).
pub fn check_sync_reset_needs_the_gate_edge(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let g = gate(&mut b, clk, en);
    let (r, q) = b.reg(g, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 3)));
    b.output("q", q);
    let m = model(vec![b.0]);
    // (en, d, rst): the gate is closed in step 0 with rst = 1; open in step 1 with rst = 0.
    let steps = [(false, 1, true), (true, 2, false), (false, 0, false)]
        .map(|(e, d, r)| cat(&[vec![e], bits(2, d), vec![r]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(0), Some(0), Some(2)])?;
    }
    Ok(())
}

/// An asynchronous reset acts without an edge, also while the gate is closed.
pub fn check_async_reset_beats_a_closed_gate(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let d = b.input("d", 2);
    let rst = b.input("rst", 1);
    let g = gate(&mut b, clk, en);
    let (r, q) = b.reg(g, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    let v = b.konst(Bits4::from_u64(2, 3));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [(false, 1, false), (false, 1, true), (false, 1, false)]
        .map(|(e, d, r)| cat(&[vec![e], bits(2, d), vec![r]]));
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        // Step 1: the reset is active (3 at once) and the stored value becomes 3 with the gate
        // closed; step 2 shows it.
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(0), Some(3), Some(3)])?;
    }
    Ok(())
}

/// A gate on a gated clock: the edge needs both enables.
pub fn check_nested_gates_need_both_enables(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let e1 = b.input("e1", 1);
    let e2 = b.input("e2", 1);
    let g1 = gate(&mut b, clk, e1);
    let g2 = gate(&mut b, g1, e2);
    let rq = b.sig(1);
    let nq = b.node(Op::Not, &[rq], 1);
    b.0.regs.push(Reg {
        name: RegName(vec![]),
        clk: g2,
        edge: Edge::Pos,
        d: nq,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: Some(Bits4::from_u64(1, 0)),
        q: rq,
    });
    b.output("q", rq);
    let m = model(vec![b.0]);
    // (e1, e2): both, only e1, only e2, both, neither.
    let steps = [
        (true, true),
        (true, false),
        (false, true),
        (true, true),
        (false, false),
    ]
    .map(|(a, c)| vec![a, c]);
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[rq])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(1), Some(1), Some(0)],
        )?;
    }
    Ok(())
}

/// An x synchronous reset merges the reset value with the next value.
pub fn check_x_sync_reset_merges(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let rst = b.konst(Bits4::repeat(Bit4::X, 1));
    let (r, q) = b.reg(clk, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.0.regs[r].sync_rst = Some((rst, Bits4::from_u64(2, 3)));
    b.output("q", q);
    let m = model(vec![b.0]);
    let steps = [1, 3, 3].map(|d| bits(2, d));
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    // merge(11, 01) = 1x; merge(11, 11) = 11.
    expect_bits(
        "x sync reset",
        &got,
        0,
        &[word(2, 0), vec![Some(true), None], word(2, 3)],
    )
}

/// An x data input of the latch of a standard gate is an x enable: the register merges its held
/// and next value (toggle: they differ, so the bit is x from step 1 on).
pub fn check_x_latch_gate_enable_merges(rules: &Rules) -> Res {
    let (mut m, q) = gate_design(false);
    let top = &mut m.modules[0];
    let x = SigId(u32::try_from(top.sigs.len()).unwrap());
    top.sigs.push(Sig {
        width: 1,
        name: None,
    });
    top.nodes.push(Node {
        op: Op::Const(Bits4::repeat(Bit4::X, 1)),
        args: vec![],
        out: x,
    });
    top.latches[0].d = x;
    let steps = [vec![false], vec![false], vec![false]];
    let got = run(&m, &pos("clk"), Encoding::Dual, rules, &steps, &[], &[q])?;
    expect_bits(
        "x latch gate",
        &got,
        0,
        &[vec![Some(false)], vec![None], vec![None]],
    )
}

/// A gated clock that crosses an instance port clocks the register inside the instance.
pub fn check_gated_clock_across_an_instance_port(rules: &Rules) -> Res {
    let mut sub = B::new("sub");
    let sc = sub.input("clk", 1);
    let rq = sub.sig(1);
    let nq = sub.node(Op::Not, &[rq], 1);
    sub.0.regs.push(Reg {
        name: RegName(vec![]),
        clk: sc,
        edge: Edge::Pos,
        d: nq,
        en: None,
        sync_rst: None,
        async_rst: None,
        init: Some(Bits4::from_u64(1, 0)),
        q: rq,
    });
    sub.output("q", rq);
    let mut top = B::new("top");
    let clk = top.input("clk", 1);
    let en = top.input("en", 1);
    let g = gate(&mut top, clk, en);
    let q = top.sig(1);
    top.0.insts.push(Inst {
        name: net_inst_name("u").unwrap(),
        target: InstTarget::Module(ModuleId(1)),
        conns: vec![
            Conn {
                port: "clk".into(),
                dir: Dir::In,
                sig: g,
            },
            Conn {
                port: "q".into(),
                dir: Dir::Out,
                sig: q,
            },
        ],
    });
    top.output("q", q);
    let m = model(vec![top.0, sub.0]);
    let steps: Vec<Vec<bool>> = [true, false, true, true].iter().map(|e| vec![*e]).collect();
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(1), Some(0)],
        )?;
    }
    Ok(())
}

/// The inverse of the clock is the other edge: a register on `not clk` is the falling edge
/// register, and a latch enabled by `not clk` at a high level is the gate latch of the clock.
pub fn check_inverted_clock_is_the_other_edge(rules: &Rules) -> Res {
    // A register at the positive edge of `not clk`.
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 2);
    let n = b.node(Op::Not, &[clk], 1);
    let (r, q) = b.reg(n, d, 2);
    b.0.regs[r].init = Some(Bits4::from_u64(2, 0));
    b.output("q", q);
    let m = model(vec![b.0]);
    let neg = ClockSpec::One {
        port: "clk".to_owned(),
        edge: Edge::Neg,
    };
    let steps = [2, 1, 3].map(|d| bits(2, d));
    for enc in BOTH {
        let got = run(&m, &neg, enc, rules, &steps, &[], &[q])?;
        expect_nums(&format!("{enc:?}"), &got, 0, &[Some(0), Some(2), Some(1)])?;
    }
    let found = codes(clock_nets_with(&m, &pos("clk"), rules));
    has(
        &found,
        "EQV0317",
        "clocked on the Neg edge, but the run uses the Pos edge",
    )?;
    // The standard gate latch enabled through a `not`.
    let (mut m, q) = gate_design(false);
    let top = &mut m.modules[0];
    let clk = top.ports[0].sig;
    let n = SigId(u32::try_from(top.sigs.len()).unwrap());
    top.sigs.push(Sig {
        width: 1,
        name: None,
    });
    top.nodes.push(Node {
        op: Op::Not,
        args: vec![clk],
        out: n,
    });
    top.latches[0].en = n;
    top.latches[0].en_level = Level::High;
    let steps: Vec<Vec<bool>> = [true, false, true, true, false]
        .iter()
        .map(|e| vec![*e])
        .collect();
    for enc in BOTH {
        let got = run(&m, &pos("clk"), enc, rules, &steps, &[], &[q])?;
        expect_nums(
            &format!("{enc:?}"),
            &got,
            0,
            &[Some(0), Some(1), Some(1), Some(0), Some(1)],
        )?;
    }
    Ok(())
}

/// A z on an asynchronous reset is a z into logic: EQV0311, named by the register and not by an
/// internal node number.
pub fn check_z_on_async_reset_names_the_register(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let d = b.input("d", 1);
    let rst = b.konst(Bits4::repeat(Bit4::Z, 1));
    let (r, q) = b.reg(clk, d, 1);
    let v = b.konst(Bits4::from_u64(1, 0));
    b.0.regs[r].async_rst = Some((rst, Level::High, v));
    b.output("q", q);
    let m = model(vec![b.0]);
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    has(
        &found,
        "EQV0311",
        "the asynchronous reset of register 0 in the top module may be z at bit 0",
    )?;
    if found.iter().any(|(_, m)| m.contains("4294967295")) {
        return Err(format!(
            "no internal node number expected, found {found:#?}"
        ));
    }
    Ok(())
}

// ---- z on the controls and data of registers and latches ---------------------------------------

#[derive(Clone, Copy)]
enum ZInto {
    Data,
    Enable,
    SyncReset,
    GateEnable,
    GateTest,
    LatchData,
}

/// A z constant into one control or data input is a z into logic (IEEE 1364.1-2002 5.5): EQV0311
/// naming the input. Every other input of the design is a constant 0, so only that input is
/// named.
fn z_into(which: ZInto, rules: &Rules) -> Res {
    let (m, want) = if matches!(which, ZInto::LatchData) {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let z = b.konst(Bits4::repeat(Bit4::Z, 1));
        let zero = b.konst(Bits4::from_u64(1, 0));
        let lq = b.sig(1);
        b.0.latches.push(Latch {
            name: RegName(vec![]),
            en: clk,
            en_level: Level::Low,
            d: z,
            q: lq,
        });
        let g = b.node(Op::And, &[clk, lq], 1);
        let (_, q) = b.reg(g, zero, 1);
        b.output("q", q);
        let m = model(vec![b.0]);
        (m, "latch 0 in the top module: the data may be z at bit 0")
    } else {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let z = b.konst(Bits4::repeat(Bit4::Z, 1));
        let zero = b.konst(Bits4::from_u64(1, 0));
        let (data, clock, want) = match which {
            ZInto::Data => (
                z,
                clk,
                "register 0 in the top module: the data may be z at bit 0",
            ),
            ZInto::GateEnable | ZInto::GateTest => {
                let gclk = b.sig(1);
                let (en, te, want) = if matches!(which, ZInto::GateEnable) {
                    (
                        z,
                        zero,
                        "clock gate 0 in the top module: the enable may be z at bit 0",
                    )
                } else {
                    (
                        zero,
                        z,
                        "clock gate 0 in the top module: the test enable may be z at bit 0",
                    )
                };
                b.0.clock_gates
                    .push(sc_equiv_model::ir::ClockGate { clk, en, te, gclk });
                (zero, gclk, want)
            }
            _ => (zero, clk, ""),
        };
        let (r, q) = b.reg(clock, data, 1);
        let want = match which {
            ZInto::Enable => {
                b.0.regs[r].en = Some(z);
                "register 0 in the top module: the enable may be z at bit 0"
            }
            ZInto::SyncReset => {
                b.0.regs[r].sync_rst = Some((z, Bits4::from_u64(1, 1)));
                "register 0 in the top module: the synchronous reset may be z at bit 0"
            }
            _ => want,
        };
        b.output("q", q);
        (model(vec![b.0]), want)
    };
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    has(&found, "EQV0311", want)
}

pub fn check_z_on_register_data(rules: &Rules) -> Res {
    z_into(ZInto::Data, rules)
}

pub fn check_z_on_register_enable(rules: &Rules) -> Res {
    z_into(ZInto::Enable, rules)
}

pub fn check_z_on_sync_reset(rules: &Rules) -> Res {
    z_into(ZInto::SyncReset, rules)
}

pub fn check_z_on_gate_enable(rules: &Rules) -> Res {
    z_into(ZInto::GateEnable, rules)
}

pub fn check_z_on_gate_test_enable(rules: &Rules) -> Res {
    z_into(ZInto::GateTest, rules)
}

pub fn check_z_on_latch_data(rules: &Rules) -> Res {
    z_into(ZInto::LatchData, rules)
}

/// With a z source in the design, a top input and the output of a library cell may be z; the
/// stored value of a register never is, because a z on its data is refused. So a shift register
/// behind a pad is refused at the pad, not at the second stage.
pub fn check_z_source_taints_inputs_and_cell_outputs_not_register_state(rules: &Rules) -> Res {
    let build = |z_source: bool| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let a = b.input("a", 1);
        let y = b.sig(1);
        b.0.insts.push(Inst {
            name: net_inst_name("u").unwrap(),
            target: InstTarget::Cell(sc_equiv_model::ir::CellTarget::new("BUF")),
            conns: vec![
                Conn {
                    port: "A".into(),
                    dir: Dir::In,
                    sig: a,
                },
                Conn {
                    port: "Y".into(),
                    dir: Dir::Out,
                    sig: y,
                },
            ],
        });
        if z_source {
            let z = b.konst(Bits4::repeat(Bit4::Z, 1));
            let (_, q0) = b.reg(clk, z, 1);
            b.output("q0", q0);
        }
        let (_, q1) = b.reg(clk, a, 1);
        let (_, q2) = b.reg(clk, q1, 1);
        let (_, q3) = b.reg(clk, y, 1);
        b.output("q2", q2);
        b.output("q3", q3);
        (model(vec![b.0]), q2)
    };
    // No z source: nothing is refused and the shift register shifts.
    let (m, q2) = build(false);
    let steps = [vec![true, false], vec![false, false], vec![false, false]];
    let got = run(&m, &pos("clk"), Encoding::Two, rules, &steps, &[], &[q2])?;
    expect_nums("no z source", &got, 0, &[Some(0), Some(0), Some(1)])?;
    // A z source: register 0 (the z), register 1 (a top input) and register 3 (a cell output)
    // are named; register 2 reads a register and is not.
    let (m, _) = build(true);
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    for r in [0, 1, 3] {
        has(
            &found,
            "EQV0311",
            &format!("register {r} in the top module: the data may be z at bit 0"),
        )?;
    }
    if found.iter().any(|(_, m)| m.contains("register 2 ")) {
        return Err(format!("register 2 reads a register, found {found:#?}"));
    }
    Ok(())
}

/// A z in a constant reset value or in the initial value is a z that is loaded into the register:
/// EQV0311 naming the value.
pub fn check_z_in_reset_values_and_init(rules: &Rules) -> Res {
    let design = |which: u8| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let zero = b.konst(Bits4::from_u64(1, 0));
        let z = Bits4::repeat(Bit4::Z, 1);
        let (r, q) = b.reg(clk, zero, 1);
        match which {
            0 => b.0.regs[r].sync_rst = Some((zero, z)),
            1 => {
                let v = b.konst(z);
                b.0.regs[r].async_rst = Some((zero, Level::High, v));
            }
            _ => b.0.regs[r].init = Some(z),
        }
        b.output("q", q);
        model(vec![b.0])
    };
    let cases = [
        (
            0,
            "register 0 in the top module: the synchronous reset value has a z at bit 0",
        ),
        (
            1,
            "register 0 in the top module: the asynchronous reset value may be z at bit 0",
        ),
        (
            2,
            "register 0 in the top module: the initial value has a z at bit 0",
        ),
    ];
    for (which, want) in cases {
        let m = design(which);
        let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
        let found = codes(one_clock(
            &m,
            &nets,
            Encoding::Dual,
            rules,
            &mut AigBuilder::new(),
        ));
        has(&found, "EQV0311", want)?;
    }
    Ok(())
}

/// At most 16 items are reported; the last message counts the others.
pub fn check_z_report_is_capped_with_a_count(rules: &Rules) -> Res {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let z = b.konst(Bits4::repeat(Bit4::Z, 1));
    for k in 0..20 {
        let (_, q) = b.reg(clk, z, 1);
        b.output(&format!("q{k}"), q);
    }
    let m = model(vec![b.0]);
    let nets = clock_nets_with(&m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
    let found = codes(one_clock(
        &m,
        &nets,
        Encoding::Dual,
        rules,
        &mut AigBuilder::new(),
    ));
    if found.len() != 16 {
        return Err(format!("{} diagnostics, want 16: {found:#?}", found.len()));
    }
    has(
        &found,
        "EQV0311",
        "register 0 in the top module: the data may be z at bit 0",
    )?;
    let last = &found[15].1;
    if !last.contains("register 15 in the top module") || !last.ends_with("; and 4 more") {
        return Err(format!("last message: {last}"));
    }
    Ok(())
}

/// IEEE 1364.1-2002 5.5 (p. 13): a z may reach a three-state driver and nothing else. The net of
/// a three-state driver as the data of a register is refused with `EQV0311`; the same driver
/// that only reaches an output is encoded.
pub fn check_tristate_net_into_a_register_is_eqv0311(rules: &Rules) -> Res {
    let build = |into_reg: bool| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let en = b.input("en", 1);
        let d = b.input("d", 1);
        let y = b.sig(1);
        b.0.nodes.push(Node {
            op: Op::Tristate { en, d },
            args: vec![],
            out: y,
        });
        let (_, q) = b.reg(clk, if into_reg { y } else { d }, 1);
        b.output("y", y);
        b.output("q", q);
        model(vec![b.0])
    };
    let run = |m: &Model| {
        let nets = clock_nets_with(m, &pos("clk"), rules).map_err(|d| fmt(&d))?;
        Ok::<_, String>(codes(one_clock(
            m,
            &nets,
            Encoding::Dual,
            rules,
            &mut AigBuilder::new(),
        )))
    };
    has(&run(&build(true))?, "EQV0311", "data may be z")?;
    let ok = run(&build(false))?;
    if ok.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "a driver that reaches only an output is refused: {ok:#?}"
        ))
    }
}

/// A choice whose arms are one signal keeps its rules: a z that decides it and an x in a label are
/// refused (`EQV0311`), as with two arms.
pub fn check_choice_of_one_signal_refuses_a_z(rules: &Rules) -> Res {
    use sc_equiv_model::ir::SelectForm::{Case, Cond};
    for (is_case, want) in [
        (false, "has an operand 0 that may be z"),
        (true, "has a label 0 with an x or z"),
    ] {
        let mut b = B::new("top");
        let (a, d) = (b.input("a", 1), b.input("d", 2));
        let bad = b.konst(Bits4::new(vec![if is_case { Bit4::X } else { Bit4::Z }]));
        let choice = if is_case {
            b.node(
                Op::Select {
                    form: Case,
                    wild: vec![],
                },
                &[a, bad, d, d],
                2,
            )
        } else {
            b.node(Op::Mux { form: Cond }, &[bad, d, d], 2)
        };
        b.output("y", choice);
        let m = model(vec![b.0]);
        let spec = sc_equiv_model::seq::ClockSpec::None;
        let nets = clock_nets_with(&m, &spec, rules).map_err(|d| fmt(&d))?;
        let r = one_clock(&m, &nets, Encoding::Dual, rules, &mut AigBuilder::new());
        has(&codes(r), "EQV0311", want)?;
    }
    Ok(())
}

/// An x that a conditional gives a label is an unknown 0 or 1, also when both arms are the same
/// constant (`c ? 1'bx : 1'bx`), and an x that wiring gives it is refused (`EQV0311`), also when the
/// arms of the select are one signal. Both hold with and without the folds of what is read.
pub fn check_label_x_of_a_choice_is_an_unknown_bit(rules: &Rules) -> Res {
    use sc_equiv_model::ir::SelectForm::{Case, Cond};
    let build = |wired: bool, one_arm: bool| {
        let mut b = B::new("top");
        let (s, c) = (b.input("s", 2), b.input("c", 1));
        let (d, e) = (b.input("d", 1), b.input("e", 1));
        let x = b.konst(Bits4::repeat(Bit4::X, 1));
        let choice = b.node(Op::Mux { form: Cond }, &[c, x, x], 1);
        let label = b.node(Op::Concat, &[c, if wired { x } else { choice }], 2);
        let select = Op::Select {
            form: Case,
            wild: vec![],
        };
        let other = if one_arm { d } else { e };
        let y = b.node(select, &[s, label, d, other], 1);
        b.output("y", y);
        (model(vec![b.0]), y)
    };
    let spec = sc_equiv_model::seq::ClockSpec::None;
    for narrow in [true, false] {
        let rules = &rules.with_read_bits_only(narrow);
        let what = format!("with the bits that are read only {narrow}");
        for one_arm in [false, true] {
            let r = encode(&build(true, one_arm).0, &spec, Encoding::Dual, rules, &[]);
            match r {
                Err(e)
                    if e.contains("EQV0311")
                        && e.contains("has a label 0 with an x or z at bit 0") => {}
                r => return Err(format!("{what}: {:?} for a wired x", r.map(|_| ()))),
            }
        }
        // `{s, c, d, e}`: the label is `{c, x}`. Another high bit takes the default, the same one
        // may match, so the bit is defined only where `d` and `e` agree.
        let (m, y) = build(false, false);
        let rows: Vec<[u64; 4]> = vec![
            [0, 0, 1, 1],
            [1, 0, 1, 0],
            [2, 0, 1, 0],
            [2, 1, 0, 1],
            [1, 1, 0, 1],
        ];
        let steps: Vec<Vec<bool>> = { rows.iter() }
            .map(|[s, c, d, e]| cat(&[bits(2, *s), bits(1, *c), bits(1, *d), bits(1, *e)]))
            .collect();
        let got = run(&m, &spec, Encoding::Dual, rules, &steps, &[], &[y])?;
        let want = [Some(1), None, Some(0), None, Some(1)];
        expect_nums(&what, &got, 0, &want)?;
    }
    Ok(())
}

/// Clause 11.4.11, Table 11-20: a bit merged with itself is itself, so a choice between arms that are
/// all one signal is this signal, under an x condition too. The sum below the choice is then in the
/// tree of the sum above it, and the bits of that sum that nothing reads change nothing: the source
/// `y = (35'(a) + 35'(b) + 35'(p))[33:0]` with `p = a * b` given again in an arm has the gates of the sum of
/// the low bits.
pub fn check_choice_of_one_signal_is_a_copy(rules: &Rules) -> Res {
    use sc_equiv_model::ir::SelectForm;
    let (n, w) = (6u32, 7u32);
    let design = |source: bool| {
        let mut b = B::new("top");
        let clk = b.input("clk", 1);
        let (s, x, y) = (b.input("s", 1), b.input("x", n), b.input("y", n));
        let (_, never) = b.reg(clk, s, 1);
        let p = b.node(Op::Mul, &[x, y], n);
        let z = if source {
            // Copies of the product, one for each arm.
            let c1 = b.node(Op::Concat, &[p], n);
            let c2 = b.node(Op::Slice { lo: 0, width: n }, &[p], n);
            let form = SelectForm::Cond;
            let inner = b.node(Op::Mux { form }, &[s, c1, c2], n);
            let label = b.konst(Bits4::from_u64(1, 1));
            let (form, wild) = (SelectForm::Case, vec![]);
            let p = b.node(Op::Select { form, wild }, &[never, label, inner, c1], n);
            let all = [x, y, p].map(|a| {
                b.node(
                    Op::Ext {
                        signed: true,
                        width: w,
                    },
                    &[a],
                    w,
                )
            });
            let sum = b.node(Op::Add, &[all[0], all[1]], w);
            let sum = b.node(Op::Add, &[sum, all[2]], w);
            // Nothing reads the top bits, and the node that does is read by nothing.
            let top = Op::Slice {
                lo: n,
                width: w - n,
            };
            let unused = b.node(top, &[sum], w - n);
            b.0.sigs[unused.index()].name = Some(DeclName::parse("unused").unwrap());
            b.node(Op::Slice { lo: 0, width: n }, &[sum], n)
        } else {
            let sum = b.node(Op::Add, &[x, y], n);
            b.node(Op::Add, &[sum, p], n)
        };
        b.output("z", z);
        (model(vec![b.0]), z)
    };
    let ((ms, zs), (mn, zn)) = (design(true), design(false));
    let one = |m: &Model, z: SigId| encode(m, &pos("clk"), Encoding::Dual, rules, &[z]);
    let (source, narrow) = (one(&ms, zs)?.0.num_ands(), one(&mn, zn)?.0.num_ands());
    if source != narrow {
        return Err(format!(
            "{source} gates for the source, {narrow} for the sum"
        ));
    }
    let numbers: Vec<(u64, u64)> = (0..64).map(|k| (k * 37 % 64, k * 11 % 64)).collect();
    let steps: Vec<Vec<bool>> = { numbers.iter() }
        .map(|(x, y)| cat(&[bits(1, x & 1), bits(n, *x), bits(n, *y)]))
        .collect();
    let want: Vec<Option<u64>> = { numbers.iter() }
        .map(|(x, y)| Some((x + y + x * y) % 64))
        .collect();
    for enc in BOTH {
        let (aig, _) = encode(&ms, &pos("clk"), enc, rules, &[zs])?;
        // The bits that nothing reads are inputs after those of the design.
        let more = aig.num_inputs() - steps[0].len();
        let steps: Vec<Vec<bool>> = { steps.iter() }
            .map(|s| cat(&[s.clone(), vec![true; more]]))
            .collect();
        let got = run(&ms, &pos("clk"), enc, rules, &steps, &[], &[zs])?;
        expect_nums("a sum over a choice", &got, 0, &want)?;
    }
    // A value that may be z is no copy: under an x condition two z make an x.
    let mut b = B::new("top");
    let (clk, s) = (b.input("clk", 1), b.input("s", 1));
    let z = b.konst(Bits4::repeat(Bit4::Z, 1));
    let form = SelectForm::Cond;
    let m = b.node(Op::Mux { form }, &[s, z, z], 1);
    let out = b.node(Op::Not, &[m], 1);
    b.output("o", out);
    let _ = clk;
    let m = model(vec![b.0]);
    match encode(&m, &pos("clk"), Encoding::Dual, rules, &[out]) {
        Err(e) if e.contains("EQV0311") => Ok(()),
        r => Err(format!(
            "a z into a `not` is refused, found {:?}",
            r.map(|x| x.1)
        )),
    }
}
