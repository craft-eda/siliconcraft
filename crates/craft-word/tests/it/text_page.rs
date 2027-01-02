//! The format page of the text form (`formats/word-text.md`) is normative, so its examples must
//! be real: every ` ```sc.word ` block parses and prints back byte-identical, a block is
//! followed by an ` ```expect ` block that states its result, and the stated results hold in the
//! reference evaluator.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use std::collections::BTreeMap;
use std::path::Path;

use craft_db::Db;
use craft_word::{
    Bits, Evaluator, OpId, OpKind, Pred, StrId, Val, ValueId, WModuleId, WordIr, latch_next,
    memory_next, parse, print, reg_next, write_ports,
};

const PAGE: &str = "../../docs/site/src/content/docs/formats/word-text.md";

/// The fenced blocks of the page: language word, first line number (1-based), body.
fn blocks(page: &str) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    let mut open: Option<(String, usize, String)> = None;
    for (i, line) in page.lines().enumerate() {
        match (&mut open, line.strip_prefix("```")) {
            (None, Some(lang)) => open = Some((lang.trim().to_owned(), i + 2, String::new())),
            (Some(_), Some("")) => out.extend(open.take()),
            (Some((_, _, body)), _) => {
                body.push_str(line);
                body.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "a code block of the page is not closed");
    out
}

fn page() -> String {
    let path = Path::new(crate::manifest_dir()).join(PAGE);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn read(text: &str) -> (WordIr, Db) {
    let mut db = Db::new();
    let mut txn = db.begin();
    let (ir, _) = parse(text, "page", &mut txn).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = txn.commit("parse");
    (ir, db)
}

#[test]
fn every_page_block_parses() {
    let page = page();
    let all = blocks(&page);
    let words: Vec<_> = all.iter().filter(|b| b.0 == "sc.word").collect();
    assert!(
        words.len() >= 20,
        "the page has {} sc.word blocks",
        words.len()
    );
    for (_, line, text) in words {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (ir, _) = parse(text, "page", &mut txn)
            .unwrap_or_else(|d| panic!("the block at line {line} does not parse: {d:#?}"));
        let _ = txn.commit("parse");
        let printed = print(&ir, &db.snapshot().design);
        assert_eq!(&printed, text, "the block at line {line} is not canonical");
    }
}

#[test]
fn every_page_example_has_a_stated_result() {
    let page = page();
    let all = blocks(&page);
    for (i, (lang, line, _)) in all.iter().enumerate() {
        if lang == "sc.word" {
            let next = all.get(i + 1).map(|b| b.0.as_str());
            assert_eq!(
                next,
                Some("expect"),
                "the block at line {line} has no expect block"
            );
        }
        if lang == "expect" {
            let prev = i.checked_sub(1).map(|j| all[j].0.as_str());
            assert_eq!(
                prev,
                Some("sc.word"),
                "the expect block at line {line} follows no example"
            );
        }
    }
}

#[test]
fn every_op_and_predicate_has_a_row_and_an_example() {
    let page = page();
    let all = blocks(&page);
    let examples: String = all
        .iter()
        .filter(|b| b.0 == "sc.word")
        .map(|b| b.2.as_str())
        .collect();
    let (before, table) = page.split_once("## Construct table").unwrap();
    let in_table = |id: &str| table.contains(&format!("| `{id}` |"));
    let used = |word: &str| {
        examples.lines().any(|l| {
            l.trim_start().starts_with(&format!("{word} "))
                || l.contains(&format!(" = {word} "))
                || l.trim() == word
        })
    };
    for kind in OpKind::ALL {
        let name = kind.name().strip_prefix("word.").unwrap();
        let ids: Vec<String> = match kind {
            OpKind::Reg => ["plain", "en", "sync", "async", "en.sync", "en.async"]
                .iter()
                .map(|f| format!("reg.{f}"))
                .collect(),
            OpKind::Latch => vec!["latch".into()],
            OpKind::ClockGate => vec!["clock_gate".into()],
            OpKind::Inst => vec!["inst.module".into(), "inst.library".into()],
            OpKind::Icmp => Vec::new(),
            _ => vec![format!("op.{name}")],
        };
        for id in ids {
            assert!(in_table(&id), "no construct row `{id}`");
            assert!(
                before.contains(&format!("`{id}`")),
                "no row `{id}` in the tables of the ops"
            );
        }
        assert!(used(name), "no example uses {name}");
    }
    let mut preds = 0;
    while let Some(p) = Pred::from_code(preds) {
        let name = format!("{p:?}").to_lowercase();
        assert!(
            in_table(&format!("op.icmp.{name}")),
            "no row for icmp {name}"
        );
        assert!(
            examples.contains(&format!("icmp {name} ")),
            "no example uses icmp {name}"
        );
        preds += 1;
    }
    assert_eq!(preds, 10);
}

// ----- the results of the examples -----

/// Worlds: the initial state of every register and latch and the results of library
/// instances are random per world. A bit is defined when the evaluator cares about it and it
/// has the same value in every world.
const WORLDS: usize = 24;

struct Rng(u64);

impl Rng {
    fn bit(&mut self) -> bool {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33 & 1 == 1
    }

    fn bits(&mut self, width: u32) -> Vec<bool> {
        (0..width).map(|_| self.bit()).collect()
    }
}

fn to_bits(value: &[bool]) -> Bits {
    let mut words = vec![0u32; value.len().div_ceil(32)];
    for (i, bit) in value.iter().enumerate() {
        if *bit {
            words[i / 32] |= 1 << (i % 32);
        }
    }
    Bits::from_words(u32::try_from(value.len()).unwrap(), &words).unwrap()
}

fn from_bits(bits: &Bits) -> Vec<bool> {
    (0..bits.width())
        .map(|i| bits.words()[(i / 32) as usize] >> (i % 32) & 1 == 1)
        .collect()
}

fn from_hex(hex: &str, width: u32) -> Vec<bool> {
    let mut out = vec![false; width as usize];
    for (place, digit) in hex.chars().rev().enumerate() {
        let value = digit.to_digit(16).unwrap();
        for j in 0..4 {
            if let Some(slot) = out.get_mut(place * 4 + j) {
                *slot = value >> j & 1 == 1;
            }
        }
    }
    out
}

fn get(vals: &[(ValueId, Val)], value: ValueId) -> Val {
    vals.iter().find(|x| x.0 == value).unwrap().1.clone()
}

fn bit0(vals: &[(ValueId, Val)], value: ValueId) -> bool {
    get(vals, value).bits.words()[0] & 1 == 1
}

type State = BTreeMap<ValueId, Vec<bool>>;

/// One output as one world sees it.
struct Observed {
    name: String,
    bits: Vec<bool>,
    care: Vec<bool>,
}

/// The top module of an example (its last module), prepared for evaluation.
struct Top<'a> {
    ir: &'a WordIr,
    module: WModuleId,
    ops: Vec<OpId>,
    eval: Evaluator<'a>,
    inputs: BTreeMap<String, ValueId>,
    outputs: Vec<(String, ValueId)>,
}

impl<'a> Top<'a> {
    /// `None` for an example that instantiates a module; those results are checked by hand.
    fn new(ir: &'a WordIr) -> Option<Top<'a>> {
        let module = *ir.modules().last().unwrap();
        let ops = ir.ops_of(module);
        let calls_module = ops.iter().any(|op| {
            ir.op_kind(*op) == OpKind::Inst && !ir.is_library(WModuleId::new(ir.op_attr(*op)[0]))
        });
        if calls_module {
            return None;
        }
        let name = |op: OpId| ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        let mut inputs = BTreeMap::new();
        let mut outputs = Vec::new();
        for op in &ops {
            match ir.op_kind(*op) {
                OpKind::Input => {
                    inputs.insert(name(*op), ValueId::new(ir.op_results(*op).start));
                }
                OpKind::Output => outputs.push((name(*op), ir.op_args(*op)[0])),
                _ => {}
            }
        }
        let eval = Evaluator::new(ir, module).unwrap();
        Some(Top {
            ir,
            module,
            ops,
            eval,
            inputs,
            outputs,
        })
    }

    fn result(&self, op: OpId) -> ValueId {
        ValueId::new(self.ir.op_results(op).start)
    }

    fn width(&self, value: ValueId) -> u32 {
        self.ir.value_width(value)
    }

    /// The random initial state of one world.
    fn initial(&self, rng: &mut Rng) -> State {
        self.ops
            .iter()
            .filter(|op| {
                matches!(
                    self.ir.op_kind(**op),
                    OpKind::Reg | OpKind::Latch | OpKind::Memory
                )
            })
            .map(|op| (self.result(*op), rng.bits(self.width(self.result(*op)))))
            .collect()
    }

    /// The free values of a step: the given inputs, the state, a clock gate result of 0 and
    /// random results of library instances.
    fn free(
        &self,
        given: &BTreeMap<&str, Vec<bool>>,
        state: &State,
        rng: &mut Rng,
    ) -> Vec<(ValueId, Bits)> {
        let mut free = Vec::new();
        for (name, value) in &self.inputs {
            let bits = given
                .get(name.as_str())
                .cloned()
                .unwrap_or_else(|| vec![false; self.width(*value) as usize]);
            free.push((*value, to_bits(&bits)));
        }
        for op in &self.ops {
            match self.ir.op_kind(*op) {
                OpKind::ClockGate => free.push((self.result(*op), to_bits(&[false]))),
                OpKind::Inst => {
                    for index in self.ir.op_results(*op) {
                        let value = ValueId::new(index);
                        free.push((value, to_bits(&rng.bits(self.width(value)))));
                    }
                }
                _ => {}
            }
        }
        free.extend(state.iter().map(|(v, bits)| (*v, to_bits(bits))));
        free
    }

    /// The outputs of a register with an asynchronous reset and of a latch in this step.
    fn outputs_now(&self, before: &[(ValueId, Val)], state: &State) -> State {
        let mut now = state.clone();
        for op in &self.ops {
            let args = self.ir.op_args(*op);
            match self.ir.op_kind(*op) {
                OpKind::Reg => {
                    let flags = self.ir.op_attr(*op)[0];
                    let reset = 2 + usize::from(flags & 1 != 0);
                    if flags & 4 != 0 && bit0(before, args[reset]) {
                        now.insert(
                            self.result(*op),
                            from_bits(&get(before, args[reset + 1]).bits),
                        );
                    }
                }
                OpKind::Latch => {
                    let out = latch_next(self.ir, *op, before).unwrap();
                    now.insert(self.result(*op), from_bits(&out.bits));
                }
                _ => {}
            }
        }
        now
    }

    /// The state after the edge that ends the step. A gated register takes its edge only when
    /// `en | te` is 1.
    fn after_edge(&self, after: &[(ValueId, Val)], now: &State) -> State {
        let mut next = now.clone();
        for op in &self.ops {
            let args = self.ir.op_args(*op);
            if self.ir.op_kind(*op) != OpKind::Reg {
                continue;
            }
            let flags = self.ir.op_attr(*op)[0];
            let reset = 2 + usize::from(flags & 1 != 0);
            let clock = self.ir.value_op(args[0]);
            let edge = if self.ir.op_kind(clock) == OpKind::ClockGate {
                let gate = self.ir.op_args(clock);
                bit0(after, gate[1]) || bit0(after, gate[2])
            } else {
                true
            };
            let value = if edge {
                from_bits(&reg_next(self.ir, *op, after).unwrap().bits)
            } else if flags & 4 != 0 && bit0(after, args[reset]) {
                from_bits(&get(after, args[reset + 1]).bits)
            } else {
                now[&self.result(*op)].clone()
            };
            next.insert(self.result(*op), value);
        }
        // A memory takes the writes of its ports at the same edge.
        for (mem, ports) in write_ports(self.ir, self.module) {
            let next_rows = memory_next(self.ir, mem, &ports, after).unwrap();
            next.insert(self.result(mem), from_bits(&next_rows.bits));
        }
        next
    }

    /// One step of one world: the outputs it shows, and the state it moves to.
    fn step(
        &self,
        given: &BTreeMap<&str, Vec<bool>>,
        state: &mut State,
        rng: &mut Rng,
    ) -> Vec<Observed> {
        let free = self.free(given, state, rng);
        let with_state = |now: &State| {
            let mut all = free.clone();
            all.retain(|(v, _)| !now.contains_key(v));
            all.extend(now.iter().map(|(v, bits)| (*v, to_bits(bits))));
            all
        };
        let before = self.eval.eval(&with_state(state)).unwrap();
        let now = self.outputs_now(&before, state);
        let after = self.eval.eval(&with_state(&now)).unwrap();
        let seen = self
            .outputs
            .iter()
            .map(|(name, value)| {
                let shown = get(&after, *value);
                Observed {
                    name: name.clone(),
                    bits: from_bits(&shown.bits),
                    care: from_bits(&shown.care),
                }
            })
            .collect();
        *state = self.after_edge(&after, &now);
        seen
    }
}

/// Compares the stated outputs of one step with what every world saw. A digit is `x` only if
/// none of its bits is defined, and any other digit is fully defined with its value.
fn compare(top: &Top<'_>, seen: &[Vec<Observed>], stated: &str, at: &str) {
    let mut listed = Vec::new();
    for item in stated.split_whitespace() {
        let (name, hex) = item.split_once('=').unwrap();
        listed.push(name);
        let index = seen[0].iter().position(|o| o.name == name).unwrap();
        let width = seen[0][index].bits.len();
        assert_eq!(hex.len(), width.div_ceil(4), "{at}: digits of {name}");
        let defined = |bit: usize| {
            seen.iter().all(|w| w[index].care[bit])
                && seen
                    .iter()
                    .all(|w| w[index].bits[bit] == seen[0][index].bits[bit])
        };
        for (place, digit) in hex.chars().rev().enumerate() {
            let bits: Vec<usize> = (place * 4..place * 4 + 4).filter(|b| *b < width).collect();
            if digit == 'x' {
                assert!(
                    bits.iter().all(|b| !defined(*b)),
                    "{at}: a bit of digit {place} of {name} is defined, the page says x"
                );
                continue;
            }
            let value = digit.to_digit(16).unwrap();
            for bit in bits {
                assert!(defined(bit), "{at}: bit {bit} of {name} is not defined");
                assert_eq!(
                    seen[0][index].bits[bit],
                    value >> (bit - place * 4) & 1 == 1,
                    "{at}: bit {bit} of {name}"
                );
            }
        }
    }
    let mut every: Vec<&str> = top.outputs.iter().map(|o| o.0.as_str()).collect();
    every.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, every, "{at}: the line must list every output once");
}

/// Runs the expect lines of one example over all worlds.
fn run(top: &Top<'_>, expect: &str, line: usize) {
    let mut rng = Rng(0x5eed);
    let mut states: Vec<State> = (0..WORLDS).map(|_| top.initial(&mut rng)).collect();
    for text in expect.lines() {
        let (head, rest) = text.split_once(':').unwrap();
        let (left, right) = rest.split_once("->").unwrap();
        let mut given = BTreeMap::new();
        for item in left.split_whitespace() {
            let (name, hex) = item.split_once('=').unwrap();
            given.insert(name, from_hex(hex, top.width(top.inputs[name])));
        }
        let seen: Vec<Vec<Observed>> = states
            .iter_mut()
            .map(|state| top.step(&given, state, &mut rng))
            .collect();
        compare(top, &seen, right, &format!("line {line} {head}"));
    }
}

/// The number of examples that do not instantiate a module, from the text: an `inst` whose
/// callee is a `module` of the same block.
fn without_module_instances(all: &[(String, usize, String)]) -> usize {
    all.iter()
        .filter(|b| b.0 == "sc.word")
        .filter(|b| {
            !b.2.lines().any(|l| {
                l.split(" = inst \"")
                    .nth(1)
                    .and_then(|r| r.split('"').next())
                    .is_some_and(|callee| b.2.contains(&format!("module \"{callee}\" {{")))
            })
        })
        .count()
}

#[test]
fn every_page_example_holds() {
    let page = page();
    let all = blocks(&page);
    let mut checked = 0;
    for pair in all.windows(2) {
        if pair[0].0 == "sc.word" && pair[1].0 == "expect" {
            let (ir, _) = read(&pair[0].2);
            if let Some(top) = Top::new(&ir) {
                run(&top, &pair[1].2, pair[0].1);
                checked += 1;
            }
        }
    }
    assert_eq!(checked, without_module_instances(&all));
    assert!(checked >= 20);
}

// ----- the construct table -----

/// The ids of the construct table of the page, in order.
fn table_ids(page: &str) -> Vec<String> {
    let (_, table) = page.split_once("## Construct table").unwrap();
    table
        .lines()
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split_once('`'))
        .map(|(id, _)| id.to_owned())
        .collect()
}

fn examples(page: &str) -> Vec<String> {
    blocks(page)
        .into_iter()
        .filter(|b| b.0 == "sc.word")
        .map(|b| b.2)
        .collect()
}

#[test]
fn the_checks_and_the_table_list_the_same_constructs() {
    let ids = table_ids(&page());
    let mut mine: Vec<String> = craft_word::fuzz::constructs()
        .into_iter()
        .map(|c| c.0)
        .chain(craft_word::fuzz::REFUSED.iter().map(|s| (*s).to_owned()))
        .collect();
    mine.sort_unstable();
    let mut table = ids.clone();
    table.sort_unstable();
    assert_eq!(
        mine, table,
        "a row of the table has no check, or the reverse"
    );
    assert!(ids.len() >= 70, "{} rows", ids.len());
}

#[test]
fn the_examples_together_cover_every_construct_row() {
    let page = page();
    let texts = examples(&page);
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    // The example blocks of the page are the seeds of the fuzz target.
    assert_eq!(refs, craft_word::fuzz::seeds());
    let missing = craft_word::fuzz::uncovered(&refs);
    assert!(missing.is_empty(), "rows without an example: {missing:?}");
}

#[test]
fn a_set_of_examples_without_a_construct_is_reported() {
    let page = page();
    let texts = examples(&page);
    let without: Vec<&str> = texts
        .iter()
        .map(String::as_str)
        .filter(|t| !t.contains(" = shrs "))
        .collect();
    assert!(craft_word::fuzz::uncovered(&without).contains(&"op.shrs".to_owned()));
    let all: Vec<&str> = texts.iter().map(String::as_str).collect();
    assert_eq!(craft_word::fuzz::uncovered(&all), Vec::<String>::new());
    assert_eq!(
        craft_word::fuzz::uncovered(&["sc.word 1\n"]).len(),
        table_ids(&page).len() - craft_word::fuzz::REFUSED.len() - 1
    );
}

#[test]
fn a_refused_version_has_its_code() {
    for text in ["sc.word 2\n", "sc.word 0\n", "sc.word 11\n"] {
        let mut db = Db::new();
        let mut txn = db.begin();
        let d = parse(text, "page", &mut txn).unwrap_err();
        assert_eq!(d[0].code().as_str(), "WRD0204", "{text}");
        assert!(d[0].message.contains("version"), "{}", d[0].message);
    }
}

// ----- the dictionary of the fuzz target -----

const DICT: &str = "../../fuzz/dictionaries/word_text.dict";

#[test]
fn the_fuzz_dictionary_holds_every_keyword() {
    let path = Path::new(crate::manifest_dir()).join(DICT);
    let dict = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut tokens = Vec::new();
    for line in dict
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let inner = line
            .trim()
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or_else(|| panic!("a dictionary line must be one quoted token: {line}"));
        tokens.push(inner.to_owned());
    }
    let has = |t: &str| tokens.iter().any(|k| k == t);
    for kind in OpKind::ALL {
        let name = kind.name().strip_prefix("word.").unwrap();
        assert!(has(name), "the dictionary has no token {name}");
    }
    for p in (0..).map_while(Pred::from_code) {
        let name = format!("{p:?}").to_lowercase();
        assert!(has(&name), "the dictionary has no token {name}");
    }
    for word in [
        "sc.word 1\\x0a",
        "module",
        "library",
        "dp_region",
        "loc",
        " en ",
        " rst sync ",
        " rst async ",
        "inst",
        "icmp",
        "0x",
        "..",
        " : i",
        " #",
        "%",
        "\\\\x01",
        "\\\\n",
        "\\\\\\\"",
        "\\\\\\\\",
        "genblk",
        "][",
    ] {
        assert!(has(word), "the dictionary has no token {word}");
    }
}

// ----- the register names of the corpus goldens -----

/// The number of bits that the page grammar (section "Names of registers") gives a name, or
/// `None` when the name is outside the grammar. It is written from the page, not from
/// `craft_word::bit_count`.
fn page_bits(name: &str) -> Option<u64> {
    // Split at commas that are not quoted.
    let mut items = vec![String::new()];
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let last = items.last_mut().unwrap();
                last.push(c);
                if let Some(n) = chars.next() {
                    last.push(n);
                }
            }
            ',' => items.push(String::new()),
            _ => items.last_mut().unwrap().push(c),
        }
    }
    let int = |s: &str| {
        let digits = s.strip_prefix('-').unwrap_or(s);
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<i64>().ok()
    };
    // One piece: an identifier and selectors. `single` allows `[i]` only. The answer is the
    // product of the lengths of the selectors. An escaped bracket belongs to the identifier.
    let piece = |text: &str, single: bool| -> Option<u64> {
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        let mut first_sel = None;
        let mut n = 1u64;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 2,
                // A closing bracket that no selector opened is outside the grammar.
                ']' => return None,
                '[' => {
                    first_sel.get_or_insert(i);
                    let close = chars[i..].iter().position(|c| *c == ']')? + i;
                    let body: String = chars[i + 1..close].iter().collect();
                    let len = match body.split_once(':') {
                        Some((a, b)) if !single => int(a)?.abs_diff(int(b)?).checked_add(1)?,
                        Some(_) => return None,
                        None => {
                            int(&body)?;
                            1
                        }
                    };
                    n = n.checked_mul(len)?;
                    i = close + 1;
                    // Nothing but selectors may follow the first selector.
                    if i < chars.len() && chars[i] != '[' {
                        return None;
                    }
                }
                _ => i += 1,
            }
        }
        (first_sel.unwrap_or(chars.len()) != 0).then_some(n)
    };
    let mut total = 0u64;
    for item in items {
        // Pieces are separated by a dot that is not quoted.
        let mut pieces = vec![String::new()];
        let mut chars = item.chars();
        while let Some(c) = chars.next() {
            if c == '.' {
                pieces.push(String::new());
                continue;
            }
            let last = pieces.last_mut().unwrap();
            last.push(c);
            if c == '\\'
                && let Some(n) = chars.next()
            {
                last.push(n);
            }
        }
        let (last, before) = pieces.split_last().unwrap();
        for p in before {
            piece(p, true)?;
        }
        total = total.checked_add(piece(last, false)?)?;
    }
    Some(total)
}

#[test]
fn the_page_grammar_counts_bits_as_the_page_says() {
    assert_eq!(page_bits("q[7:4]"), Some(4));
    assert_eq!(page_bits("q[0:7]"), Some(8));
    assert_eq!(page_bits("q"), Some(1));
    assert_eq!(page_bits("s.f[3:0],s.g"), Some(5));
    assert_eq!(page_bits("m[3:0][7:0]"), Some(32));
    assert_eq!(page_bits("a\\,b[3:0]"), Some(4));
    assert_eq!(page_bits("foo\\[3\\]"), Some(1));
    assert_eq!(page_bits("g[-1].c"), Some(1));
    assert_eq!(page_bits(""), None);
    assert_eq!(page_bits("q[3:"), None);
    assert_eq!(page_bits("[3:0]"), None);
    // An unescaped closing bracket outside a selector.
    assert_eq!(page_bits("a]"), None);
    assert_eq!(page_bits("a]b[3:0]"), None);
    assert_eq!(page_bits("a\\]"), Some(1));
    // The length of a range from the lowest to the highest index does not wrap.
    assert_eq!(
        page_bits("q[-9223372036854775808:9223372036854775807]"),
        None
    );
}

#[test]
fn every_register_name_of_the_goldens_follows_the_page_grammar() {
    let root = Path::new(crate::manifest_dir()).join("../craft-frontend/tests/word");
    let mut paths: Vec<_> = ["", "built"]
        .iter()
        .flat_map(|sub| std::fs::read_dir(root.join(sub)).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "word"))
        .collect();
    paths.sort();
    assert!(paths.len() >= 90, "{} goldens", paths.len());
    let mut names = 0;
    for path in paths {
        let (ir, _db) = read(&std::fs::read_to_string(&path).unwrap());
        for module in ir.modules() {
            for op in ir.ops_of(module) {
                if !matches!(
                    ir.op_kind(op),
                    OpKind::Reg | OpKind::Latch | OpKind::ClockGate
                ) {
                    continue;
                }
                let name = ir.str(StrId::new(ir.op_attr(op)[1]));
                let width = ir.value_width(ValueId::new(ir.op_results(op).start));
                assert_eq!(
                    page_bits(name),
                    Some(u64::from(width)),
                    "{}: the name {name:?} against the page grammar",
                    path.display()
                );
                names += 1;
            }
        }
    }
    assert!(names >= 50, "only {names} register names");
}
