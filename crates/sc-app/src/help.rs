//! The help text of commands and knobs, from the registry.
//!
//! One renderer builds a page (sections of paragraphs, option items and code blocks)
//! from a command or a knob, and two writers print it: plain text for the terminal (`siliconcraft help`,
//! `siliconcraft <command> --help`, `help` in an interactive `siliconcraft run`) and Markdown for the generated reference
//! pages. Nothing here is typed twice: the summary, description, examples, related commands and
//! diagnostic codes come from [`CommandMeta`], the options from the params schema, the knobs
//! from the knob registry and the output of an example from `help/examples.json`, which
//! `cargo xtask help-examples --bless` writes by running the examples.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::OnceLock;

use serde_json::Value;

use craft_api::command::{CommandKind, CommandMeta, ExampleKind, Stability};
use craft_api::knob::{KnobClass, KnobDef, KnobType, KnobValue};

use crate::registry::Registry;

/// The recorded outputs of the examples, `"<command id>#<n>"` to text (n counts from 1).
const RECORDED: &str = include_str!("../help/examples.json");

/// The key of example `n` (from 0) of command `id` in `help/examples.json`.
#[must_use]
pub fn example_key(id: &str, n: usize) -> String {
    format!("{id}#{}", n + 1)
}

/// The recorded outputs of all examples.
#[must_use]
pub fn recorded() -> &'static BTreeMap<String, String> {
    static MAP: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| serde_json::from_str(RECORDED).unwrap_or_default())
}

/// How to write a page.
#[derive(Clone, Copy)]
pub enum Format {
    /// Plain text wrapped at `width` columns. `bold` writes section titles in bold with ANSI
    /// escapes; it is for a terminal only.
    Text {
        /// The line width, at least 40.
        width: usize,
        /// Whether to use ANSI bold for titles.
        bold: bool,
        /// Whether to colour the names of options, knobs and commands (ANSI cyan). It is for
        /// a terminal only.
        color: bool,
    },
    /// Markdown for the reference pages. `link` gives the URL of the page of a command id.
    Markdown {
        /// The URL of the reference page of command `id`.
        link: fn(&str) -> String,
    },
}

/// A block of a section.
enum Block {
    /// A paragraph, wrapped by the writer.
    Para(String),
    /// A list of labelled items.
    Items(Vec<Item>),
    /// Text kept as it is.
    Code(String),
    /// A line that is a command id with a link in Markdown.
    Commands(Vec<String>),
}

/// A labelled item: an option, a knob, a code.
struct Item {
    label: String,
    /// Paragraphs under the label.
    lines: Vec<String>,
}

struct Section {
    title: &'static str,
    blocks: Vec<Block>,
}

/// A help page: sections.
struct Page {
    sections: Vec<Section>,
}

/// Whether items are short enough to be one line each, label and text side by side.
fn compact(items: &[Item]) -> bool {
    items
        .iter()
        .all(|it| it.lines.len() == 1 && it.label.chars().count() <= 14)
}

/// The text without Markdown code marks, for the terminal.
fn plain(text: &str) -> String {
    text.replace('`', "")
}

/// `s` in bold, for a terminal.
#[must_use]
pub fn bold(s: &str) -> String {
    format!("\x1b[1m{s}\x1b[0m")
}

/// `s` in the colour of names (cyan), for a terminal.
#[must_use]
pub fn name(s: &str) -> String {
    format!("\x1b[36m{s}\x1b[0m")
}

/// `s` dimmed, for a terminal.
#[must_use]
pub fn dim(s: &str) -> String {
    format!("\x1b[2m{s}\x1b[0m")
}

/// The columns `s` takes on the screen: escape sequences take none.
fn visible(s: &str) -> usize {
    let mut n = 0;
    let mut in_escape = false;
    for c in s.chars() {
        match (in_escape, c) {
            (false, '\x1b') => in_escape = true,
            (true, 'm') => in_escape = false,
            (true, _) => {}
            (false, _) => n += 1,
        }
    }
    n
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// Wraps `text` to `width` columns after an indent of `indent` spaces; `first` is the prefix
/// of the first line instead of the indent. Escape sequences in `first` take no column.
#[must_use]
pub fn wrap(text: &str, width: usize, indent: usize, first: Option<&str>) -> String {
    let mut out = String::new();
    let pad = " ".repeat(indent);
    let mut line = first.map_or_else(|| pad.clone(), str::to_owned);
    let mut empty = true;
    for w in words(text) {
        let len = visible(&line);
        if !empty && len + 1 + w.chars().count() > width {
            out.push_str(&line);
            out.push('\n');
            line.clone_from(&pad);
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(w);
        empty = false;
    }
    out.push_str(&line);
    out.push('\n');
    out
}

impl Page {
    fn text(&self, width: usize, bold: bool, color: bool) -> String {
        let width = width.max(40);
        let mut out = String::new();
        for (i, s) in self.sections.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let title = s.title.to_uppercase();
            if bold {
                let _ = writeln!(out, "{}", self::bold(&title));
            } else {
                let _ = writeln!(out, "{title}");
            }
            let paint = |s: &str| if color { name(s) } else { s.to_owned() };
            for (j, b) in s.blocks.iter().enumerate() {
                if j > 0 {
                    out.push('\n');
                }
                match b {
                    Block::Para(p) => out.push_str(&wrap(&plain(p), width, 4, None)),
                    Block::Items(items) if compact(items) => {
                        let w = items
                            .iter()
                            .map(|it| it.label.chars().count())
                            .max()
                            .unwrap_or(0);
                        for it in items {
                            let gap = " ".repeat(w - it.label.chars().count());
                            let first = format!("    {}{gap}  ", paint(&it.label));
                            out.push_str(&wrap(
                                &plain(&it.lines[0]),
                                width,
                                4 + w + 2,
                                Some(&first),
                            ));
                        }
                    }
                    Block::Items(items) => {
                        for (k, it) in items.iter().enumerate() {
                            if k > 0 {
                                out.push('\n');
                            }
                            let _ = writeln!(out, "    {}", paint(&it.label));
                            for l in &it.lines {
                                out.push_str(&wrap(&plain(l), width, 8, None));
                            }
                        }
                    }
                    Block::Code(c) => {
                        for l in c.lines() {
                            if l.is_empty() {
                                out.push('\n');
                            } else {
                                let _ = writeln!(out, "        {l}");
                            }
                        }
                    }
                    Block::Commands(ids) => {
                        for id in ids {
                            let _ = writeln!(out, "    {}", paint(id));
                        }
                    }
                }
            }
        }
        out
    }

    fn markdown(&self, link: fn(&str) -> String) -> String {
        let mut out = String::new();
        // The page has the name as its title, so the section is left out.
        for (i, s) in self
            .sections
            .iter()
            .filter(|s| s.title != "Name")
            .enumerate()
        {
            if i > 0 {
                out.push('\n');
            }
            let _ = writeln!(out, "## {}\n", s.title);
            for (j, b) in s.blocks.iter().enumerate() {
                if j > 0 {
                    out.push('\n');
                }
                match b {
                    Block::Para(p) => {
                        let _ = writeln!(out, "{p}");
                    }
                    Block::Items(items) if compact(items) => {
                        for it in items {
                            let _ = writeln!(out, "- `{}`: {}", it.label, it.lines[0]);
                        }
                    }
                    Block::Items(items) => {
                        for it in items {
                            let _ = writeln!(out, "- `{}`", it.label);
                            for l in &it.lines {
                                let _ = write!(out, "\n  {l}\n");
                            }
                        }
                    }
                    Block::Code(c) => {
                        let _ = writeln!(out, "```text\n{}\n```", c.trim_end());
                    }
                    Block::Commands(ids) => {
                        for id in ids {
                            let _ = writeln!(out, "- [`{id}`]({})", link(id));
                        }
                    }
                }
            }
        }
        out
    }
}

fn render(page: &Page, fmt: Format) -> String {
    match fmt {
        Format::Text { width, bold, color } => page.text(width, bold, color),
        Format::Markdown { link } => page.markdown(link),
    }
}

/// What the schema says about one parameter.
struct ParamInfo {
    name: String,
    required: bool,
    /// The value in a synopsis, such as `<all|illegal>` or `<COUNT>`.
    value: String,
    /// The type with range, such as `integer, 0 to 9`.
    ty: String,
    default: Option<String>,
    description: String,
    /// The choices with their descriptions, for a closed set of strings.
    choices: Vec<(String, String)>,
}

fn resolve<'a>(root: &'a Value, s: &'a Value) -> &'a Value {
    let mut cur = s;
    for _ in 0..8 {
        match cur["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .and_then(|p| root.pointer(p))
        {
            Some(t) => cur = t,
            None => break,
        }
    }
    cur
}

/// Drops `null` from a union of two, so an optional `T` reads as `T`.
fn non_null<'a>(root: &'a Value, s: &'a Value) -> &'a Value {
    let s = resolve(root, s);
    for key in ["anyOf", "oneOf"] {
        if let Some(b) = s[key].as_array() {
            let rest: Vec<&Value> = b.iter().filter(|x| x["type"] != "null").collect();
            if rest.len() == 1 && b.len() == 2 {
                return non_null(root, rest[0]);
            }
        }
    }
    s
}

fn choices_of(s: &Value) -> Vec<(String, String)> {
    if let Some(values) = s["enum"].as_array() {
        return values
            .iter()
            .filter_map(|v| v.as_str().map(|n| (n.to_owned(), String::new())))
            .collect();
    }
    if let Some(branches) = s["oneOf"].as_array() {
        let found: Option<Vec<(String, String)>> = branches
            .iter()
            .map(|b| {
                b["const"].as_str().map(|n| {
                    (
                        n.to_owned(),
                        b["description"].as_str().unwrap_or_default().to_owned(),
                    )
                })
            })
            .collect();
        return found.unwrap_or_default();
    }
    Vec::new()
}

fn number_text(v: &Value) -> String {
    v.to_string()
}

fn range_text(s: &Value) -> String {
    match (s["minimum"].as_f64(), s["maximum"].as_f64()) {
        (Some(_), Some(_)) => format!(
            ", {} to {}",
            number_text(&s["minimum"]),
            number_text(&s["maximum"])
        ),
        (Some(_), None) => format!(", at least {}", number_text(&s["minimum"])),
        (None, Some(_)) => format!(", at most {}", number_text(&s["maximum"])),
        (None, None) => String::new(),
    }
}

/// The type text and the choices of a schema.
fn type_of(root: &Value, s: &Value) -> (String, Vec<(String, String)>) {
    let s = non_null(root, s);
    let choices = choices_of(s);
    if !choices.is_empty() {
        let names: Vec<&str> = choices.iter().map(|(n, _)| n.as_str()).collect();
        return (format!("one of {}", names.join(", ")), choices);
    }
    let t = match s["type"].as_str() {
        Some("boolean") => "bool".to_owned(),
        Some("integer") => format!("integer{}", range_text(s)),
        Some("number") => format!("number{}", range_text(s)),
        Some("string") => "string".to_owned(),
        Some("array") => {
            let (inner, _) = type_of(root, &s["items"]);
            format!("list of {inner}")
        }
        Some("object") => "object, given as JSON".to_owned(),
        _ => "JSON value".to_owned(),
    };
    (t, Vec::new())
}

fn params_of(schema: &Value) -> Vec<ParamInfo> {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = schema["properties"].as_object() else {
        return Vec::new();
    };
    props
        .iter()
        .map(|(name, prop)| {
            let (ty, choices) = type_of(schema, prop);
            let s = non_null(schema, prop);
            let upper = name.to_uppercase();
            let bool_flag = s["type"] == "boolean";
            let value = if !choices.is_empty() {
                let names: Vec<&str> = choices.iter().map(|(n, _)| n.as_str()).collect();
                format!("<{}>", names.join("|"))
            } else if bool_flag {
                "[true|false]".to_owned()
            } else if s["type"] == "array" {
                let inner = non_null(schema, &s["items"]);
                if inner["type"] == "object" || inner["type"].is_null() {
                    "<JSON>".to_owned()
                } else {
                    format!("<{upper}>...")
                }
            } else if s["type"] == "object" || s["type"].is_null() {
                "<JSON>".to_owned()
            } else {
                format!("<{upper}>")
            };
            let default = prop
                .get("default")
                .or_else(|| s.get("default"))
                .map(Value::to_string);
            ParamInfo {
                name: name.clone(),
                required: required.contains(&name.as_str()),
                value,
                ty,
                default,
                description: prop["description"]
                    .as_str()
                    .or_else(|| s["description"].as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                choices,
            }
        })
        .collect()
}

fn flag(name: &str) -> String {
    format!("--{}", name.replace('_', "-"))
}

fn knob_type_text(ty: &KnobType) -> String {
    match ty {
        KnobType::Bool => "bool".to_owned(),
        KnobType::Int { .. } => format!("integer, {}", ty.range_text().unwrap_or_default()),
        KnobType::Float { .. } => format!("float, {}", ty.range_text().unwrap_or_default()),
        KnobType::Choice { values } => format!("one of {}", values.join(", ")),
        KnobType::Map { values } => format!("table to one of {}", values.join(", ")),
        KnobType::List => "list of strings".to_owned(),
    }
}

fn knob_value_text(v: &KnobValue) -> String {
    match v {
        KnobValue::Str(s) => format!("\"{s}\""),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn serial<T: serde::Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(Value::String(s)) => s,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn knob_class_text(c: KnobClass) -> &'static str {
    match c {
        KnobClass::Semantic => "semantic: it can change results and is part of the step hash",
        KnobClass::NonSemantic => "non-semantic: it cannot change results and is not hashed",
        KnobClass::OptOut => "opt-out: it lets one kernel give up determinism",
    }
}

use craft_api::knob::in_namespace;

fn knob_item(k: &KnobDef) -> Item {
    let mut lines = vec![k.doc.trim().to_owned()];
    lines.push(format!(
        "Type: {}. Default: {}. Stability: {}. Provenance: {}.",
        knob_type_text(&k.ty),
        knob_value_text(&k.default),
        serial(&k.stability),
        k.provenance
    ));
    Item {
        label: k.name.clone(),
        lines,
    }
}

fn paragraphs(text: &str) -> Vec<Block> {
    text.split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| Block::Para(p.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect()
}

fn synopsis(meta: &CommandMeta, params: &[ParamInfo]) -> String {
    let mut s = format!("siliconcraft {}", meta.id.replace('.', " "));
    for p in params {
        let opt = format!("{} {}", flag(&p.name), p.value);
        if p.required {
            let _ = write!(s, " {opt}");
        } else {
            let _ = write!(s, " [{opt}]");
        }
    }
    s
}

/// The page of command `id`.
#[allow(clippy::too_many_lines, reason = "one block per section of the page")]
fn command_page(reg: &Registry, id: &str) -> Option<Page> {
    let cmd = reg.command(id)?;
    let meta = cmd.meta();
    let schema = cmd.params_schema();
    let params = params_of(&schema);
    let mut sections = Vec::new();
    sections.push(Section {
        title: "Name",
        blocks: vec![Block::Para(format!("{id} - {}", meta.summary))],
    });
    let mut syn = synopsis(&meta, &params);
    let _ = write!(
        syn,
        "\n\nflow step: [[step]]\n           path = \"<name>\"\n           command = \"{id}\""
    );
    if !params.is_empty() {
        let _ = write!(syn, "\n           params = {{ ... }}");
    }
    sections.push(Section {
        title: "Synopsis",
        blocks: vec![Block::Code(syn)],
    });
    sections.push(Section {
        title: "Description",
        blocks: paragraphs(meta.description),
    });
    let yes = |b: bool| if b { "yes" } else { "no" };
    sections.push(Section {
        title: "Properties",
        blocks: vec![Block::Items(vec![
            Item {
                label: "kind".to_owned(),
                lines: vec![match meta.kind {
                    CommandKind::Query => {
                        "query: it reads the design and changes nothing".to_owned()
                    }
                    CommandKind::Mutation => "mutation: it changes the design".to_owned(),
                }],
            },
            Item {
                label: "undoable".to_owned(),
                lines: vec![yes(meta.undoable).to_owned()],
            },
            Item {
                label: "cancellable".to_owned(),
                lines: vec![yes(meta.cancellable).to_owned()],
            },
            Item {
                label: "stability".to_owned(),
                lines: vec![match meta.stability {
                    Stability::Stable => "stable".to_owned(),
                    Stability::Experimental => {
                        "experimental: it may change without notice".to_owned()
                    }
                }],
            },
        ])],
    });
    if !params.is_empty() {
        let items = params
            .iter()
            .map(|p| {
                let mut lines = vec![p.description.clone()];
                let mut facts = vec![format!("Type: {}", p.ty)];
                facts.push(if p.required {
                    "required".to_owned()
                } else {
                    "optional".to_owned()
                });
                if let Some(d) = &p.default {
                    facts.push(format!("default {d}"));
                }
                if meta.inputs.contains(&p.name.as_str()) {
                    facts.push("a file the command reads".to_owned());
                }
                if meta.outputs.contains(&p.name.as_str()) {
                    facts.push("a file the command writes".to_owned());
                }
                lines.push(format!("{}.", facts.join("; ")));
                for (n, d) in &p.choices {
                    if !d.is_empty() {
                        lines.push(format!("`{n}`: {}", d.trim()));
                    }
                }
                Item {
                    label: format!("{} {}", flag(&p.name), p.value),
                    lines,
                }
            })
            .collect();
        sections.push(Section {
            title: "Options",
            blocks: vec![Block::Items(items)],
        });
    }
    let mut knobs: Vec<&KnobDef> = reg
        .knobs()
        .filter(|k| meta.knobs.iter().any(|ns| in_namespace(&k.name, ns)))
        .collect();
    knobs.sort_by(|a, b| a.name.cmp(&b.name));
    if !knobs.is_empty() {
        sections.push(Section {
            title: "Knobs",
            blocks: vec![
                Block::Para(
                    "Set a knob with `--set NAME=VALUE`, in the `[knobs]` table of a flow or in the `knobs` of a step. The command reads:"
                        .to_owned(),
                ),
                Block::Items(knobs.into_iter().map(knob_item).collect()),
            ],
        });
    }
    let names = |fs: &[craft_api::fact::Fact]| {
        if fs.is_empty() {
            "none".to_owned()
        } else {
            fs.iter().map(|f| f.name()).collect::<Vec<_>>().join(", ")
        }
    };
    sections.push(Section {
        title: "Facts",
        blocks: vec![Block::Items(vec![
            Item {
                label: "requires".to_owned(),
                lines: vec![names(meta.requires)],
            },
            Item {
                label: "provides".to_owned(),
                lines: vec![names(meta.provides)],
            },
            Item {
                label: "invalidates".to_owned(),
                lines: vec![names(meta.invalidates)],
            },
        ])],
    });
    let mut files = Vec::new();
    if !meta.inputs.is_empty() {
        files.push(Item {
            label: "inputs".to_owned(),
            lines: vec![meta.inputs.join(", ")],
        });
    }
    if !meta.outputs.is_empty() {
        files.push(Item {
            label: "outputs".to_owned(),
            lines: vec![meta.outputs.join(", ")],
        });
    }
    if !files.is_empty() {
        sections.push(Section {
            title: "Files",
            blocks: vec![
                Block::Para(
                    "These parameters are file paths. The step hash covers the content of the inputs."
                        .to_owned(),
                ),
                Block::Items(files),
            ],
        });
    }
    if !meta.diagnostics.is_empty() {
        let items = meta
            .diagnostics
            .iter()
            .filter_map(|c| reg.code(c))
            .map(|info| Item {
                label: info.code.as_str().to_owned(),
                lines: vec![format!("{} ({})", info.summary, serial(&info.severity()))],
            })
            .collect();
        sections.push(Section {
            title: "Diagnostics",
            blocks: vec![
                Block::Para("`siliconcraft explain CODE` gives the details of a code.".to_owned()),
                Block::Items(items),
            ],
        });
    }
    let mut blocks = Vec::new();
    for (n, e) in meta.examples.iter().enumerate() {
        blocks.push(Block::Para(format!("{}.", e.title.trim_end_matches('.'))));
        let body = match e.kind {
            ExampleKind::Command(args) => format!("siliconcraft {args}"),
            ExampleKind::Script(tcl) => script_text(tcl, e.set),
        };
        blocks.push(Block::Code(body));
        if let Some(out) = recorded().get(&example_key(id, n)) {
            if out.trim().is_empty() {
                blocks.push(Block::Para("It prints nothing.".to_owned()));
            } else {
                blocks.push(Block::Para("Output:".to_owned()));
                blocks.push(Block::Code(out.trim_end().to_owned()));
            }
        }
    }
    blocks.push(Block::Para(
        "The examples use the test data of the repository. `out/help/hd.sclib` is the sky130 library built by `lib.build`, and `$HD` is the directory of the sky130 files."
            .to_owned(),
    ));
    sections.push(Section {
        title: "Examples",
        blocks,
    });
    if let Some(host) = crate::pipeline::hosted(id) {
        let mut blocks = vec![Block::Para(format!(
            "The command runs the passes below in this order, written `{}`. A step names its own list in the `pipeline` key, with options for the passes; `siliconcraft help pass <name>` shows a pass.",
            crate::pipeline::default_text(id, &serde_json::Value::Null).unwrap_or_default()
        ))];
        blocks.push(Block::Items(
            host.iter()
                .map(|m| Item {
                    label: m.name.to_owned(),
                    lines: vec![m.summary.to_owned()],
                })
                .collect(),
        ));
        let at = sections
            .iter()
            .position(|x| x.title == "Examples")
            .unwrap_or(sections.len());
        sections.insert(
            at,
            Section {
                title: "Pipeline",
                blocks,
            },
        );
    }
    if !meta.see_also.is_empty() {
        sections.push(Section {
            title: "See also",
            blocks: vec![Block::Commands(
                meta.see_also.iter().map(|s| (*s).to_owned()).collect(),
            )],
        });
    }
    Some(Page { sections })
}

fn fact_names(facts: &[craft_api::fact::Fact]) -> String {
    if facts.is_empty() {
        "none".to_owned()
    } else {
        facts
            .iter()
            .map(|f| f.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn check_text(c: craft_pass::CheckKind) -> String {
    use craft_pass::{CheckKind, InPassRule, OutputBy};
    match c {
        CheckKind::Output {
            by: OutputBy::Simulate { patterns },
        } => format!(
            "output check by simulation on the patterns of `{patterns}`: a difference rejects the result"
        ),
        CheckKind::Output {
            by: OutputBy::Prove { conflicts },
        } => format!(
            "output check by a proof within `{conflicts}` conflicts: a difference rejects the result, an open output is a warning"
        ),
        CheckKind::Claims { in_pass, conflicts } => format!(
            "claim proof within `{conflicts}` conflicts: the pass {}, and the check fails on an open or refuted claim",
            match in_pass {
                InPassRule::DropUndecided =>
                    "drops a claim it cannot decide, with what rests on it",
                InPassRule::FailUndecided => "fails on a claim it cannot decide",
            }
        ),
        CheckKind::Structural => "structural check: the structure of the result is compared with the input by rule, and a difference rejects the result".to_owned(),
        CheckKind::Exempt { reason } => format!("no check: {reason}"),
    }
}

/// The blocks of the section "Run by": the commands, then the stage or phase of each command that
/// has one.
fn run_by_blocks(commands: &[&str], hosts: &[crate::passes::Host]) -> Vec<Block> {
    let mut blocks = vec![Block::Commands(
        commands.iter().map(|h| (*h).to_owned()).collect(),
    )];
    for h in hosts.iter().filter(|h| !h.detail.is_empty()) {
        blocks.push(Block::Para(h.text()));
    }
    blocks
}

/// The page of pass `name`.
#[allow(clippy::too_many_lines, reason = "one block per section of the page")]
fn pass_page(reg: &Registry, name: &str) -> Option<Page> {
    use craft_pass::Units;
    let row = crate::passes::all_passes()
        .into_iter()
        .find(|r| r.meta.name == name)?;
    let meta = row.meta;
    let mut hosts: Vec<&str> = Vec::new();
    for h in &row.hosts {
        if !hosts.contains(&h.command) {
            hosts.push(h.command);
        }
    }
    let mut sections = vec![
        Section {
            title: "Name",
            blocks: vec![Block::Para(format!("{name} - {}", meta.summary))],
        },
        Section {
            title: "Synopsis",
            blocks: vec![Block::Code(format!(
                "pipeline = \"{}({name})\"",
                meta.ir.anchor()
            ))],
        },
    ];
    let mut props = vec![
        Item {
            label: "IR".to_owned(),
            lines: vec![meta.ir.anchor().to_owned()],
        },
        Item {
            label: "units".to_owned(),
            lines: vec![match meta.units {
                Units::Whole => "the whole subject: the pass cannot run in a nest".to_owned(),
                Units::PerUnit => "per unit: the pass can run in a nest".to_owned(),
            }],
        },
        Item {
            label: "check".to_owned(),
            lines: vec![check_text(meta.check)],
        },
    ];
    if let Some(g) = meta.gate {
        props.push(Item {
            label: "enabled by".to_owned(),
            lines: vec![format!(
                "knob `{g}`: a pipeline names the pass if and only if the knob is on"
            )],
        });
    }
    if !meta.after.is_empty() {
        props.push(Item {
            label: "after".to_owned(),
            lines: vec![format!(
                "it consumes the result of {}; when a pipeline names them, they come first",
                meta.after.join(", ")
            )],
        });
    }
    sections.push(Section {
        title: "Properties",
        blocks: vec![Block::Items(props)],
    });
    let options: Vec<Item> = meta
        .options
        .iter()
        .map(|(o, k)| Item {
            label: (*o).to_owned(),
            lines: vec![format!(
                "sets knob `{k}`{}",
                reg.knob(k).map_or(String::new(), |d| format!(
                    ": {} Default: {}.",
                    d.doc.trim(),
                    knob_value_text(&d.default)
                ))
            )],
        })
        .collect();
    sections.push(Section {
        title: "Options",
        blocks: if options.is_empty() {
            vec![Block::Para("The pass has no options.".to_owned())]
        } else {
            vec![
                Block::Para(
                    "An option is written in braces after the pass, as in `name{option=value}`. It sets the knob for this pass only, and it wins over the step and flow values. A `--set` of the same knob is an error."
                        .to_owned(),
                ),
                Block::Items(options),
            ]
        },
    });
    sections.push(Section {
        title: "Facts",
        blocks: vec![Block::Items(vec![
            Item {
                label: "requires".to_owned(),
                lines: vec![fact_names(meta.facts.requires)],
            },
            Item {
                label: "provides".to_owned(),
                lines: vec![fact_names(meta.facts.provides)],
            },
            Item {
                label: "invalidates".to_owned(),
                lines: vec![fact_names(meta.facts.invalidates)],
            },
        ])],
    });
    if !meta.codes.is_empty() {
        sections.push(Section {
            title: "Diagnostics",
            blocks: vec![
                Block::Para("`siliconcraft explain CODE` gives the details of a code.".to_owned()),
                Block::Items(
                    meta.codes
                        .iter()
                        .map(|c| Item {
                            label: (*c).to_owned(),
                            lines: vec![
                                reg.code(c)
                                    .map_or_else(String::new, |i| i.summary.to_owned()),
                            ],
                        })
                        .collect(),
                ),
            ],
        });
    }
    sections.push(Section {
        title: "Run by",
        blocks: run_by_blocks(&hosts, &row.hosts),
    });
    let mut blocks = Vec::new();
    for h in &hosts {
        let Some(cmd) = reg.command(h) else { continue };
        for (n, e) in cmd.meta().examples.iter().enumerate() {
            let ExampleKind::Script(tcl) = e.kind else {
                continue;
            };
            if !tcl.contains("-pipeline") || !tcl.contains(name) {
                continue;
            }
            blocks.push(Block::Para(format!("{}.", e.title.trim_end_matches('.'))));
            blocks.push(Block::Code(script_text(tcl, e.set)));
            if let Some(out) = recorded().get(&example_key(h, n)) {
                if out.trim().is_empty() {
                    blocks.push(Block::Para("It prints nothing.".to_owned()));
                } else {
                    blocks.push(Block::Para("Output:".to_owned()));
                    blocks.push(Block::Code(out.trim_end().to_owned()));
                }
            }
        }
    }
    if !blocks.is_empty() {
        sections.push(Section {
            title: "Examples",
            blocks,
        });
    }
    Some(Page { sections })
}

/// The text of a script example: the script, and the command line that runs it with the knobs
/// of the example (`--set`, in single quotes for the shell).
#[must_use]
pub fn script_text(tcl: &str, set: &[&str]) -> String {
    let mut line = String::from("siliconcraft run flow.tcl --print-output");
    for k in set {
        line.push_str(" --set '");
        line.push_str(k);
        line.push('\'');
    }
    format!("# flow.tcl\n{}\n\n{line}", tcl.trim())
}

/// The page of knob `name`.
fn knob_page(reg: &Registry, name: &str) -> Option<Page> {
    let k = reg.knob(name)?;
    let mut sections = vec![
        Section {
            title: "Name",
            blocks: vec![Block::Para(format!("{} - {}", k.name, k.doc.trim()))],
        },
        Section {
            title: "Properties",
            blocks: vec![Block::Items(vec![
                Item {
                    label: "type".to_owned(),
                    lines: vec![knob_type_text(&k.ty)],
                },
                Item {
                    label: "default".to_owned(),
                    lines: vec![knob_value_text(&k.default)],
                },
                Item {
                    label: "provenance".to_owned(),
                    lines: vec![k.provenance.to_string()],
                },
                Item {
                    label: "stability".to_owned(),
                    lines: vec![serial(&k.stability)],
                },
                Item {
                    label: "class".to_owned(),
                    lines: vec![knob_class_text(k.class).to_owned()],
                },
            ])],
        },
    ];
    let readers: Vec<String> = reg
        .commands()
        .map(craft_api::command::ErasedCommand::meta)
        .filter(|m| m.knobs.iter().any(|ns| in_namespace(&k.name, ns)))
        .map(|m| m.id.to_owned())
        .collect();
    if !readers.is_empty() {
        sections.push(Section {
            title: "Used by",
            blocks: vec![Block::Commands(readers)],
        });
    }
    let value = knob_value_text(&k.default);
    sections.push(Section {
        title: "Usage",
        blocks: vec![
            Block::Para("On the command line:".to_owned()),
            Block::Code(format!(
                "siliconcraft --set {}={} <command> ...",
                k.name, value
            )),
            Block::Para("In a flow file:".to_owned()),
            Block::Code(format!("[knobs]\n\"{}\" = {}", k.name, value)),
        ],
    });
    Some(Page { sections })
}

/// The help of command `id`, or `None` if there is no such command.
#[must_use]
pub fn command(reg: &Registry, id: &str, fmt: Format) -> Option<String> {
    command_page(reg, id).map(|p| render(&p, fmt))
}

/// The help of pass `name`, or `None` if there is no such pass.
#[must_use]
pub fn pass(reg: &Registry, name: &str, fmt: Format) -> Option<String> {
    pass_page(reg, name).map(|p| render(&p, fmt))
}

/// The ids of every pass that a command runs, in the order of the commands. A pass that two
/// pipelines run (or that one runs twice) is named once.
#[must_use]
pub fn pass_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for r in crate::passes::all_passes() {
        if !names.contains(&r.meta.name) {
            names.push(r.meta.name);
        }
    }
    names
}

/// The list of passes with their summaries and the command that runs each.
#[must_use]
pub fn pass_list(fmt: Format) -> String {
    let rows: Vec<(&str, &str, String)> = crate::passes::all_passes()
        .iter()
        .map(|r| {
            let mut commands: Vec<&str> = Vec::new();
            for h in &r.hosts {
                if !commands.contains(&h.command) {
                    commands.push(h.command);
                }
            }
            (r.meta.name, r.meta.summary, commands.join(", "))
        })
        .collect();
    match fmt {
        Format::Text { width, .. } => {
            let width = width.max(40);
            let pad = rows.iter().map(|r| r.0.len()).max().unwrap_or(0) + 2;
            let mut out = String::new();
            for (n, summary, command) in rows {
                let gap = " ".repeat(pad - n.len());
                let first = format!("  {n}{gap}");
                out.push_str(&wrap(
                    &format!("{summary} ({command})"),
                    width,
                    2 + pad,
                    Some(&first),
                ));
            }
            out
        }
        Format::Markdown { link } => {
            let mut out = String::new();
            for (n, summary, command) in rows {
                let links: Vec<String> = command
                    .split(", ")
                    .map(|c| format!("[`{c}`]({})", link(c)))
                    .collect();
                let _ = writeln!(out, "- `{n}`: {summary} ({})", links.join(", "));
            }
            out
        }
    }
}

/// The help of knob `name`, or `None` if there is no such knob.
#[must_use]
pub fn knob(reg: &Registry, name: &str, fmt: Format) -> Option<String> {
    knob_page(reg, name).map(|p| render(&p, fmt))
}

/// The list of commands with their summaries, grouped by the first part of the id.
#[must_use]
pub fn command_list(reg: &Registry, fmt: Format) -> String {
    let metas: Vec<CommandMeta> = reg
        .commands()
        .map(craft_api::command::ErasedCommand::meta)
        .collect();
    match fmt {
        Format::Text { width, bold, color } => {
            let width = width.max(40);
            let pad = metas.iter().map(|m| m.id.len()).max().unwrap_or(0) + 2;
            let mut out = String::new();
            let mut group = "";
            for m in &metas {
                let g = m.id.split('.').next().unwrap_or_default();
                if g != group {
                    if !group.is_empty() {
                        out.push('\n');
                    }
                    if bold {
                        let _ = writeln!(out, "{}", self::bold(&g.to_uppercase()));
                    } else {
                        let _ = writeln!(out, "{}", g.to_uppercase());
                    }
                    group = g;
                }
                let gap = " ".repeat(pad - m.id.len());
                let id = if color { name(m.id) } else { m.id.to_owned() };
                let first = format!("  {id}{gap}");
                out.push_str(&wrap(m.summary, width, 2 + pad, Some(&first)));
            }
            out
        }
        Format::Markdown { link } => {
            let mut out = String::new();
            let mut group = "";
            for m in &metas {
                let g = m.id.split('.').next().unwrap_or_default();
                if g != group {
                    if !group.is_empty() {
                        out.push('\n');
                    }
                    let _ = write!(out, "## {g}\n\n");
                    group = g;
                }
                let _ = writeln!(out, "- [`{}`]({}): {}", m.id, link(m.id), m.summary);
            }
            out
        }
    }
}

/// The list of knobs with their summaries, as plain text wrapped at `width` columns.
#[must_use]
pub fn knob_list(reg: &Registry, width: usize) -> String {
    let pad = reg.knobs().map(|k| k.name.len()).max().unwrap_or(0) + 2;
    let mut out = String::new();
    for k in reg.knobs() {
        let first = format!("  {:pad$}", k.name);
        out.push_str(&wrap(k.doc.trim(), width.max(40), 2 + pad, Some(&first)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_cmd_base::BuildId;

    fn reg() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn text(width: usize) -> Format {
        Format::Text {
            width,
            bold: false,
            color: false,
        }
    }

    #[test]
    fn wrap_breaks_at_the_width_and_indents() {
        let w = wrap("aaa bbb ccc ddd", 11, 4, None);
        assert_eq!(w, "    aaa bbb\n    ccc ddd\n");
        let w = wrap("aaa bbb", 40, 4, Some("x "));
        assert_eq!(w, "x aaa bbb\n");
    }

    #[test]
    fn passes_outside_the_synthesize_stages_are_listed_and_have_pages() {
        let r = reg();
        let names = pass_names();
        let list = pass_list(text(100));
        for (name, host) in [
            ("repair_design", "optimize (phase design_rules)"),
            ("repair_hold", "optimize (phase hold)"),
            ("repair_setup", "optimize (phase setup)"),
            ("remove_buffers", "optimize (phase unbuffer)"),
            ("buffer_trees", "optimize (phase trees)"),
            ("rebuffer", "optimize (phase rebuffer)"),
            ("recover_area", "optimize (phase recovery)"),
            ("recover_buffers", "optimize (phase recovery)"),
            ("remap_timing", "pass.run"),
            ("insert_ties", "pass.run"),
        ] {
            assert!(names.contains(&name), "`{name}` is not in pass_names");
            assert!(list.contains(name), "`{name}` is not in the list:\n{list}");
            let page = pass(&r, name, text(100)).unwrap_or_else(|| panic!("no page of `{name}`"));
            assert!(page.contains("RUN BY"), "{page}");
            assert!(page.contains(host), "`{name}` page lacks `{host}`:\n{page}");
        }
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "a pass is named twice");
    }

    #[test]
    fn command_help_has_the_sections_in_order() {
        let r = reg();
        let t = command(&r, "place.legalize", text(80)).unwrap();
        let mut at = 0;
        for s in [
            "NAME",
            "SYNOPSIS",
            "DESCRIPTION",
            "PROPERTIES",
            "OPTIONS",
            "FACTS",
            "DIAGNOSTICS",
            "EXAMPLES",
            "SEE ALSO",
        ] {
            let pos = t[at..]
                .find(&format!("\n{s}\n"))
                .or_else(|| t[at..].starts_with(&format!("{s}\n")).then_some(0));
            let pos = pos.unwrap_or_else(|| panic!("section {s} missing or out of order:\n{t}"));
            at += pos + 1;
        }
        assert!(t.contains("--scope <all|illegal|changed>"), "{t}");
        assert!(t.contains("requires"), "{t}");
    }

    #[test]
    fn command_help_wraps_to_the_width() {
        let r = reg();
        for width in [50, 80, 120] {
            let t = command(&r, "place.global", text(width)).unwrap();
            for l in t.lines() {
                // Code blocks (the lines of an example, the rows of its final table are
                // indented further) and option labels are kept as written.
                let kept = l.starts_with("        ");
                let short = l.chars().count() <= width;
                assert!(
                    short || kept || l.trim_start().starts_with("--"),
                    "{width}: {l}"
                );
            }
        }
        let narrow = command(&r, "place.global", text(50)).unwrap();
        let wide = command(&r, "place.global", text(120)).unwrap();
        assert!(narrow.lines().count() > wide.lines().count());
    }

    #[test]
    fn plain_text_has_no_escapes_and_bold_has() {
        let r = reg();
        let plain = command(&r, "db.stats", text(80)).unwrap();
        assert!(!plain.contains('\x1b'));
        let bold = command(
            &r,
            "db.stats",
            Format::Text {
                width: 80,
                bold: true,
                color: true,
            },
        )
        .unwrap();
        assert!(bold.contains("\x1b[1mNAME\x1b[0m"));
    }

    #[test]
    fn markdown_writes_codes_as_code_spans_and_links_see_also() {
        let r = reg();
        let md = command(
            &r,
            "place.legalize",
            Format::Markdown {
                link: |id| format!("/x/{id}/"),
            },
        )
        .unwrap();
        assert!(md.contains("## Diagnostics"), "{md}");
        assert!(md.contains("`PLC0601`"), "{md}");
        assert!(md.contains("[`place.check`](/x/place.check/)"), "{md}");
    }

    #[test]
    fn knob_help_shows_range_default_provenance_and_readers() {
        let r = reg();
        let t = knob(&r, "timing.grain", text(80)).unwrap();
        assert!(t.contains("integer, "), "{t}");
        assert!(t.contains("timing.grain=4 "), "{t}");
        // The provenance wraps at the width: the tag start and the commit are checked apart.
        assert!(
            t.contains("measured:ibex-small, dev build, placement weight updates, commit"),
            "{t}"
        );
        assert!(t.contains("07f1840d27"), "{t}");
        assert!(t.contains("provenance"), "{t}");
        assert!(t.contains("timing.report"), "{t}");
        assert!(knob(&r, "no.such", text(80)).is_none());
    }

    #[test]
    fn every_command_has_a_recorded_output_for_every_example() {
        let r = reg();
        for c in r.commands() {
            let m = c.meta();
            for n in 0..m.examples.len() {
                assert!(
                    recorded().contains_key(&example_key(m.id, n)),
                    "no recorded output for example {} of `{}`; run `cargo xtask help-examples --bless`",
                    n + 1,
                    m.id
                );
            }
        }
    }

    #[test]
    fn no_recorded_output_is_stale() {
        let r = reg();
        for key in recorded().keys() {
            let (id, n) = key.split_once('#').unwrap();
            let n: usize = n.parse().unwrap();
            let m = r
                .command(id)
                .unwrap_or_else(|| panic!("stale key {key}"))
                .meta();
            assert!(n >= 1 && n <= m.examples.len(), "stale key {key}");
        }
    }
}
