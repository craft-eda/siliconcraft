//! The cases of the differential test: a Word IR text each, one module per case.
//!
//! The generated cases cover every op the export supports at the widths 1, 63, 64 and 65;
//! `ibex_alu.sw` is the module of Ibex that the proofs start from.

#![allow(
    clippy::many_single_char_names,
    reason = "operands a, b, c and widths w follow the notation of the format page"
)]

use super::manifest_dir;

/// The widths around the limits of the `u64` and `BigUint` paths of the evaluator.
pub(crate) const WIDTHS: [u32; 4] = [1, 63, 64, 65];

/// One case: the text of a Word IR with one module (or a callee and its top, `top` last) and
/// the number of random vectors.
#[derive(Clone)]
pub(crate) struct Case {
    pub(crate) top: String,
    pub(crate) text: String,
    pub(crate) vectors: usize,
    /// Vectors that come before the random ones: the corner of each input, in port order.
    pub(crate) fixed: Vec<Vec<Corner>>,
}

/// A value that a fixed vector gives to an input, at the width of the input.
#[derive(Clone, Copy)]
pub(crate) enum Corner {
    Zero,
    /// All bits set: -1.
    Ones,
    /// Only the sign bit: the most negative value.
    Min,
}

pub(crate) fn ibex_alu_path() -> String {
    format!("{}/tests/data/ibex_alu.sw", manifest_dir())
}

/// A module under construction: its lines, with values numbered in line order.
struct Mod {
    name: String,
    lines: Vec<String>,
    outs: Vec<String>,
    next: usize,
}

impl Mod {
    fn new(name: &str) -> Mod {
        Mod {
            name: name.to_owned(),
            lines: Vec::new(),
            outs: Vec::new(),
            next: 0,
        }
    }

    fn op(&mut self, rhs: &str, ty: &str) -> String {
        let v = format!("%{}", self.next);
        self.next += 1;
        self.lines.push(format!("  {v} = {rhs} : {ty}"));
        v
    }

    fn input(&mut self, name: &str, w: u32) -> String {
        self.op(&format!("input \"{name}\""), &format!("i{w}"))
    }

    fn out(&mut self, name: &str, v: &str) {
        self.outs.push(format!("  output \"{name}\" {v}"));
    }

    fn text(&self) -> String {
        format!(
            "module \"{}\" {{\n{}\n{}\n}}\n",
            self.name,
            self.lines.join("\n"),
            self.outs.join("\n")
        )
    }
}

fn case(m: &Mod, vectors: usize) -> Case {
    Case {
        top: m.name.clone(),
        text: format!("sc.word 1\n{}", m.text()),
        vectors,
        fixed: Vec::new(),
    }
}

/// The name of a register of `w` bits.
fn reg_name(n: &str, w: u32) -> String {
    if w == 1 {
        n.to_owned()
    } else {
        format!("{n}[{}:0]", w - 1)
    }
}

const VECTORS: usize = 40;

/// The constant `0xa5a5...` of `w` bits, without leading zeros.
fn pattern_hex(w: u32) -> String {
    let digits = (w as usize).div_ceil(4);
    let mut s: Vec<char> = "a5".chars().cycle().take(digits).collect();
    let top = w % 4;
    if top != 0 {
        let d = s[0].to_digit(16).unwrap_or(0) & ((1 << top) - 1);
        s[0] = char::from_digit(d, 16).unwrap_or('0');
    }
    let text: String = s.into_iter().collect();
    let trimmed = text.trim_start_matches('0');
    format!("0x{}", if trimmed.is_empty() { "0" } else { trimmed })
}

pub(crate) fn generated() -> Vec<Case> {
    let mut cases = Vec::new();
    for w in WIDTHS {
        arith(&mut cases, w);
        shapes(&mut cases, w);
        selects(&mut cases, w);
        stateful(&mut cases, w);
        cases.extend(array_typed(w));
    }
    cases.extend(wide_constants());
    cases.push(callee_without_outputs());
    cases.push(callee_free());
    cases.push(shared_undef());
    cases.push(async_in_callee());
    cases.push(async_in_split());
    cases.push(weird_names());
    cases
}

/// The cases of the ops of arithmetic, logic, reduction and comparison.
fn arith(cases: &mut Vec<Case>, w: u32) {
    let t = format!("i{w}");
    // Two operands of one width.
    for op in [
        "add", "sub", "mul", "divu", "divs", "modu", "mods", "and", "or", "xor", "shl", "shru",
        "shrs",
    ] {
        let mut m = Mod::new(&format!("bin_{op}_{w}"));
        let (a, b) = (m.input("a", w), m.input("b", w));
        let y = m.op(&format!("{op} {a}, {b}"), &t);
        m.out("y", &y);
        let mut c = case(&m, VECTORS);
        if op.starts_with("div") || op.starts_with("mod") {
            // The most negative value by -1, and the corners of the free value (a zero divisor).
            use Corner::{Min, Ones, Zero};
            c.fixed = vec![
                vec![Min, Ones],
                vec![Ones, Ones],
                vec![Ones, Min],
                vec![Min, Min],
                vec![Zero, Zero],
                vec![Min, Zero],
            ];
        }
        cases.push(c);
    }
    // Three operands.
    for op in ["add", "and", "or", "xor"] {
        let mut m = Mod::new(&format!("nary_{op}_{w}"));
        let (a, b, c) = (m.input("a", w), m.input("b", w), m.input("c", w));
        let y = m.op(&format!("{op} {a}, {b}, {c}"), &t);
        m.out("y", &y);
        cases.push(case(&m, VECTORS));
    }
    for op in ["neg", "not"] {
        let mut m = Mod::new(&format!("un_{op}_{w}"));
        let a = m.input("a", w);
        let y = m.op(&format!("{op} {a}"), &t);
        m.out("y", &y);
        cases.push(case(&m, VECTORS));
    }
    for op in ["and_r", "or_r", "xor_r"] {
        let mut m = Mod::new(&format!("red_{op}_{w}"));
        let a = m.input("a", w);
        let y = m.op(&format!("{op} {a}"), "i1");
        m.out("y", &y);
        cases.push(case(&m, VECTORS));
    }
    for p in [
        "eq", "ne", "ult", "ule", "ugt", "uge", "slt", "sle", "sgt", "sge",
    ] {
        let mut m = Mod::new(&format!("cmp_{p}_{w}"));
        let (a, b) = (m.input("a", w), m.input("b", w));
        let y = m.op(&format!("icmp {p} {a}, {b}"), "i1");
        m.out("y", &y);
        cases.push(case(&m, VECTORS));
    }
}

/// The cases of selection and extension, of a wide constant and of `undef`.
fn shapes(cases: &mut Vec<Case>, w: u32) {
    let t = format!("i{w}");
    // Selection and extension.
    let mut m = Mod::new(&format!("shape_{w}"));
    let (a, b) = (m.input("a", w), m.input("b", w));
    let lo = m.op(&format!("extract {a}, 0"), "i1");
    let top = m.op(&format!("extract {a}, {}", w - 1), "i1");
    m.out("lo", &lo);
    m.out("top", &top);
    let cat = m.op(&format!("concat {a}, {b}, {a}"), &format!("i{}", 3 * w));
    m.out("cat", &cat);
    let rep = m.op(&format!("replicate {a}, 3"), &format!("i{}", 3 * w));
    m.out("rep", &rep);
    let z = m.op(&format!("zext {a}"), &format!("i{}", w + 3));
    let s = m.op(&format!("sext {a}"), &format!("i{}", w + 3));
    m.out("z", &z);
    m.out("s", &s);
    if w > 1 {
        let mid = m.op(&format!("extract {a}, 1"), &format!("i{}", w - 1));
        m.out("mid", &mid);
    }
    let sel = m.op(&format!("extract {b}, 0"), "i1");
    let mux = m.op(&format!("mux {sel}, {a}, {b}"), &t);
    m.out("mux", &mux);
    let fz = m.op(&format!("freeze {a}"), &t);
    m.out("fz", &fz);
    let bc = m.op(&format!("bitcast {a}"), &t);
    m.out("bc", &bc);
    cases.push(case(&m, VECTORS));
    // A wide constant.
    let mut m = Mod::new(&format!("konst_{w}"));
    let a = m.input("a", w);
    let k = m.op(&format!("const {}", pattern_hex(w)), &t);
    let y = m.op(&format!("xor {a}, {k}"), &t);
    m.out("y", &y);
    cases.push(case(&m, VECTORS));
    // A free value that another operand masks, and one that nothing masks.
    let mut m = Mod::new(&format!("undef_{w}"));
    let a = m.input("a", w);
    let u = m.op("undef", &t);
    let zero = m.op("const 0x0", &t);
    let masked = m.op(&format!("and {u}, {zero}"), &t);
    let y = m.op(&format!("or {masked}, {a}"), &t);
    m.out("y", &y);
    let u2 = m.op("undef", &t);
    let any = m.op(&format!("xor {u2}, {a}"), &t);
    m.out("any", &any);
    cases.push(case(&m, VECTORS));
}

/// The cases of `shiftx`, `onehot_mux`, `tristate`, the arrays and `macc`.
fn selects(cases: &mut Vec<Case>, w: u32) {
    let t = format!("i{w}");
    // shiftx: the start has 7 bits, the result is wider than the operand.
    let mut m = Mod::new(&format!("shiftx_{w}"));
    let (a, s) = (m.input("a", w), m.input("s", 7));
    let y = m.op(&format!("shiftx {a}, {s}"), &format!("i{}", w + 2));
    m.out("y", &y);
    let y = m.op(&format!("shiftx {a}, {s}"), "i1");
    m.out("y1", &y);
    cases.push(case(&m, VECTORS * 3));
    // onehot_mux with 3 data values and a 3-bit select.
    let mut m = Mod::new(&format!("onehot_{w}"));
    let (a, b, sel) = (m.input("a", w), m.input("b", w), m.input("sel", 3));
    let y = m.op(&format!("onehot_mux {sel}, {a}, {b}, {a}"), &t);
    m.out("y", &y);
    cases.push(case(&m, VECTORS * 3));
    // tristate.
    let mut m = Mod::new(&format!("tri_{w}"));
    let (a, e) = (m.input("a", w), m.input("e", 1));
    let y = m.op(&format!("tristate {e}, {a}"), &t);
    m.out("y", &y);
    cases.push(case(&m, VECTORS));
    // Arrays: 3 elements, an index of 3 bits (4 to 7 are past the end).
    let mut m = Mod::new(&format!("array_{w}"));
    let (a, b, i) = (m.input("a", w), m.input("b", w), m.input("i", 3));
    let arr = m.op(
        &format!("array_create {a}, {b}, {a}"),
        &format!("!array<3 x i{w}>"),
    );
    let get = m.op(&format!("array_get {arr}, {i}"), &t);
    m.out("get", &get);
    let inj = m.op(
        &format!("array_inject {arr}, {i}, {b}"),
        &format!("!array<3 x i{w}>"),
    );
    let back = m.op(&format!("bitcast {inj}"), &format!("i{}", 3 * w));
    m.out("inj", &back);
    let one = m.op(&format!("array_create {a}"), &format!("!array<1 x i{w}>"));
    let g1 = m.op(&format!("array_get {one}, {i}"), &t);
    m.out("get1", &g1);
    cases.push(case(&m, VECTORS * 3));
    // macc: the result is 4 bits wider than the factors.
    let r = w + 4;
    let mut m = Mod::new(&format!("macc_{w}"));
    let (a, b, c) = (m.input("a", w), m.input("b", w), m.input("c", w));
    let d = m.input("d", r);
    let y = m.op(
        &format!("macc add {a} zext shl 2, sub {b} mul {c} sext, add {d}"),
        &format!("i{r}"),
    );
    m.out("y", &y);
    let y2 = m.op(
        &format!("macc sub {a} mul {b} zext, sub {d}"),
        &format!("i{r}"),
    );
    m.out("y2", &y2);
    cases.push(case(&m, VECTORS));
}

/// The cases of the registers and of a memory.
fn stateful(cases: &mut Vec<Case>, w: u32) {
    let t = format!("i{w}");
    // The six forms of a register, each with the output of the register.
    for (kind, tail) in [
        ("plain", ""),
        ("en", " en %e"),
        ("sync", " rst sync %r, %rv"),
        ("async", " rst async %r, %rv"),
        ("en_sync", " en %e rst sync %r, %rv"),
        ("en_async", " en %e rst async %r, %rv"),
        ("en_sync_en", " en %e rst sync_en %r, %rv"),
    ] {
        let mut m = Mod::new(&format!("reg_{kind}_{w}"));
        let clk = m.input("clk", 1);
        let d = m.input("d", w);
        let e = m.input("e", 1);
        let r = m.input("r", 1);
        let rv = if kind.contains("async") {
            m.op("const 0x1", &t)
        } else {
            m.input("rv", w)
        };
        let tail = tail.replace("%rv", &rv).replace("%e", &e).replace("%r", &r);
        let q = m.op(
            &format!("reg \"{}\" {clk}, {d}{tail}", reg_name("q", w)),
            &t,
        );
        m.out("q", &q);
        cases.push(case(&m, VECTORS));
    }
    // A memory of 4 rows, two write ports, an address of 3 bits (4 to 7 are past the end).
    let rows = 4;
    let mname = if w == 1 {
        "mem[0:3]".to_owned()
    } else {
        format!("mem[0:3][{}:0]", w - 1)
    };
    let mut m = Mod::new(&format!("memory_{w}"));
    let clk = m.input("clk", 1);
    let (a0, a1, ra) = (m.input("a0", 3), m.input("a1", 3), m.input("ra", 3));
    let (e0, e1) = (m.input("e0", 1), m.input("e1", 1));
    let (d0, d1) = (m.input("d0", w), m.input("d1", w));
    let (k0, k1) = (m.input("k0", w), m.input("k1", w));
    let mem = m.op(
        &format!("memory \"{mname}\""),
        &format!("!array<{rows} x i{w}>"),
    );
    m.lines.push(format!(
        "  write_port {mem}, {clk}, {a0}, {e0}, {d0}, {k0} prio 1"
    ));
    m.lines.push(format!(
        "  write_port {mem}, {clk}, {a1}, {e1}, {d1}, {k1} prio 4"
    ));
    let rd = m.op(&format!("read_port {mem}, {ra}"), &t);
    m.out("rd", &rd);
    cases.push(case(&m, VECTORS * 3));
}

/// Values of array type: a constant, a `bitcast` from an integer, a `mux`, a `freeze` and a
/// `reg` of array type, and reads of the register and of the mux.
fn array_typed(w: u32) -> Vec<Case> {
    let n = 3 * w;
    let at = format!("!array<3 x i{w}>");
    let mut m = Mod::new(&format!("arrty_{w}"));
    let clk = m.input("clk", 1);
    let (big, i, sel) = (m.input("big", n), m.input("i", 3), m.input("sel", 1));
    let konst = m.op(&format!("const {}", pattern_hex(n)), &at);
    let cast = m.op(&format!("bitcast {big}"), &at);
    let mux = m.op(&format!("mux {sel}, {konst}, {cast}"), &at);
    let fz = m.op(&format!("freeze {mux}"), &at);
    let reg = m.op(&format!("reg \"{}\" {clk}, {fz}", reg_name("r", n)), &at);
    let g_reg = m.op(&format!("array_get {reg}, {i}"), &format!("i{w}"));
    let g_mux = m.op(&format!("array_get {mux}, {i}"), &format!("i{w}"));
    let back = m.op(&format!("bitcast {reg}"), &format!("i{n}"));
    m.out("g_reg", &g_reg);
    m.out("g_mux", &g_mux);
    m.out("back", &back);
    vec![case(&m, VECTORS * 3)]
}

/// Constants whose middle 32-bit words are zero, and wider than 64 bits.
fn wide_constants() -> Vec<Case> {
    let mut cases = Vec::new();
    for (w, hex) in [
        (96, "0xaaaaaaaa00000000bbbbbbbb"),
        (128, "0x80000000000000000000000000000001"),
        (160, "0x1000000000000000000000000000000000000001"),
    ] {
        let t = format!("i{w}");
        let mut m = Mod::new(&format!("kmid_{w}"));
        let a = m.input("a", w);
        let k = m.op(&format!("const {hex}"), &t);
        let y = m.op(&format!("xor {a}, {k}"), &t);
        m.out("y", &y);
        m.out("k", &k);
        cases.push(case(&m, VECTORS));
    }
    cases
}

/// An instance of a module with no output: its state is the only thing it adds.
fn callee_without_outputs() -> Case {
    let text = "sc.word 1\n\
        module \"no_out_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = reg \"q[7:0]\" %0, %1 : i8\n}\n\
        module \"no_out_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  \
        inst \"no_out_sub\" \"u\" (%0, %1)\n  output \"y\" %1\n}\n";
    Case {
        top: "no_out_top".to_owned(),
        text: text.to_owned(),
        vectors: 40,
        fixed: Vec::new(),
    }
}

/// Free values inside a callee: one that its output masks, and one that only its state reads.
fn callee_free() -> Case {
    let text = "sc.word 1\n\
        module \"fr_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = undef : i8\n  %3 = xor %2, %1 : i8\n  %4 = reg \"q[7:0]\" %0, %3 : i8\n  \
        %5 = undef : i8\n  %6 = const 0x0 : i8\n  %7 = and %5, %6 : i8\n  %8 = or %7, %1 : i8\n  \
        output \"y\" %8\n}\n\
        module \"fr_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  \
        %2 = inst \"fr_sub\" \"u\" (%0, %1) : i8\n  %3 = inst \"fr_sub\" \"v\" (%0, %2) : i8\n  \
        output \"y\" %3\n}\n";
    Case {
        top: "fr_top".to_owned(),
        text: text.to_owned(),
        vectors: 80,
        fixed: Vec::new(),
    }
}

/// An `undef` with four readers: both operands of one `xor`, an `and` and a register. Each
/// read is a free value of its own, so the `xor` is free and not 0.
fn shared_undef() -> Case {
    let text = "sc.word 1\n\
        module \"us_mod\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"a\" : i8\n  \
        %2 = undef : i8\n  %3 = xor %2, %2 : i8\n  %4 = and %2, %1 : i8\n  \
        %5 = reg \"q[7:0]\" %0, %2 : i8\n  \
        output \"y\" %3\n  output \"z\" %4\n  output \"q\" %5\n}\n";
    Case {
        top: "us_mod".to_owned(),
        text: text.to_owned(),
        vectors: 40,
        fixed: Vec::new(),
    }
}

/// A register with an asynchronous reset inside a callee, read by the parent.
fn async_in_callee() -> Case {
    let text = "sc.word 1\n\
        module \"ac_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"r\" : i1\n  \
        %3 = const 0x5a : i8\n  %4 = reg \"q[7:0]\" %0, %1 rst async %2, %3 : i8\n  \
        %5 = add %4, %1 : i8\n  output \"y\" %5\n  output \"q\" %4\n}\n\
        module \"ac_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"r\" : i1\n  \
        %3, %4 = inst \"ac_sub\" \"u\" (%0, %1, %2) : i8, i8\n  %5 = xor %3, %4 : i8\n  \
        output \"o\" %5\n}\n";
    Case {
        top: "ac_top".to_owned(),
        text: text.to_owned(),
        vectors: 300,
        fixed: Vec::new(),
    }
}

/// The loop through an instance of `feedback`, with a register of the callee that has an
/// asynchronous reset: the output `x` reads only `a`, the output `y` reads `b`, the register and
/// its reset.
fn async_in_split() -> Case {
    let text = "sc.word 1\n\
        module \"as_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"a\" : i8\n  %2 = input \"b\" : i8\n  \
        %3 = input \"r\" : i1\n  %4 = const 0x3c : i8\n  %5 = reg \"q[7:0]\" %0, %1 rst async %3, %4 : i8\n  \
        %6 = not %1 : i8\n  %7 = add %1, %2 : i8\n  %8 = add %7, %5 : i8\n  \
        output \"x\" %6\n  output \"y\" %8\n}\n\
        module \"as_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"in1\" : i8\n  %2 = input \"in2\" : i8\n  \
        %3 = input \"r\" : i1\n  %4, %5 = inst \"as_sub\" \"u\" (%0, %1, %6, %3) : i8, i8\n  %6 = xor %4, %2 : i8\n  \
        %7 = reg \"r[7:0]\" %0, %5 : i8\n  output \"o\" %5\n  output \"p\" %7\n}\n";
    Case {
        top: "as_top".to_owned(),
        text: text.to_owned(),
        vectors: 300,
        fixed: Vec::new(),
    }
}

/// The names that Lean reads as syntax, the names that the export generates and the names of the
/// locals of its functions, as modules, ports, registers and instances. The top is `m0` and a
/// callee is `a3`, so that both are also names of locals of a function.
pub(crate) const WEIRD: &[&str] = &[
    "Type",
    "Prop",
    "Sort",
    "for",
    "return",
    "mut",
    "try",
    "catch",
    "finally",
    "unless",
    "break",
    "continue",
    "nomatch",
    "nofun",
    "suffices",
    "opaque",
    "noncomputable",
    "omit",
    "include",
    "this",
    "mk",
    "rec",
    "recOn",
    "casesOn",
    "outputs",
    "next",
    "step",
    "step_eq",
    "Inputs",
    "State",
    "Free",
    "Outputs",
    "a3",
    "o0",
    "i",
    "s",
    "f",
    "ScWord",
    "BitVec",
    "Nat",
    "Prod",
    "end",
    "x_v3",
];

/// A top `m0` with an instance of a module for each of [`WEIRD`], named like it, with a port, a
/// register and an output named like it, and a port of the top and an output of it for each.
pub(crate) fn weird_names() -> Case {
    use std::fmt::Write as _;
    let mut text = String::from("sc.word 1\n");
    for w in WEIRD {
        let _ = write!(
            text,
            "module \"{w}\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"{w}_i\" : i4\n  \
             %2 = reg \"{w}[3:0]\" %0, %1 : i4\n  %3 = xor %1, %2 : i4\n  output \"{w}\" %3\n  \
             output \"q\" %2\n}}\n"
        );
    }
    text.push_str("module \"m0\" {\n  %0 = input \"clk\" : i1\n");
    let mut next = 1;
    let mut outs = String::new();
    for w in WEIRD {
        let inp = next;
        let (a, b) = (inp + 1, inp + 2);
        let _ = writeln!(text, "  %{inp} = input \"{w}\" : i4");
        let _ = writeln!(
            text,
            "  %{a}, %{b} = inst \"{w}\" \"{w}\" (%0, %{inp}) : i4, i4"
        );
        let _ = write!(outs, "  output \"{w}_o\" %{a}\n  output \"{w}_q\" %{b}\n");
        next += 3;
    }
    text.push_str(&outs);
    text.push_str("}\n");
    Case {
        top: "m0".to_owned(),
        text,
        vectors: 60,
        fixed: Vec::new(),
    }
}

/// The top of the hierarchy case: a callee with a register and an instance of it twice.
pub(crate) fn hierarchy() -> Case {
    let text = "sc.word 1\n\
        module \"hier_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"e\" : i1\n  \
        %3 = reg \"q[7:0]\" %0, %1 en %2 : i8\n  %4 = add %3, %1 : i8\n  output \"sum\" %4\n  output \"q\" %3\n}\n\
        module \"hier_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"e\" : i1\n  \
        %3, %4 = inst \"hier_sub\" \"u0\" (%0, %1, %2) : i8, i8\n  %5, %6 = inst \"hier_sub\" \"u1\" (%0, %3, %2) : i8, i8\n  \
        output \"y\" %5\n  output \"z\" %6\n}\n";
    Case {
        top: "hier_top".to_owned(),
        text: text.to_owned(),
        vectors: 300,
        fixed: Vec::new(),
    }
}

/// Two levels of hierarchy: a middle module with two instances of a callee in a chain and a
/// register of its own, and a top with two instances of the middle module in a chain.
pub(crate) fn hierarchy2() -> Case {
    let text = "sc.word 1\n\
        module \"h2_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"e\" : i1\n  \
        %3 = reg \"q[7:0]\" %0, %1 en %2 : i8\n  %4 = add %3, %1 : i8\n  output \"sum\" %4\n  output \"q\" %3\n}\n\
        module \"h2_mid\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"e\" : i1\n  \
        %3, %4 = inst \"h2_sub\" \"u0\" (%0, %1, %2) : i8, i8\n  %5 = xor %3, %1 : i8\n  \
        %6, %7 = inst \"h2_sub\" \"u1\" (%0, %5, %2) : i8, i8\n  %8 = reg \"r[7:0]\" %0, %7 : i8\n  \
        output \"y\" %6\n  output \"r\" %8\n  output \"t\" %4\n}\n\
        module \"h2_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i8\n  %2 = input \"e\" : i1\n  \
        %3, %4, %5 = inst \"h2_mid\" \"m0\" (%0, %1, %2) : i8, i8, i8\n  \
        %6, %7, %8 = inst \"h2_mid\" \"m1\" (%0, %3, %2) : i8, i8, i8\n  \
        %9 = reg \"acc[7:0]\" %0, %8 en %2 : i8\n  %10 = add %9, %6 : i8\n  \
        output \"o\" %10\n  output \"p\" %7\n}\n";
    Case {
        top: "h2_top".to_owned(),
        text: text.to_owned(),
        vectors: 300,
        fixed: Vec::new(),
    }
}

/// A loop through an instance that no bit takes part in: the callee output `x` reads only `a`,
/// the parent feeds `x` back to the input `b` that only `y` reads. The word graph of the
/// parent has a cycle through the instance, so the export splits the instance by output.
pub(crate) fn feedback() -> Case {
    let text = "sc.word 1\n\
        module \"cy_sub\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"a\" : i8\n  %2 = input \"b\" : i8\n  \
        %3 = reg \"q[7:0]\" %0, %1 : i8\n  %4 = not %1 : i8\n  %5 = add %1, %2 : i8\n  %6 = add %5, %3 : i8\n  \
        output \"x\" %4\n  output \"y\" %6\n}\n\
        module \"cy_top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"in1\" : i8\n  %2 = input \"in2\" : i8\n  \
        %3, %4 = inst \"cy_sub\" \"u\" (%0, %1, %5) : i8, i8\n  %5 = xor %3, %2 : i8\n  \
        %6 = reg \"r[7:0]\" %0, %4 : i8\n  output \"o\" %4\n  output \"p\" %6\n}\n";
    Case {
        top: "cy_top".to_owned(),
        text: text.to_owned(),
        vectors: 300,
        fixed: Vec::new(),
    }
}

/// A design with two clocks: one register on `ck0`, one in the callee on `ck1`.
pub(crate) fn two_clocks() -> &'static str {
    "sc.word 1\n\
     module \"tc_sub\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  \
     %2 = reg \"q[7:0]\" %0, %1 : i8\n  output \"y\" %2\n}\n\
     module \"tc_top\" {\n  %0 = input \"ck0\" : i1\n  %1 = input \"ck1\" : i1\n  %2 = input \"d\" : i8\n  \
     %3 = reg \"a[7:0]\" %0, %2 : i8\n  %4 = inst \"tc_sub\" \"u\" (%1, %3) : i8\n  output \"y\" %4\n}\n"
}

/// The same hierarchy with one clock: the callee gets the clock of the top through a `freeze`.
pub(crate) fn one_clock_through_instance() -> &'static str {
    "sc.word 1\n\
     module \"oc_sub\" {\n  %0 = input \"c\" : i1\n  %1 = input \"d\" : i8\n  \
     %2 = reg \"q[7:0]\" %0, %1 : i8\n  output \"y\" %2\n}\n\
     module \"oc_top\" {\n  %0 = input \"ck0\" : i1\n  %1 = input \"d\" : i8\n  \
     %2 = reg \"a[7:0]\" %0, %1 : i8\n  %3 = freeze %0 : i1\n  %4 = inst \"oc_sub\" \"u\" (%3, %2) : i8\n  output \"y\" %4\n}\n"
}

pub(crate) fn ibex() -> Case {
    let text = std::fs::read_to_string(ibex_alu_path()).unwrap_or_else(|e| panic!("read: {e}"));
    Case {
        top: "ibex_alu".to_owned(),
        text,
        vectors: 400,
        fixed: Vec::new(),
    }
}
