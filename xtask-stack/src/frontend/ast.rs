//! Checks of the `--ast-json` mode of the slang worker, run by `cargo xtask frontend check`
//! (they need the pinned worker and the slang driver of `nix develop .#synth`):
//!
//! - every case: two runs give the same bytes (the object addresses of slang are renumbered, so
//!   a number that stays an address shows as a difference), the text has the envelope of slang's
//!   serializer, and the exit code is 0, or 3 with the errors on standard error and a count;
//! - the settings probes: a setting of the bundle changes what the worker does (the language
//!   version, the translate-off formats, unknown modules, the regions the note counts), so a
//!   worker that ignores the bundle fails;
//! - the driver control: the plain slang driver, given the flags of the page
//!   `design/equivalence-check/slang-settings`, writes the same AST as the worker: both are read by the reader of
//!   `sc-equiv-rtl` and their canonical dumps are equal (the worker writes a type once; the
//!   reader resolves the references).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use sc_frontend::exchange::bundle::{
    BundleInput, CompilationUnit, SLANG_LIMITS, SLANG_SETTINGS, SlangOptions, bundle,
};

use super::{Case, Worker, case_bundle, first_difference};
use crate::equiv::record;

/// The exit code of the worker in `--ast-json` mode when there are errors.
const EXIT_ERRORS: i32 = 3;

/// What the worker did in `--ast-json` mode.
pub(crate) struct AstRun {
    /// The file `ast.json`.
    pub(crate) json: Vec<u8>,
    /// The exit code.
    pub(crate) exit: i32,
    /// Standard error.
    pub(crate) stderr: String,
}

/// Checks that `bytes` is what slang's AST serializer writes at the top level: the text starts
/// with the object member `design`, has the member `definitions` at the first level and ends
/// with the closing brace. slang writes this envelope itself, one member or bracket to a line
/// (the worker leaves the indentation out), so the check reads it as text; a design may nest
/// deeper than a JSON reader allows.
pub(super) fn shape(bytes: &[u8]) -> std::result::Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    if !text.starts_with("{\n\"design\": {\n") {
        return Err("does not start with the member `design`".into());
    }
    if !text.trim_end().ends_with("\n}") {
        return Err("does not end with the closing brace".into());
    }
    if text.matches("\n\"definitions\": [").count() != 1 {
        return Err("has not exactly one first-level `definitions`".into());
    }
    if text.contains("\"sc-slang-exchange\"") {
        return Err("holds the exchange format".into());
    }
    Ok(())
}

/// The worker JSON without the two members that the worker adds to what the plain driver writes:
/// `conversionKind` on a conversion, and `isSigned` on an integral type other than a scalar
/// (the driver writes `isSigned` for a scalar type). The text has one member or bracket to a
/// line; the owner of an `isSigned` is the node whose `kind` line came last. A removed last
/// member takes the comma of the line before it.
pub(crate) fn without_additions(json: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(json);
    let mut out: Vec<&str> = Vec::new();
    let mut kind = "";
    for line in text.lines() {
        let body = line.trim_start();
        if let Some(k) = body.strip_prefix("\"kind\": \"") {
            kind = k.trim_end_matches(',').trim_end_matches('"');
        }
        let drop = body.starts_with("\"conversionKind\": ")
            || (body.starts_with("\"isSigned\": ") && kind != "ScalarType");
        if drop {
            if !body.ends_with(',')
                && let Some(prev) = out.last_mut()
                && let Some(p) = prev.strip_suffix(',')
            {
                *prev = p;
            }
            continue;
        }
        out.push(line);
    }
    let mut s = out.join("\n");
    s.push('\n');
    s.into_bytes()
}

/// The members of the serializer that hold an address, as the worker reads them
/// (`kLinkMembers` in `workers/slang/src/astjson.cpp`, where the list is derived from
/// `ASTSerializer.cpp` of slang 12.1): the number `addr`, and the string `<address> <name>` of
/// `writeLink` and of a printed type.
const LINK_MEMBERS: [&str; 32] = [
    "symbol",
    "member",
    "package",
    "internalSymbol",
    "target",
    "subroutine",
    "primitiveType",
    "pathSource",
    "pathDest",
    "modport",
    "loopVariable",
    "instance",
    "import",
    "ifaceInstance",
    "genericClass",
    "formal",
    "firstProduction",
    "field",
    "definition",
    "defaultNetType",
    "coverpoint",
    "checker",
    "body",
    "block",
    "baseGroup",
    "type",
    "baseType",
    "elementType",
    "indexType",
    "returnType",
    "targetType",
    "netType",
];

/// The names of the `.cpp` files under `dir`, recursively.
fn cpp_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            cpp_files(&path, out)?;
        } else if super::has_ext(&path.to_string_lossy(), "cpp") {
            out.push(path);
        }
    }
    out.sort();
    Ok(())
}

/// The member names of the serializer that hold an address, read from the sources of slang
/// under `source/ast` (`text` of each file): the first argument of every `writeLink("name", ...)`,
/// and the first argument of every `write("name", <expression>)` on one line whose expression
/// names a type (`Type` or `type` in it) and is not text (no quote, no `toString(`): the places
/// where the serializer passes a type, which it writes as a link string.
pub(super) fn link_members_in(texts: &[String]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for text in texts {
        for line in text.lines() {
            let mut rest = line;
            while let Some(at) = rest.find("writeLink(\"") {
                rest = &rest[at + 11..];
                if let Some(end) = rest.find('"') {
                    names.insert(rest[..end].to_owned());
                }
            }
            let mut rest = line;
            while let Some(at) = rest.find("write(\"") {
                rest = &rest[at + 7..];
                let Some(end) = rest.find('"') else { break };
                let name = &rest[..end];
                let args = &rest[end + 1..];
                let Some(args) = args.strip_prefix(", ") else {
                    continue;
                };
                let Some(close) = args.find(')') else {
                    continue;
                };
                let arg = &args[..=close.min(args.len() - 1)];
                if arg.contains("ype")
                    && !arg.contains('"')
                    && !arg.contains("toString(")
                    && name.chars().all(|c| c.is_ascii_alphabetic())
                {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

/// The names in the table `kLinkMembers` of the worker's `astjson.cpp`.
#[cfg(test)]
pub(super) fn worker_link_members(astjson_cpp: &str) -> BTreeSet<String> {
    let table = astjson_cpp
        .split("kLinkMembers[] = {")
        .nth(1)
        .and_then(|t| t.split("};").next())
        .unwrap_or("");
    table
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// The failures of the member list: the names the pinned slang writes addresses in are
/// `LINK_MEMBERS`, so a slang that renames or adds a link fails here. Needs the slang source
/// of `SC_EQUIV_TOOLS` (`src` of the `slang` entry).
pub(super) fn link_members_check() -> Result<Vec<String>> {
    let manifest = std::env::var("SC_EQUIV_TOOLS")
        .context("SC_EQUIV_TOOLS is not set; run inside `nix develop .#synth`")?;
    let text = std::fs::read_to_string(&manifest).with_context(|| format!("reading {manifest}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).context("parsing the tool manifest")?;
    let src = v["tools"]["slang"]["src"]
        .as_str()
        .context("the tool manifest has no slang src")?;
    let mut files = Vec::new();
    cpp_files(&Path::new(src).join("source/ast"), &mut files)?;
    let texts = files
        .iter()
        .map(|f| std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display())))
        .collect::<Result<Vec<_>>>()?;
    let found = link_members_in(&texts);
    let known: BTreeSet<String> = LINK_MEMBERS.iter().map(|m| (*m).to_owned()).collect();
    let mut failures = Vec::new();
    for new in found.difference(&known) {
        failures.push(format!(
            "link members: slang writes an address in `{new}`, which the worker does not renumber"
        ));
    }
    for gone in known.difference(&found) {
        failures.push(format!(
            "link members: `{gone}` is in the list of the worker and slang no longer writes it"
        ));
    }
    Ok(failures)
}

/// One container of the JSON being read.
struct Level {
    object: bool,
    expect_key: bool,
    key: String,
}

/// Replaces every address of `text`, JSON written by slang's serializer, by its number in the
/// order of first appearance, 1, 2, ...: what the worker does, so the output of the plain driver
/// can be compared. The text is read as JSON tokens and only the numbers of the member `addr`
/// and the leading digits of a string `<digits> <name>` that is the value of a member of
/// `LINK_MEMBERS` are replaced; every other byte, a constant or a string of the design whatever
/// it looks like, stays.
pub(crate) fn renumber(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut out = String::with_capacity(text.len());
    let mut stack: Vec<Level> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'{' | b'[' => {
                let object = c == b'{';
                stack.push(Level {
                    object,
                    expect_key: object,
                    key: String::new(),
                });
            }
            b'}' | b']' => {
                stack.pop();
            }
            b':' => {
                if let Some(top) = stack.last_mut() {
                    top.expect_key = false;
                }
            }
            b',' => {
                if let Some(top) = stack.last_mut() {
                    top.expect_key = top.object;
                }
            }
            b'"' => {
                // The end of the string: the next unescaped quote.
                let mut end = i + 1;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                let content = &text[i + 1..end.min(text.len())];
                let is_key = stack.last().is_some_and(|t| t.object && t.expect_key);
                out.push('"');
                if is_key {
                    if let Some(top) = stack.last_mut() {
                        content.clone_into(&mut top.key);
                        top.expect_key = false;
                    }
                    out.push_str(content);
                } else {
                    let member = stack
                        .last()
                        .filter(|t| t.object)
                        .map_or("", |t| t.key.as_str());
                    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
                    if LINK_MEMBERS.contains(&member)
                        && digits > 0
                        && content.as_bytes().get(digits) == Some(&b' ')
                    {
                        let next = ids.len() + 1;
                        let id = *ids.entry(&content[..digits]).or_insert(next);
                        out.push_str(&id.to_string());
                        out.push_str(&content[digits..]);
                    } else {
                        out.push_str(content);
                    }
                }
                if end < bytes.len() {
                    out.push('"');
                }
                i = end + 1;
                continue;
            }
            b'0'..=b'9' | b'-' => {
                let mut end = i;
                while end < bytes.len()
                    && (bytes[end].is_ascii_digit() || b".eE+-".contains(&bytes[end]))
                {
                    end += 1;
                }
                let token = &text[i..end];
                let member = stack
                    .last()
                    .filter(|t| t.object)
                    .map_or("", |t| t.key.as_str());
                if member == "addr" && token.bytes().all(|d| d.is_ascii_digit()) {
                    let next = ids.len() + 1;
                    let id = *ids.entry(token).or_insert(next);
                    out.push_str(&id.to_string());
                } else {
                    out.push_str(token);
                }
                i = end;
                continue;
            }
            _ => {}
        }
        // The byte is part of the text; a multi-byte character is copied whole.
        let len = text[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&text[i..i + len]);
        i += len;
    }
    out
}

/// The failures of one case: two runs differ, the envelope is wrong, the exit code and the
/// standard error do not agree, or the worker found errors the exchange fixture does not have.
pub(super) fn check_case(worker: &Worker, case: &Case, fixture: &[u8]) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    let name = &case.name;
    let first = worker.ast_json(&case_bundle(case, false))?;
    let again = worker.ast_json(&case_bundle(case, false))?;
    if let Some(at) = first_difference(&first.json, &again.json) {
        failures.push(format!("{name}: two --ast-json runs differ at byte {at}"));
    }
    // Under seccomp the mode writes the same bytes and ends the same way.
    let seccomp = worker.ast_json_with(&case_bundle(case, false), &["--sandbox", "seccomp"])?;
    if let Some(at) = first_difference(&first.json, &seccomp.json) {
        failures.push(format!(
            "{name}: the --ast-json run under seccomp differs at byte {at}"
        ));
    }
    if first.exit != seccomp.exit || first.stderr != seccomp.stderr {
        failures.push(format!(
            "{name}: the --ast-json run under seccomp ends differently"
        ));
    }
    if first.exit != again.exit || first.stderr != again.stderr {
        failures.push(format!("{name}: two --ast-json runs end differently"));
    }
    // A diagnostic that the worker makes an error in the exchange is one in this mode too.
    let reversed = "\"severity\":\"error\",\"name\":\"RangeSelectReversed\"";
    if String::from_utf8_lossy(fixture).contains(reversed)
        && !first.stderr.contains("error: RangeSelectReversed: ")
    {
        failures.push(format!(
            "{name}: --ast-json has no error `RangeSelectReversed`, the exchange fixture has one"
        ));
    }
    if let Err(why) = shape(&first.json) {
        failures.push(format!("{name}: --ast-json output: {why}"));
    }
    // The numbers of the addresses are 1, 2, ... in order of first appearance; renumbering the
    // output again changes nothing unless an address was left in a member the worker misses.
    if let Ok(text) = std::str::from_utf8(&first.json)
        && renumber(text) != text
    {
        failures.push(format!(
            "{name}: --ast-json output holds an address that is not renumbered"
        ));
    }
    match (first.exit, first.stderr.lines().last()) {
        (0, _) => {}
        (EXIT_ERRORS, Some(last)) if last.ends_with(" error") || last.ends_with(" errors") => {
            let lines = first
                .stderr
                .lines()
                .filter(|l| l.starts_with("error: "))
                .count();
            let counted = last.split(' ').next().and_then(|n| n.parse::<usize>().ok());
            if counted != Some(lines) {
                failures.push(format!(
                    "{name}: the count `{last}` is not the {lines} lines"
                ));
            }
            // An error of the worker or of slang in this mode is one of the exchange too.
            if !String::from_utf8_lossy(fixture).contains("\"severity\":\"error\"") {
                failures.push(format!(
                    "{name}: --ast-json found errors, the exchange fixture has none"
                ));
            }
        }
        (exit, _) => failures.push(format!(
            "{name}: --ast-json ended with {exit}: {}",
            first.stderr.trim()
        )),
    }
    Ok(failures)
}

// ---------------------------------------------------------------------------------------
// Settings probes

/// The bundle for the single source `m.sv` with the text `source`, top `m`.
fn probe_bundle(source: &str) -> String {
    let bytes = bundle(&BundleInput {
        sources: &[("m.sv", source)],
        headers: &[],
        include_dirs: &[],
        defines: &[],
        unit: CompilationUnit::PerFile,
        top: &["m".to_owned()],
        params: &[],
        limits: &SLANG_LIMITS,
        options: &SlangOptions::default(),
    });
    String::from_utf8(bytes).unwrap_or_default()
}

/// `bundle` with the member text `from` replaced by `to`; `from` must be there.
fn edit(bundle: &str, from: &str, to: &str) -> String {
    assert!(bundle.contains(from), "the bundle has no `{from}`");
    bundle.replacen(from, to, 1)
}

/// `bundle` with the translate-off formats `formats`.
fn with_formats(bundle: &str, formats: &[&str]) -> String {
    let list = SLANG_SETTINGS
        .translate_off_formats
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(",");
    let new = formats
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(",");
    edit(
        bundle,
        &format!("\"translate_off_formats\":[{list}]"),
        &format!("\"translate_off_formats\":[{new}]"),
    )
}

/// A source with a triple quoted string, which is new in 1800-2023.
const TRIPLE_QUOTED: &str = "module m;\n  parameter string S = \"\"\"a\"\"\";\nendmodule\n";
/// A source with a syntax error between `translate_off` and `translate_on`.
const SKIPPED_ERROR: &str =
    "module m;\n// synopsys translate_off\nassign = ;\n// synopsys translate_on\nendmodule\n";
/// A source that instantiates a module that is not defined.
const UNKNOWN_MODULE: &str = "module m;\n  nomod u ();\nendmodule\n";
/// A source with a region of a format that only the bundle below names.
const OWN_FORMAT: &str = "module m;\n// acme begin_off\n  x\n// acme end_on\nendmodule\n";
/// Two parents that each declare a nested module `inner`: slang keeps definitions of one name
/// in the order of a hash map of pointers.
const NESTED: &str = "module m;\n  p1 a ();\n  p2 b ();\nendmodule\nmodule p1;\n  module inner; endmodule\n  inner i ();\nendmodule\nmodule p2;\n  module inner; wire x; endmodule\n  inner i ();\nendmodule\n";
/// A string parameter that looks like a link, a 64-bit constant of 11 or more digits, and a
/// typedef with a variable and a constant of its type (their type is a link): the data stays,
/// the links are renumbered.
const DATA: &str = "module m;\n  typedef logic [7:0] byte_t;\n  parameter string S = \"12345678901 foo\";\n  parameter longint W = 12345678901234;\n  byte_t v;\n  localparam byte_t C = 8'd5;\nendmodule\n";
/// The runs of the determinism probe.
const NESTED_RUNS: usize = 8;
/// The format of `OWN_FORMAT`.
const OWN_FORMAT_LINE: &str = "acme,begin_off,end_on";

/// A cast: the worker writes its kind over a slot of the first pass.
const CAST: &str =
    "module m (input logic [3:0] a, output logic [7:0] y);\n  assign y = 8'(a);\nendmodule\n";
/// A conversion that the walk of the worker does not reach: the initial value of a field of a
/// struct that is only the default of a type parameter (`ConversionMarker` in `astjson.cpp`).
const CONVERSION_OUT_OF_REACH: &str =
    "module m #(parameter type T = struct { logic [7:0] f = 4'd5; });\nendmodule\n";

/// The digits in front of each occurrence of `tail` in `text` (`<digits><tail>`).
fn link_prefixes(text: &str, tail: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices(tail) {
        let digits: String = text[..at]
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !digits.is_empty() {
            out.push(digits);
        }
    }
    out
}

/// The source lines of the definitions named `inner` in the `definitions` array of `json`, in
/// the order of the array.
fn inner_lines(json: &str) -> Vec<u64> {
    let defs = json.split("\n\"definitions\": [").nth(1).unwrap_or("");
    let mut out = Vec::new();
    let mut inside = false;
    for line in defs.lines() {
        let line = line.trim();
        if line == "\"name\": \"inner\"," {
            inside = true;
        } else if inside && let Some(n) = line.strip_prefix("\"source_line\": ") {
            out.extend(n.trim_end_matches(',').parse::<u64>().ok());
            inside = false;
        }
    }
    out
}

/// The probe `data`: what looks like an address in the design stays, the links are renumbered.
fn probe_data(worker: &Worker) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    // The numbers and strings of the design are not addresses, whatever they look like; the
    // links to the typedef are.
    let data = worker.ast_json(probe_bundle(DATA).as_bytes())?;
    let text = String::from_utf8_lossy(&data.json).into_owned();
    for kept in ["12345678901 foo", "12345678901234"] {
        if !text.contains(kept) {
            failures.push(format!(
                "probe `data`: `{kept}` of the design is not in the output"
            ));
        }
    }
    let prefixes = link_prefixes(&text, " m.byte_t\"");
    if prefixes.is_empty() || prefixes.iter().any(|n| n.len() > 4) {
        failures.push(format!(
            "probe `data`: the links to `m.byte_t` are {prefixes:?}, not small numbers"
        ));
    }
    Ok(failures)
}

/// The probe `nested`: definitions of one name in source order, the same bytes on every run.
fn probe_nested(worker: &Worker) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    // Definitions of one name come in the order of their source location, on every run.
    let nested = probe_bundle(NESTED);
    let runs = (0..NESTED_RUNS)
        .map(|_| worker.ast_json(nested.as_bytes()))
        .collect::<Result<Vec<_>>>()?;
    if runs.iter().any(|r| r.exit != 0) {
        failures.push("probe `nested`: --ast-json found errors in the nested modules".to_owned());
    }
    if runs.iter().any(|r| r.json != runs[0].json) {
        failures.push(format!(
            "probe `nested`: {NESTED_RUNS} runs give different bytes"
        ));
    }
    let lines = inner_lines(&String::from_utf8_lossy(&runs[0].json));
    if lines.len() != 2 || lines[0] >= lines[1] {
        failures.push(format!(
            "probe `nested`: the definitions `inner` stand at lines {lines:?}, not in order"
        ));
    }
    Ok(failures)
}

/// The probe `conversions`: a cast gets its kind written over the slot of the first pass, and a
/// conversion that the walk misses is an error that leaves no output (the file is emptied: a
/// consumer must not read a slot that was not filled).
fn probe_conversions(worker: &Worker) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    let run = worker.ast_json(probe_bundle(CAST).as_bytes())?;
    let text = String::from_utf8_lossy(&run.json);
    if run.exit != 0 || !text.contains("\"conversionKind\": \"Explicit\"") {
        failures.push(format!(
            "probe `conversions`: the cast has no `Explicit` kind (exit {}): {}",
            run.exit,
            run.stderr.trim()
        ));
    }
    if text.contains("\"conversionKind\": \"0") {
        failures.push("probe `conversions`: a slot of the first pass is not filled".into());
    }
    let run = worker.ast_json(probe_bundle(CONVERSION_OUT_OF_REACH).as_bytes())?;
    if run.exit != EXIT_ERRORS
        || !run
            .stderr
            .contains("conversion expressions were serialized without their conversion kind")
    {
        failures.push(format!(
            "probe `conversions`: a conversion out of reach ended with {}, not the error: {}",
            run.exit,
            run.stderr.trim()
        ));
    }
    if !run.json.is_empty() {
        failures.push(format!(
            "probe `conversions`: the output holds {} bytes after the error, not none",
            run.json.len()
        ));
    }
    Ok(failures)
}

/// The failures of the settings probes.
pub(super) fn probes(worker: &Worker) -> Result<Vec<String>> {
    let mut failures = Vec::new();
    // (name, bundle, expected exit code of `--ast-json`)
    let ast: Vec<(&str, String, i32)> = vec![
        (
            "language 2023 accepts a triple quoted string",
            probe_bundle(TRIPLE_QUOTED),
            0,
        ),
        (
            "language 2017 refuses a triple quoted string",
            edit(
                &probe_bundle(TRIPLE_QUOTED),
                "\"language_version\":\"1800-2023\"",
                "\"language_version\":\"1800-2017\"",
            ),
            EXIT_ERRORS,
        ),
        (
            "six formats skip the region",
            probe_bundle(SKIPPED_ERROR),
            0,
        ),
        (
            "no format reads the region",
            with_formats(&probe_bundle(SKIPPED_ERROR), &[]),
            EXIT_ERRORS,
        ),
        (
            "another format reads the region",
            with_formats(
                &probe_bundle(SKIPPED_ERROR),
                &["xilinx,translate_off,translate_on"],
            ),
            EXIT_ERRORS,
        ),
        ("unknown modules are cells", probe_bundle(UNKNOWN_MODULE), 0),
        (
            "unknown modules are errors when not ignored",
            edit(
                &probe_bundle(UNKNOWN_MODULE),
                "\"ignore_unknown_modules\":true",
                "\"ignore_unknown_modules\":false",
            ),
            EXIT_ERRORS,
        ),
    ];
    for (name, bundle, want) in ast {
        let run = worker.ast_json(bundle.as_bytes())?;
        if run.exit != want {
            failures.push(format!(
                "probe `{name}`: --ast-json ended with {}, not {want}: {}",
                run.exit,
                run.stderr.trim()
            ));
        }
    }
    failures.extend(probe_data(worker)?);
    failures.extend(probe_nested(worker)?);
    failures.extend(probe_conversions(worker)?);
    // The formats of the bundle are the ones that the lexer skips and that the note counts: a
    // format of the bundle that the worker does not know is a region, one that the bundle lacks
    // is not.
    let own = with_formats(&probe_bundle(OWN_FORMAT), &[OWN_FORMAT_LINE]);
    let counts = [
        (own, "1 region skipped", Some(0)),
        (probe_bundle(OWN_FORMAT), "0 regions skipped", None),
    ];
    for (bundle, want, ast_exit) in counts {
        let exchange = String::from_utf8_lossy(&worker.elaborate(bundle.as_bytes())?).into_owned();
        if !exchange.contains(want) {
            let at = exchange.find("TranslateOffApplied").unwrap_or(0);
            failures.push(format!(
                "probe `regions`: the exchange has no `{want}`: {}",
                exchange.get(at..at + 300).unwrap_or("")
            ));
        }
        if let Some(want_exit) = ast_exit {
            let run = worker.ast_json(bundle.as_bytes())?;
            if run.exit != want_exit {
                failures.push(format!(
                    "probe `regions`: --ast-json ended with {}, not {want_exit}: {}",
                    run.exit,
                    run.stderr.trim()
                ));
            }
        }
    }
    Ok(failures)
}

// ---------------------------------------------------------------------------------------
// The control against the plain driver

/// The path of the slang driver in the tool manifest `SC_EQUIV_TOOLS`.
pub(crate) fn driver_path() -> Result<String> {
    let manifest = std::env::var("SC_EQUIV_TOOLS")
        .context("SC_EQUIV_TOOLS is not set; run inside `nix develop .#synth`")?;
    let text = std::fs::read_to_string(&manifest).with_context(|| format!("reading {manifest}"))?;
    let v: serde_json::Value = serde_json::from_str(&text).context("parsing the tool manifest")?;
    Ok(v["tools"]["slang"]["path"]
        .as_str()
        .context("the tool manifest has no slang path")?
        .to_owned())
}

/// The driver flags of the page `slang-settings`, for the case `top`.
pub(crate) fn driver_args(top: &str, files: &[String]) -> Vec<String> {
    let mut args: Vec<String> = [
        "--std",
        SLANG_SETTINGS.language_version,
        "--ignore-unknown-modules",
        "--allow-toplevel-iface-ports",
        "--disable-analysis",
        "-D",
        SLANG_SETTINGS.synthesis_macro,
        "--timescale",
        SLANG_SETTINGS.default_timescale,
    ]
    .map(String::from)
    .to_vec();
    for f in SLANG_SETTINGS.translate_off_formats {
        args.push("--translate-off-format".to_owned());
        args.push((*f).to_owned());
    }
    args.extend(["--top", top].map(String::from));
    args.extend(
        [
            "--ast-json",
            "ast.json",
            "--ast-json-source-info",
            "--ast-json-detailed-types",
        ]
        .map(String::from),
    );
    args.extend(files.iter().cloned());
    args
}

/// The cases the control runs: no header and the default options, which the driver can read
/// from files with the flags above.
pub(crate) fn controlled(case: &Case) -> bool {
    case.headers.is_empty() && case.options == SlangOptions::default()
}

/// Runs the plain driver on `case` and compares its JSON, renumbered, with the worker's.
/// Returns the number of cases compared and the failures.
pub(super) fn driver_control(worker: &Worker, cases: &[Case]) -> Result<(usize, Vec<String>)> {
    let driver = driver_path()?;
    let mut failures = Vec::new();
    let mut compared = 0;
    let mut skipped = Vec::new();
    for case in cases.iter().filter(|c| controlled(c)) {
        let dir = tempfile::tempdir()?;
        let mut files = Vec::new();
        for (path, text) in &case.sources {
            if let Some(parent) = Path::new(path).parent() {
                std::fs::create_dir_all(dir.path().join(parent))?;
            }
            std::fs::write(dir.path().join(path), text)?;
            files.push(path.clone());
        }
        // The driver exits non-zero for a design with errors and still writes the JSON.
        Command::new(&driver)
            .args(driver_args(&case.name, &files))
            .current_dir(dir.path())
            .env_clear()
            .env("LC_ALL", "C")
            .output()
            .with_context(|| format!("starting {driver}"))?;
        // A design the driver cannot read at all (a file it cannot open) has no JSON.
        let Ok(text) = std::fs::read_to_string(dir.path().join("ast.json")) else {
            skipped.push(case.name.clone());
            continue;
        };
        let ours = worker.ast_json(&case_bundle(case, false))?;
        // The worker writes a type once and refers to it by `addr` afterwards, and leaves out
        // the end file of a range that stays in its file; the driver writes both in full. Both
        // texts are read by the reader of `sc-equiv-rtl`, which interns a node by its address,
        // and compared as canonical dumps (the same as `cargo xtask equiv control`).
        compared += 1;
        match (
            record::dump(text.as_bytes()),
            record::dump(&without_additions(&ours.json)),
        ) {
            (Ok(want), Ok(got)) => {
                if let Some((line, d, w)) = record::first_difference_line(&want, &got) {
                    failures.push(format!(
                        "{}: the dumps differ at line {line}: driver `{d}`, worker `{w}`",
                        case.name
                    ));
                }
            }
            (want, got) => {
                for (who, r) in [("driver", want), ("worker", got)] {
                    if let Err(e) = r {
                        failures.push(format!("{}: {who}: {e}", case.name));
                    }
                }
            }
        }
    }
    if compared == 0 {
        bail!("the driver control found no case to compare");
    }
    // The driver reads the files from disk; a case that reads the file system is not compared.
    if skipped.len() > 3 {
        failures.push(format!("the driver wrote no JSON for {skipped:?}"));
    }
    Ok((compared, failures))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "{\n\"design\": {\n\"name\": \"$root\"\n},\n\"definitions\": [\n]\n}\n";

    #[test]
    fn without_additions_removes_exactly_the_two_members() {
        let json = "{\n\"kind\": \"Conversion\",\n\"conversionKind\": \"Explicit\",\n\"operand\": 1\n}\n{\n\"kind\": \"PredefinedIntegerType\",\n\"addr\": 3,\n\"isSigned\": true\n}\n{\n\"kind\": \"ScalarType\",\n\"addr\": 4,\n\"isSigned\": false\n}\n{\n\"kind\": \"PackedArrayType\",\n\"addr\": 5,\n\"isSigned\": true,\n\"range\": \"[1:0]\"\n}\n";
        let want = "{\n\"kind\": \"Conversion\",\n\"operand\": 1\n}\n{\n\"kind\": \"PredefinedIntegerType\",\n\"addr\": 3\n}\n{\n\"kind\": \"ScalarType\",\n\"addr\": 4,\n\"isSigned\": false\n}\n{\n\"kind\": \"PackedArrayType\",\n\"addr\": 5,\n\"range\": \"[1:0]\"\n}\n";
        assert_eq!(
            String::from_utf8(without_additions(json.as_bytes())).unwrap(),
            want
        );
    }

    #[test]
    fn shape_accepts_the_envelope_of_slang() {
        assert_eq!(shape(GOOD.as_bytes()), Ok(()));
    }

    #[test]
    fn shape_refuses_each_deviation() {
        let cases = [
            (
                "{\"format\":\"sc-slang-exchange\",\"version\":1}",
                "does not start",
            ),
            (&GOOD.replace("\"design\"", "\"other\""), "does not start"),
            (&GOOD.replace("\n}\n", "\n \n"), "closing brace"),
            (&GOOD.replace("\"definitions\"", "\"defs\""), "exactly one"),
            (
                &GOOD.replace("]\n}", "],\n\"definitions\": [\n]\n}"),
                "exactly one",
            ),
            (
                &GOOD.replace("$root", "sc-slang-exchange"),
                "\"sc-slang-exchange\"",
            ),
        ];
        for (text, why) in cases {
            let e = shape(text.as_bytes()).unwrap_err();
            assert!(e.contains(why) || why.starts_with('"'), "{text}: {e}");
            assert!(shape(text.as_bytes()).is_err(), "{text}");
        }
        assert!(shape(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn renumber_replaces_addresses_in_first_appearance_order() {
        // A link before the object it names, a link to an object that has no `addr`.
        let text = "{\n  \"a\": {\n    \"symbol\": \"9000000000001 t\",\n    \"addr\": 9000000000002,\n    \"type\": \"9000000000001 x\",\n    \"member\": \"9000000000003 y\"\n  },\n  \"addr\": 9000000000001,\n  \"line\": 12\n}";
        assert_eq!(
            renumber(text),
            "{\n  \"a\": {\n    \"symbol\": \"1 t\",\n    \"addr\": 2,\n    \"type\": \"1 x\",\n    \"member\": \"3 y\"\n  },\n  \"addr\": 1,\n  \"line\": 12\n}"
        );
    }

    #[test]
    fn renumber_leaves_the_design_alone() {
        // Strings and numbers of the design that look like links or addresses, in members that
        // are not address members, and in an array; a number in `addr` form under another name.
        let text = "{\"name\": \"12345678901 foo\", \"constant\": \"\\\"12345678901 foo\\\"\", \"value\": 12345678901234, \"w\": \"64'd12345678901234\", \"items\": [\"12345678901 bar\", 12345678901], \"symbol\": \"name 12345678901 x\", \"address\": 12345678901, \"type\": \"12345678901234\"}";
        assert_eq!(renumber(text), text);
        // The same text under address members changes, and only there.
        let linked = text.replace("\"name\"", "\"symbol\"");
        assert!(renumber(&linked).starts_with("{\"symbol\": \"1 foo\""));
        let addr = "{\"addr\": 12345678901, \"x\": {\"addr\": 7}}";
        assert_eq!(renumber(addr), "{\"addr\": 1, \"x\": {\"addr\": 2}}");
    }

    #[test]
    fn renumber_reads_strings_with_escapes_and_non_ascii() {
        let text =
            "{\"n\": \"a\\\"b 5 \\\\\", \"symbol\": \"123 \u{e9}\\\" 456 z\", \"addr\": 123}";
        assert_eq!(
            renumber(text),
            "{\"n\": \"a\\\"b 5 \\\\\", \"symbol\": \"1 \u{e9}\\\" 456 z\", \"addr\": 1}"
        );
    }

    #[test]
    fn renumber_makes_two_runs_equal() {
        let run = |a: u64, b: u64| {
            format!(
                "{{\"addr\": {a}, \"symbol\": \"{b} t\", \"x\": {{\"addr\": {b}}}, \"type\": \"{a} u\"}}"
            )
        };
        assert_eq!(
            renumber(&run(140_000_000_001, 140_000_000_099)),
            renumber(&run(55_000_000_100, 55_000_000_200))
        );
        assert_eq!(
            renumber(&run(5, 6)),
            "{\"addr\": 1, \"symbol\": \"2 t\", \"x\": {\"addr\": 2}, \"type\": \"1 u\"}"
        );
    }

    #[test]
    fn renumber_is_the_identity_on_its_own_output() {
        let text = "{\"addr\": 9000000000009, \"symbol\": \"9000000000008 s\", \"type\": \"9000000000009 t\"}";
        let once = renumber(text);
        assert_eq!(
            once,
            "{\"addr\": 1, \"symbol\": \"2 s\", \"type\": \"1 t\"}"
        );
        assert_eq!(renumber(&once), once);
    }

    #[test]
    fn link_prefixes_reads_the_digits_before_a_tail() {
        let text = "\"type\": \"12 byte_t\", \"x\": \"byte_t\", \"symbol\": \"7 byte_t\"";
        assert_eq!(link_prefixes(text, " byte_t\""), vec!["12", "7"]);
    }

    #[test]
    fn link_members_are_read_from_the_serializer_sources() {
        let text = r#"
            serializer.writeLink("symbol", symbol);
            serializer.write("type", getType());
            serializer.write("elementType", elementType);
            serializer.write("category", toString(typeRestriction));
            serializer.write("kind", "TypeName"sv);
            serializer.write("expr", *expr);
            write("returnType", getReturnType()); writeLink("target", *t);
        "#;
        let got: Vec<String> = link_members_in(&[text.to_owned()]).into_iter().collect();
        assert_eq!(
            got,
            ["elementType", "returnType", "symbol", "target", "type"]
        );
    }

    #[test]
    fn the_list_of_the_worker_is_the_list_of_the_checker() {
        let cpp =
            std::fs::read_to_string(crate::workspace_root().join("workers/slang/src/astjson.cpp"))
                .unwrap();
        let known: BTreeSet<String> = LINK_MEMBERS.iter().map(|m| (*m).to_owned()).collect();
        assert_eq!(worker_link_members(&cpp), known);
        assert_eq!(known.len(), LINK_MEMBERS.len());
        // A name dropped from the worker's table is seen.
        let dropped = cpp.replace("\"netType\",", "");
        assert_ne!(worker_link_members(&dropped), known);
    }

    #[test]
    fn inner_lines_reads_the_definitions_in_order() {
        let json = "{\n\"design\": {\n    \"name\": \"inner\",\n    \"source_line\": 99\n  },\n\"definitions\": [\n    {\n      \"name\": \"inner\",\n      \"kind\": \"Definition\",\n      \"source_line\": 7,\n      \"x\": 1\n    },\n    {\n      \"name\": \"m\",\n      \"source_line\": 1\n    },\n    {\n      \"name\": \"inner\",\n      \"source_line\": 3\n    }\n  ]\n}\n";
        assert_eq!(inner_lines(json), vec![7, 3]);
    }

    #[test]
    fn edit_replaces_one_member_and_needs_it() {
        let b = probe_bundle("module m; endmodule\n");
        assert!(edit(&b, "\"analysis\":false", "\"analysis\":true").contains("\"analysis\":true"));
        let none = with_formats(&b, &[]);
        assert!(none.contains("\"translate_off_formats\":[]"));
        assert!(std::panic::catch_unwind(|| edit(&b, "no such member", "x")).is_err());
    }
}
