#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The reader of the slang AST JSON on the recorded output of the worker (`tests/ast`, written
//! by `cargo xtask equiv record` from `tests/rtl`) and on damaged copies of it.

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_rtl::ast::{Ast, Node, Value};
use sc_equiv_rtl::codes::{EQV0101, EQV0102, EQV0104, EQV0105, EQV0106, EQV0107, EQV0108};
use sc_equiv_rtl::json::{MAX_DEPTH, read};

fn dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(sub)
}

fn fixture(name: &str) -> String {
    let path = dir("ast").join(format!("{name}.json"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The case names: the stems of `tests/rtl/read_*.sv` without a dot.
fn cases() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir("rtl"))
        .unwrap_or_else(|e| panic!("tests/rtl: {e}"))
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".sv").map(str::to_owned))
        .filter(|n| n.starts_with("read_") && !n.contains('.'))
        .collect();
    v.sort();
    v
}

fn load(name: &str) -> (Ast, Vec<Diagnostic>) {
    read(fixture(name).as_bytes()).unwrap_or_else(|d| panic!("{name}: {d:?}"))
}

fn err(json: &str) -> Vec<Diagnostic> {
    match read(json.as_bytes()) {
        Ok(_) => panic!("the reader accepted: {}", &json[..json.len().min(80)]),
        Err(d) => d,
    }
}

/// Changes every address, and the address of every link, by a map that is not monotonic.
fn permute_addresses(text: &str) -> String {
    fn go(key: &str, v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    go(k, x);
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(|x| go(key, x)),
            serde_json::Value::Number(n) if key == "addr" => {
                *v = serde_json::json!(n.as_u64().unwrap_or(0) * 7919 % 100_003 + 13);
            }
            serde_json::Value::String(s)
                if s.as_bytes().first().is_some_and(u8::is_ascii_digit) =>
            {
                if let Some((n, rest)) = s.split_once(' ')
                    && let Ok(n) = n.parse::<u64>()
                {
                    *s = format!("{} {rest}", n * 7919 % 100_003 + 13);
                }
            }
            _ => {}
        }
    }
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    go("", &mut v);
    serde_json::to_string_pretty(&v).unwrap()
}

#[test]
fn reads_every_fixture() {
    let cases = cases();
    assert!(cases.len() >= 6, "{cases:?}");
    for name in &cases {
        let (ast, _) = load(name);
        // The top instance carries the name of the case.
        let tops = ast.top_instances();
        assert_eq!(tops.len(), 1, "{name}");
        assert_eq!(tops[0].instance.name, *name);
        let body = tops[0].body.expect("an instance has a body");
        assert_eq!(body.kind, "InstanceBody");
        assert_eq!(ast.inspect(ast.root).kind, "Root");
        assert!(!ast.definitions.is_empty(), "{name}");
        assert!(!ast.files.is_empty(), "{name}");
        assert!(
            ast.nodes()
                .iter()
                .all(|n| n.span.is_none_or(|s| (s.file as usize) < ast.files.len()))
        );
    }
}

#[test]
fn structural_kinds_are_supported_and_the_rest_is_noted() {
    let (_, notes) = load("read_empty");
    assert!(notes.is_empty(), "{notes:?}");
    let (ast, notes) = load("read_seq");
    assert!(notes.iter().all(|d| d.code().as_str() == EQV0108.as_str()));
    let text: Vec<&str> = notes.iter().map(|d| d.message.as_str()).collect();
    let block = text
        .iter()
        .find(|m| m.contains("`SymbolKind::ProceduralBlock`"))
        .expect("ProceduralBlock is noted");
    assert!(block.contains("read 2 times"), "{block}");
    assert!(block.contains("read_seq.sv:10:3"), "{block}");
    assert!(text.iter().all(|m| !m.contains("`SymbolKind::Instance`")));
    assert!(
        ast.nodes()
            .iter()
            .any(|n| n.kind == "ProceduralBlock" && n.refused)
    );
    assert!(
        ast.nodes()
            .iter()
            .all(|n| (n.kind != "Instance") || !n.refused)
    );
}

#[test]
fn context_of_a_kind_follows_the_node() {
    let (ast, _) = load("read_seq");
    let ctx = |k: &str| {
        ast.nodes()
            .iter()
            .find(|n| n.kind == k)
            .map(|n| n.context)
            .unwrap_or_default()
    };
    assert_eq!(ctx("Port"), "SymbolKind");
    assert_eq!(ctx("PackedArrayType"), "SymbolKind");
    assert_eq!(ctx("Case"), "StatementKind");
    assert_eq!(ctx("Conditional"), "StatementKind");
    assert_eq!(ctx("Assignment"), "ExpressionKind");
    assert_eq!(ctx("SignalEvent"), "TimingControlKind");
}

#[test]
fn links_resolve_inside_the_file() {
    let (ast, _) = load("read_comb");
    let port = ast.nodes().iter().find(|n| n.kind == "Port").unwrap();
    let Some(Value::Link(l)) = port.get("internalSymbol") else {
        panic!("no link")
    };
    let target = ast.inspect(ast.target(l).expect("resolved"));
    assert_eq!((target.kind.as_str(), target.name.as_str()), ("Net", "a"));
    // The default net type is never written: an unwritten link, not an error.
    let (empty, _) = load("read_empty");
    assert_eq!(empty.unwritten_links(), ["wire"]);
}

#[test]
fn canonical_dump_has_no_addr() {
    for name in cases() {
        let (a, _) = load(&name);
        let dump = a.canonical_dump();
        assert!(!dump.contains("addr"), "{name}");
        assert!(dump.contains("-> #"), "{name} has links");
        assert!(dump.lines().next().unwrap().starts_with("root #0"));
        // The dump changes with the design: another case, another text.
        if name != "read_empty" {
            assert_ne!(dump, load("read_empty").0.canonical_dump(), "{name}");
        }
    }
    // The addresses are not part of the dump: any other numbering gives the same text.
    for name in cases() {
        let a = load(&name).0.canonical_dump();
        let b = read(permute_addresses(&fixture(&name)).as_bytes())
            .unwrap()
            .0
            .canonical_dump();
        assert_eq!(a, b, "{name}");
    }
}

#[test]
fn canonical_dump_shows_a_changed_design() {
    let a = load("read_comb").0.canonical_dump();
    let edited = fixture("read_comb").replacen("\"op\": \"Add\"", "\"op\": \"Subtract\"", 1);
    let b = read(edited.as_bytes()).unwrap().0.canonical_dump();
    assert_ne!(a, b);
    assert!(b.contains("Subtract"));
}

#[test]
fn same_input_two_runs_same_dump() {
    // Two recorded runs of one case, written by two runs of the worker.
    let first = load("read_comb").0.canonical_dump();
    let second = read(fixture("read_comb.again").as_bytes())
        .unwrap()
        .0
        .canonical_dump();
    assert_eq!(first, second);
}

#[test]
fn unknown_kind_is_eqv0102() {
    let json = fixture("read_comb").replacen("\"kind\": \"Port\"", "\"kind\": \"NoSuchKind\"", 1);
    let d = err(&json);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code(), &EQV0102);
    assert!(d[0].message.contains("NoSuchKind"), "{}", d[0].message);
    // A symbol is read in SymbolKind: an expression kind on a symbol is unknown too.
    let json = fixture("read_comb").replacen("\"kind\": \"Port\"", "\"kind\": \"BinaryOp\"", 1);
    assert_eq!(err(&json)[0].code(), &EQV0102);
}

#[test]
fn dangling_link_is_eqv0105() {
    let json = fixture("read_comb").replacen(
        "\"internalSymbol\": \"8 a\"",
        "\"internalSymbol\": \"9999 a\"",
        1,
    );
    let d = err(&json);
    assert_eq!(d[0].code(), &EQV0105);
    assert!(
        d[0].message.contains("internalSymbol") && d[0].message.contains("`a`"),
        "{}",
        d[0].message
    );
    // A link the file does not have to hold stays unresolved without an error.
    let json = fixture("read_comb").replacen("\"symbol\": \"14 s\"", "\"symbol\": \"9999 s\"", 1);
    assert!(read(json.as_bytes()).is_ok());
    // The names of many bad links are listed once each, up to a cap, and counted.
    let json = fixture("read_comb").replace("\"internalSymbol\": \"", "\"internalSymbol\": \"9");
    let d = err(&json);
    assert!(d.len() >= 4 && d.iter().all(|x| x.code().as_str() == EQV0105.as_str()));
}

#[test]
fn deep_nesting_is_eqv0106_before_parse() {
    // Not valid JSON: the unclosed text would be EQV0104 if the parser saw it first.
    let deep = "[".repeat(100_000);
    let d = err(&deep);
    assert_eq!(d[0].code(), &EQV0106);
    let deep_braces = "{\"a\":".repeat(100_000);
    assert_eq!(err(&deep_braces)[0].code(), &EQV0106);
    // At the cap the text is parsed (the stack holds it) and refused for its shape.
    let at_cap = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    let d = err(&at_cap);
    assert_eq!(d[0].code(), &EQV0104);
    assert!(d[0].message.contains("not an object"), "{}", d[0].message);
    // One more level is refused before the parse.
    let over = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
    assert_eq!(err(&over)[0].code(), &EQV0106);
}

#[test]
fn brackets_in_strings_do_not_count() {
    let bracket_name = "[".repeat(100_000);
    let json = fixture("read_empty").replacen(
        "\"name\": \"read_empty\"",
        &format!("\"name\": \"{bracket_name}\""),
        1,
    );
    let (a, _) = read(json.as_bytes()).unwrap();
    assert!(a.nodes().iter().any(|n| n.name == bracket_name));
    // An escaped quote does not end the string, so the brackets after it are still text.
    let tricky = format!("a\\\"{}", "{".repeat(100_000));
    let json = fixture("read_empty").replacen(
        "\"name\": \"read_empty\"",
        &format!("\"name\": \"{tricky}\""),
        1,
    );
    assert!(read(json.as_bytes()).is_ok());
}

#[test]
fn malformed_text_is_eqv0104() {
    let good = fixture("read_comb");
    for bad in [
        String::new(),
        "[]".to_owned(),
        "{}".to_owned(),
        good[..good.len() / 2].to_owned(),
        format!("{good} trailing"),
        good.replacen("\"design\"", "\"desig\"", 1),
        good.replacen("\"definitions\": [", "\"definitions\": {\"x\": [", 1),
        good.replacen("\"kind\": \"Root\"", "\"kind\": \"Instance\"", 1),
        good.replacen("\"source_line\": 4", "\"source_line\": -4", 1),
        good.replacen("\"source_line\": 4,", "", 1),
        good.replacen("\"addr\": 5", "\"addr\": \"five\"", 1),
        good.replacen("\"addr\": 8", "\"addr\": 5", 1),
        good.replacen(
            "\"internalSymbol\": \"8 a\"",
            "\"internalSymbol\": \"99999999999999999999999 a\"",
            1,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (i, bad) = bad;
        let Err(d) = read(bad.as_bytes()) else {
            panic!("input {i} was accepted")
        };
        assert_eq!(d[0].code(), &EQV0104, "input {i}: {d:?}");
    }
}

#[test]
fn unprinted_constant_is_eqv0107() {
    let json = fixture("read_comb").replacen("\"value\": \"4'b10x1\"", "\"value\": \"4'b10q1\"", 1);
    let d = err(&json);
    assert_eq!(d[0].code(), &EQV0107);
    assert!(d[0].message.contains("4'b10q1"), "{}", d[0].message);
    let json = fixture("read_seq").replacen("\"constant\": \"8'd0\"", "\"constant\": \"ten\"", 1);
    assert_eq!(err(&json)[0].code(), &EQV0107);
}

#[test]
fn a_type_written_again_is_one_node() {
    let (a, _) = load("read_comb");
    let logic = a
        .nodes()
        .iter()
        .filter(|n| n.kind == "ScalarType" && n.name == "logic")
        .count();
    assert_eq!(logic, 1);
    // Ports a and b share one type node.
    let ports: Vec<_> = a.nodes().iter().filter(|n| n.kind == "Port").collect();
    assert_eq!(ports[0].get("type"), ports[1].get("type"));
}

/// A tiny fixed-seed generator: no `rand`, the same bytes on every run.
struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Xorshift(0x2026_1031);
    // Random bytes.
    for len in [0usize, 1, 2, 7, 64, 1000] {
        for _ in 0..40 {
            let data: Vec<u8> = (0..len).map(|_| (rng.next() >> 24) as u8).collect();
            let _ = read(&data);
        }
    }
    // Mutated fixtures: cuts, flipped bytes and swapped structure characters.
    let base = fixture("read_seq").into_bytes();
    let special = *b"{}[]\",:\\0123456789 ";
    for _ in 0..300 {
        let mut data = base.clone();
        for _ in 0..(1 + rng.next() % 6) {
            let at = (rng.next() % data.len() as u64) as usize;
            match rng.next() % 4 {
                0 => data[at] = special[(rng.next() % special.len() as u64) as usize],
                1 => data[at] = (rng.next() >> 16) as u8,
                2 => data.truncate(at.max(1)),
                _ => {
                    data.remove(at);
                }
            }
        }
        let _ = read(&data);
    }
    #[cfg(feature = "testing")]
    sc_equiv_rtl::fuzz::fuzz_one(&base);
}

/// A root with the members `members` (JSON text) and no definitions.
fn root_with(members: &str) -> String {
    format!(
        r#"{{"design":{{"name":"$root","kind":"Root","addr":1,"members":[{members}]}},"definitions":[]}}"#
    )
}

const PORT_DANGLING: &str = r#"{"name":"x","kind":"Port","addr":10,"internalSymbol":"11 x"}"#;

fn instance_with_connection(port: &str) -> String {
    format!(r#"{{"name":"u","kind":"Instance","addr":3,"connections":[{{"port":{port}}}]}}"#)
}

#[test]
fn a_repeated_key_is_eqv0104() {
    let good = root_with("");
    assert!(read(good.as_bytes()).is_ok());
    let dup = good.replacen(r#""addr":1,"#, r#""addr":1,"addr":2,"#, 1);
    let d = err(&dup);
    assert_eq!(d[0].code(), &EQV0104);
    assert!(
        d[0].message.contains("addr") && d[0].message.contains("repeated"),
        "{}",
        d[0].message
    );
    // At the top and in a plain object too.
    let top = good.replacen(
        r#""definitions":[]"#,
        r#""definitions":[],"definitions":[]"#,
        1,
    );
    assert_eq!(err(&top)[0].code(), &EQV0104);
    let plain = root_with(r#"{"name":"n","kind":"Port","addr":5,"o":{"k":1,"k":2}}"#);
    assert_eq!(err(&plain)[0].code(), &EQV0104);
}

#[test]
fn an_unknown_top_level_member_is_eqv0104() {
    let json = root_with("").replacen(r#""definitions":[]"#, r#""definitions":[],"extra":1"#, 1);
    let d = err(&json);
    assert_eq!(d[0].code(), &EQV0104);
    assert!(d[0].message.contains("extra"), "{}", d[0].message);
}

#[test]
fn a_repeated_address_must_be_the_same_node() {
    let a = r#"{"name":"a","kind":"Port","addr":10,"source_file":"f.sv","source_line":1,"source_column":1}"#;
    assert!(read(root_with(&format!("{a},{a}")).as_bytes()).is_ok());
    let other_name = a.replace(r#""name":"a""#, r#""name":"b""#);
    assert_eq!(
        err(&root_with(&format!("{a},{other_name}")))[0].code(),
        &EQV0104
    );
    let other_span = a.replace(r#""source_line":1"#, r#""source_line":2"#);
    assert_eq!(
        err(&root_with(&format!("{a},{other_span}")))[0].code(),
        &EQV0104
    );
    let other_kind = a.replace("Port", "Net");
    assert_eq!(
        err(&root_with(&format!("{a},{other_kind}")))[0].code(),
        &EQV0104
    );
}

#[test]
fn links_inside_connections_may_dangle_unless_the_node_is_met_elsewhere() {
    // Only under `connections`: the body the port links into is not written.
    let only = root_with(&instance_with_connection(PORT_DANGLING));
    assert!(read(only.as_bytes()).is_ok());
    // The same port node (same address) first under `connections`, then as a member: checked.
    let both = root_with(&format!(
        "{},{}",
        instance_with_connection(PORT_DANGLING),
        PORT_DANGLING
    ));
    let d = err(&both);
    assert_eq!(d[0].code(), &EQV0105);
    assert!(d[0].message.contains("internalSymbol"), "{}", d[0].message);
    // As a plain member alone it is checked as well.
    assert_eq!(err(&root_with(PORT_DANGLING))[0].code(), &EQV0105);
}

#[test]
fn two_identical_instances_read_with_unwritten_links_in_connections() {
    let (ast, _) = load("read_twins");
    let leafs = ast
        .nodes()
        .iter()
        .filter(|n| n.kind == "Instance" && n.name.starts_with('u'))
        .count();
    assert_eq!(leafs, 2);
    // The second instance's connections link into a body the file does not hold.
    assert!(
        ast.unwritten_links().len() > 1,
        "{:?}",
        ast.unwritten_links()
    );
}

#[test]
fn only_the_target_accessor_follows_a_link_and_it_can_fail() {
    let (empty, _) = load("read_empty");
    let def = empty.inspect(empty.definitions[0]);
    let Some(Value::Link(wire)) = def.get("defaultNetType") else {
        panic!("no link")
    };
    let e = empty.target(wire).unwrap_err();
    assert_eq!(e.code(), &EQV0105);
    assert!(e.message.contains("wire"), "{}", e.message);
}

#[test]
fn a_refused_child_under_a_supported_parent_refuses() {
    let (ast, _) = load("read_seq");
    let top = &ast.top_instances()[0];
    let body = top.body.expect("body");
    let Some(Value::List(members)) = body.get("members") else {
        panic!("members")
    };
    let port = members
        .iter()
        .find_map(|m| match m {
            Value::Node(id) if ast.inspect(*id).kind == "ProceduralBlock" => Some(id),
            _ => None,
        })
        .expect("a procedural block");
    // The body is supported; its procedural block is refused.
    let e = ast.node(*port).unwrap_err();
    assert_eq!(e.code(), &EQV0101);
    assert!(
        e.message.contains("SymbolKind::ProceduralBlock"),
        "{}",
        e.message
    );
    // `child` refuses the same way, and a supported child passes.
    let inst = ast.root_members()[1];
    let inst = ast.node(inst).unwrap();
    assert!(ast.child(inst, "body").unwrap().is_some());
    assert!(ast.child(inst, "nothing").unwrap().is_none());
    let mut refused = inst.clone();
    refused.fields.push(("port".to_owned(), Value::Node(*port)));
    assert_eq!(ast.child(&refused, "port").unwrap_err().code(), &EQV0101);
}

#[test]
fn deep_lists_inside_a_node_are_eqv0106_and_the_rest_dumps_on_a_small_stack() {
    let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    let field = |n: usize| format!(r#"{{"name":"n","kind":"Port","addr":5,"o":{}}}"#, nest(n));
    let d = err(&root_with(&field(65)));
    assert_eq!(d[0].code(), &EQV0106);
    assert!(d[0].message.contains("64"), "{}", d[0].message);
    // At the cap it reads, and dump, clone, compare and drop run on this test thread.
    let (ast, _) = read(root_with(&field(64)).as_bytes()).unwrap();
    let dump = ast.canonical_dump();
    assert!(dump.contains("[[[["));
    let copy = ast.clone();
    assert_eq!(copy, ast);
    drop(copy);
}

/// The type node of the variable `name`, through a link when the type is a typedef or an enum.
fn type_of<'a>(ast: &'a Ast, name: &str) -> &'a Node {
    let var = ast
        .nodes()
        .iter()
        .find(|n| n.kind == "Variable" && n.name == name)
        .unwrap_or_else(|| panic!("no variable {name}"));
    match var.get("type") {
        Some(Value::Node(id)) => ast.node(*id).unwrap(),
        Some(Value::Link(l)) => ast.node(ast.target(l).unwrap()).unwrap(),
        other => panic!("{name}: type {other:?}"),
    }
}

/// One line per declaration of `tests/rtl/read_types.sv`: the variable, the kind of its type
/// and the sign that IEEE 1800-2023 gives it (6.11.1: `int`, `shortint`, `longint`, `byte` and
/// `integer` are signed and `bit`, `logic` and `reg` vectors are not, unless `signed` or
/// `unsigned` says otherwise; 7.2.1 and 7.3.1: a packed struct or union is unsigned unless
/// `signed`; 6.19.4: an enum has the sign of its base type, `int` if there is none; a typedef
/// has the sign of its type).
const SIGNS: &[(&str, &str, bool)] = &[
    ("v_int", "PredefinedIntegerType", true),
    ("v_uint", "PredefinedIntegerType", false),
    ("v_byte", "PredefinedIntegerType", true),
    ("v_ubyte", "PredefinedIntegerType", false),
    ("v_short", "PredefinedIntegerType", true),
    ("v_ushort", "PredefinedIntegerType", false),
    ("v_long", "PredefinedIntegerType", true),
    ("v_ulong", "PredefinedIntegerType", false),
    ("v_integer", "PredefinedIntegerType", true),
    ("v_uinteger", "PredefinedIntegerType", false),
    ("v_bit", "PackedArrayType", false),
    ("v_sbit", "PackedArrayType", true),
    ("v_logic", "PackedArrayType", false),
    ("v_slogic", "PackedArrayType", true),
    ("v_pa", "PackedArrayType", false),
    ("v_spa", "PackedArrayType", true),
    ("v_ps", "PackedStructType", false),
    ("v_pss", "PackedStructType", true),
    ("v_pu", "PackedUnionType", false),
    ("v_psu", "PackedUnionType", true),
    ("v_enum", "EnumType", true),
    ("v_enum_u", "EnumType", false),
    ("v_enum_l", "EnumType", false),
    ("v_enum_ls", "EnumType", true),
    ("v_t_int", "TypeAlias", true),
    ("v_t_uint", "TypeAlias", false),
    ("v_t_logic", "TypeAlias", false),
    ("v_t_slogic", "TypeAlias", true),
    ("v_t_ps", "TypeAlias", false),
    ("v_t_pss", "TypeAlias", true),
    ("v_t_enum_u", "TypeAlias", false),
    ("v_t_enum_ls", "TypeAlias", true),
];

#[test]
fn the_sign_of_every_declared_integral_type_is_written() {
    let (a, _) = load("read_types");
    for (name, kind, signed) in SIGNS {
        let t = type_of(&a, name);
        assert_eq!(t.kind, *kind, "{name}");
        assert_eq!(
            t.get("isSigned"),
            Some(&Value::Bool(*signed)),
            "{name}: {} {}",
            t.kind,
            t.name
        );
    }
}

#[test]
fn a_type_used_twice_and_a_user_net_type_read_with_their_position() {
    let (a, _) = load("read_types");
    // The anonymous packed struct of `v_ps` is the type of `v_ps` where it is declared and again
    // in the assignments; it is one node, at the line of its declaration.
    let structs = a
        .nodes()
        .iter()
        .filter(|n| {
            n.kind == "PackedStructType"
                && n.name.is_empty()
                && n.span.is_some_and(|s| s.line == 20)
        })
        .count();
    assert_eq!(structs, 1);
    let unions = a
        .nodes()
        .iter()
        .filter(|n| n.kind == "PackedUnionType" && n.span.is_some_and(|s| s.line == 22))
        .count();
    assert_eq!(unions, 1);
    // Both nets have the one user net type.
    let net = |name: &str| {
        a.nodes()
            .iter()
            .find(|n| n.kind == "Net" && n.name == name)
            .and_then(|n| n.get("netType"))
            .cloned()
    };
    assert!(net("n1").is_some());
    assert_eq!(net("n1"), net("n2"));
}

#[test]
fn the_kind_of_every_conversion_is_written() {
    let (a, _) = load("read_conv");
    let mut found: Vec<(u32, String)> = a
        .nodes()
        .iter()
        .filter(|n| n.kind == "Conversion")
        .map(|n| {
            let kind = match n.get("conversionKind") {
                Some(Value::Str(s)) => s.clone(),
                other => panic!("a conversion without its kind: {other:?}"),
            };
            (n.span.expect("a conversion has a position").line, kind)
        })
        .collect();
    found.sort();
    // `tests/rtl/read_conv.sv`, one statement to a line: `w = a` widens by an implicit
    // conversion (11.8.2), the two operands of `a + b` are propagated to the width of the
    // context (11.6.1), `8'(a)` is a cast (6.24.1), `{<<4{c}}` is a streaming concatenation
    // (11.4.14) and `w64_t'(arr)` casts an unpacked array to a packed type (6.24.3).
    let want = [
        (15, "Implicit"),
        (16, "Propagated"),
        (16, "Propagated"),
        (17, "Explicit"),
        (18, "StreamingConcat"),
        (19, "BitstreamCast"),
    ];
    let want: Vec<(u32, String)> = want.iter().map(|(l, k)| (*l, (*k).to_owned())).collect();
    assert_eq!(found, want);
}
