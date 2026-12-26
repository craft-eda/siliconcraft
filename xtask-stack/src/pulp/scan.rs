//! The scan variant of the corpus flows (the switch `--set corpus.scan=true` of `bench corpus synth` and
//! `bench corpus pnr`).
//!
//! With the knob on, the flows add steps; with it off or absent they are what they were. The
//! steps in order:
//!
//! - synthesis: `dft_check`, the stage `scan` (the stage `scan` of `synthesize`; with the variant on every stage step of `synthesize` runs with `scan`), `dft_check_after` after the stage `uniquify` (after
//!   The stage `map` in a flow without it), then `dft_stil` and `dft_report` after the netlist (the
//!   hand-off of the netlist, with no placement);
//! - placement: `dft_reorder` and `dft_check_placed` after `pins_again`, before the repair;
//! - end of the flow: `scan_def` (the DEF with its `SCANCHAINS`), `scan_stil` and `scan_report`
//!   (the hand-off of the tester), then the shift mode: `shift_sdc`, `shift_scenarios` and
//!   `timing_shift`.
//!
//! The library pattern `SDF*` of the `synth.dont_use` list of a kit keeps the scan cells out of
//! the mapping: with the knob on it is taken out of the list, and the flow file says so.
//!
//! The constraint file of the shift mode and the knobs of the equivalence check name ports of the
//! record of the stage `scan`, which exist only after that step: the runner writes them from its
//! printed output right before the step that reads them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// The knob that turns the variant on.
pub(crate) const KNOB: &str = "corpus.scan";

/// The knob of the period of the test clock, in ns.
const PERIOD_KNOB: &str = "dft.test_period_ns";

/// The default of [`PERIOD_KNOB`] (the value of the knob in `siliconcraft`).
pub(crate) const DEFAULT_PERIOD_NS: f64 = 100.0;

/// The pattern of the `dont_use` list that keeps the scan cells out of the mapping.
pub(crate) const LIFTED: &str = "SDF*";

/// The step of the stage `scan`: its printed output is the record the later steps read.
pub(crate) const INSERT_STEP: &str = "dft_insert";

/// The step that reads the constraint file of the shift mode, and the file (beside the
/// constraint file of the variant).
pub(crate) const SHIFT_SDC: &str = "shift_sdc";
pub(crate) const SHIFT_SDC_FILE: &str = "shift.sdc";

/// The step of the shift report.
pub(crate) const TIMING_SHIFT: &str = "timing_shift";

/// The name of the shift mode and scenario.
const SHIFT_MODE: &str = "shift";

/// The table of the scan enable ports of the variants.
pub(crate) const TABLE: &str = "bench/corpus/pulp-scan.toml";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    #[serde(default)]
    variant: Vec<Row>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: String,
    #[serde(flatten)]
    ports: ScanPorts,
}

/// The ports of a variant that `dft.check` and the stage `scan` are told (a row of [`TABLE`]).
///
/// A variant whose RTL has a test enable names it as `test_mode`: the insertion gates the scan
/// enable with it. The scan enable, the scan ins and the scan outs are then existing ports of the
/// design (`shared_*`), so the design gets no port. A variant with `scan_enable` only uses that
/// existing port as the scan enable itself. `chains` is the value of `dft.chains` of the variant
/// (one chain for each shared scan in); without it the knob keeps its default.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScanPorts {
    /// An existing port that is the scan enable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_enable: Option<String>,
    /// An existing port that is the test mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_mode: Option<String>,
    /// An existing input that carries the scan enable, gated by the test mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_scan_enable: Option<String>,
    /// Existing inputs that carry the scan ins, one per chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_scan_in: Vec<String>,
    /// Existing outputs that carry the scan outs, one per chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_scan_out: Vec<String>,
    /// The number of chains of each domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chains: Option<u32>,
}

impl ScanPorts {
    fn check(&self, id: &str) -> Result<()> {
        let names = self
            .scan_enable
            .iter()
            .chain(&self.test_mode)
            .chain(&self.shared_scan_enable)
            .chain(&self.shared_scan_in)
            .chain(&self.shared_scan_out);
        for n in names {
            if n.trim().is_empty() {
                bail!("{TABLE}: {id} has an empty port name");
            }
        }
        if self.shared_scan_enable.is_some() && self.test_mode.is_none() {
            bail!("{TABLE}: {id} shares the scan enable and has no test mode");
        }
        if self.chains == Some(0) {
            bail!("{TABLE}: {id} has no chains");
        }
        Ok(())
    }
}

/// The ports that `text` (the table) names for variant `id`.
///
/// # Errors
/// The text does not parse, names a variant twice, or a row is not consistent.
pub(crate) fn ports_in(text: &str, id: &str) -> Result<Option<ScanPorts>> {
    let f: TableFile = toml::from_str(text).with_context(|| format!("bad {TABLE}"))?;
    for (i, r) in f.variant.iter().enumerate() {
        if f.variant[..i].iter().any(|p| p.id == r.id) {
            bail!("{TABLE}: {} is listed twice", r.id);
        }
        r.ports.check(&r.id)?;
    }
    Ok(f.variant.into_iter().find(|r| r.id == id).map(|r| r.ports))
}

/// The ports of variant `id` from the table under `root`; none without the file.
///
/// # Errors
/// The file does not parse.
pub(crate) fn ports_of(root: &Path, id: &str) -> Result<Option<ScanPorts>> {
    match std::fs::read_to_string(root.join(TABLE)) {
        Ok(t) => ports_in(&t, id),
        Err(_) => Ok(None),
    }
}

/// The `--set` arguments the table gives the flow: the number of chains of the variant. A `--set`
/// of the command line comes after them and wins.
pub(crate) fn flow_sets(ports: Option<&ScanPorts>) -> Vec<String> {
    ports
        .and_then(|p| p.chains)
        .map(|n| vec!["--set".to_owned(), format!("dft.chains={n}")])
        .unwrap_or_default()
}

/// The steps around the insertion: path and command.
const INSERT: [(&str, &str); 3] = [
    ("dft_check", "dft.check"),
    (INSERT_STEP, "synthesize:scan"),
    ("dft_check_after", "dft.check"),
];

/// The hand-off of the netlist, after the step that writes it.
const HANDOFF: [(&str, &str); 3] = [
    ("dft_check_netlist", "dft.check"),
    ("dft_stil", "io.write_stil"),
    ("dft_report", "dft.report"),
];

/// The steps after the second global placement and its pins.
const PLACED: [(&str, &str); 2] = [
    ("dft_reorder", "dft.reorder"),
    ("dft_check_placed", "dft.check"),
];

/// The hand-off of the tester, at the end of place and route.
const FINAL: [(&str, &str); 4] = [
    ("scan_check", "dft.check"),
    ("scan_def", "io.write_def"),
    ("scan_stil", "io.write_stil"),
    ("scan_report", "dft.report"),
];

/// The report of the shift mode, the last steps of a flow.
pub(crate) const SHIFT: [(&str, &str); 3] = [
    (SHIFT_SDC, "io.read_sdc"),
    ("shift_scenarios", "timing.scenarios"),
    (TIMING_SHIFT, "timing.summary"),
];

/// The step after which the steps of [`PLACED`] run.
const PLACED_AFTER: &str = "pins_again";

/// The step after which [`HANDOFF`] runs.
const HANDOFF_AFTER: &str = "verilog";

/// Whether `sets` (`NAME=VALUE`) turn the variant on: the last `corpus.scan` wins.
pub(crate) fn on(sets: &[String]) -> bool {
    value(sets, KNOB).is_some_and(|v| v == "true")
}

/// The value of the last `NAME=VALUE` of `name`.
fn value<'a>(sets: &'a [String], name: &str) -> Option<&'a str> {
    sets.iter()
        .rev()
        .find_map(|s| s.split_once('=').filter(|(n, _)| n.trim() == name))
        .map(|(_, v)| v.trim())
}

/// The period of the test clock in ns: the knob in `sets`, else its default.
///
/// # Errors
/// The value is not a positive number.
pub(crate) fn test_period_ns(sets: &[String]) -> Result<f64> {
    let Some(v) = value(sets, PERIOD_KNOB) else {
        return Ok(DEFAULT_PERIOD_NS);
    };
    match v.parse::<f64>() {
        Ok(p) if p.is_finite() && p > 0.0 => Ok(p),
        _ => bail!("--set {PERIOD_KNOB}={v}: not a positive number of ns"),
    }
}

/// The `dont_use` list of a flow and whether [`LIFTED`] was taken out of it. Only that pattern,
/// by name, and only with the variant on.
pub(crate) fn dont_use(list: &[String], scan: bool) -> (Vec<String>, bool) {
    if !scan {
        return (list.to_vec(), false);
    }
    let kept: Vec<String> = list.iter().filter(|p| *p != LIFTED).cloned().collect();
    let lifted = kept.len() != list.len();
    (kept, lifted)
}

/// The comment of the flow file that says what the variant changed in the flow; empty without it.
pub(crate) fn note(scan: bool, lifted: bool) -> String {
    if !(scan && lifted) {
        return String::new();
    }
    format!(
        "# {KNOB} is on: the pattern `{LIFTED}` is not in the `synth.dont_use` list, so the \
         mapping can use the scan cells of the library\n\n"
    )
}

/// The synthesis steps `steps` with the steps of the variant: the insertion after the
/// stage `uniquify` (the map when there is none), the hand-off after the netlist.
pub(crate) fn in_synth(
    mut steps: Vec<(&'static str, &'static str)>,
) -> Vec<(&'static str, &'static str)> {
    let at = |s: &[(&str, &str)], name: &str| s.iter().position(|(p, _)| *p == name);
    if let Some(k) = at(&steps, "uniquify").or_else(|| at(&steps, "map")) {
        steps.splice(k + 1..=k, INSERT);
    }
    if let Some(k) = at(&steps, HANDOFF_AFTER) {
        steps.splice(k + 1..=k, HANDOFF);
    }
    steps
}

/// The steps of the placement `steps` with the reorder and the check after the pins of the second
/// placement.
pub(crate) fn in_place(steps: &mut Vec<(&'static str, &'static str)>) {
    if let Some(k) = steps.iter().position(|(p, _)| *p == PLACED_AFTER) {
        steps.splice(k + 1..=k, PLACED);
    }
}

/// The hand-off of the tester: a check, the DEF, the test protocol and the report. They come
/// before the power report, so that a failed measurement leaves the hand-off done.
pub(crate) fn handoff() -> [(&'static str, &'static str); 4] {
    FINAL
}

/// Every step the variant adds, for the lists that need them all.
#[cfg(test)]
pub(crate) fn all_steps() -> Vec<(&'static str, &'static str)> {
    INSERT
        .into_iter()
        .chain(HANDOFF)
        .chain(PLACED)
        .chain(FINAL)
        .chain(SHIFT)
        .collect()
}

/// The stage of the benchmark pages of a step of the variant: its place in the flow.
pub(crate) fn stage_of(step: &str) -> Option<&'static str> {
    let named = |l: &[(&str, &str)]| l.iter().any(|(p, _)| *p == step);
    if named(&INSERT) || named(&HANDOFF) {
        Some("synth")
    } else if named(&PLACED) {
        Some("placement")
    } else if named(&FINAL) || named(&SHIFT) {
        Some("routing")
    } else {
        None
    }
}

/// The parameters of a step of the variant that has some; `None` for the others (and for a step
/// that is not one of the variant). `shift_sdc` is the file of the shift mode.
pub(crate) fn params(path: &str, shift_sdc: &Path, ports: Option<&ScanPorts>) -> Option<Value> {
    Some(match path {
        "dft_check" | "dft_check_after" | "dft_check_placed" | "dft_check_netlist"
        | "scan_check" => check_params(ports?)?,
        INSERT_STEP => {
            let mut v = serde_json::json!({ "scan": true });
            if let Some(p) = ports {
                let mut names = check_params(p).unwrap_or_else(|| serde_json::json!({}));
                if let Some(e) = &p.shared_scan_enable {
                    names["shared_scan_enable"] = serde_json::json!(e);
                }
                if !p.shared_scan_in.is_empty() {
                    names["shared_scan_in"] = serde_json::json!(p.shared_scan_in);
                }
                if !p.shared_scan_out.is_empty() {
                    names["shared_scan_out"] = serde_json::json!(p.shared_scan_out);
                }
                if names.as_object().is_some_and(|o| !o.is_empty()) {
                    v["scan_ports"] = names;
                }
            }
            v
        }
        "dft_stil" => serde_json::json!({"out": "out/netlist.stil"}),
        "scan_stil" => serde_json::json!({"out": "out/scan.stil"}),
        "scan_def" => {
            serde_json::json!({"out": "out/scan.def", "def_version": "5.8", "special_via_form": "path"})
        }
        SHIFT_SDC => serde_json::json!({
            "files": [shift_sdc.to_string_lossy()],
            "mode": SHIFT_MODE,
        }),
        "shift_scenarios" => serde_json::json!({"scenarios": [{
            "name": SHIFT_MODE,
            "corner": "tt",
            "mode": SHIFT_MODE,
            "checks": ["setup", "hold"],
        }]}),
        TIMING_SHIFT => serde_json::json!({"scenario": SHIFT_MODE}),
        _ => return None,
    })
}

/// The parameters of a stage step of `synthesize` in the scan variant: `scan` on, so the `map`
/// stage maps to scan cells. `None` for a command that is no stage of `synthesize`.
pub(crate) fn stage_params(command: &str) -> Option<Value> {
    command
        .starts_with(crate::corpus::STAGE_PREFIX)
        .then(|| serde_json::json!({ "scan": true }))
}

/// Whether `set` is the switch of the variant. It is read by the runner and is no knob of `siliconcraft`,
/// so it is not given to `siliconcraft run`.
pub(crate) fn is_switch(set: &str) -> bool {
    set.split_once('=').is_some_and(|(n, _)| n.trim() == KNOB)
}

/// The parameters of `dft.check` for the ports of a variant; none when it names no existing test
/// port (the check then looks for the default names).
fn check_params(p: &ScanPorts) -> Option<Value> {
    let mut v = serde_json::Map::new();
    if p.shared_scan_enable.is_none()
        && let Some(e) = &p.scan_enable
    {
        v.insert("scan_enable".to_owned(), serde_json::json!(e));
    }
    if let Some(t) = &p.test_mode {
        v.insert("test_mode".to_owned(), serde_json::json!(t));
    }
    (!v.is_empty()).then(|| Value::Object(v))
}

/// The scan enable port and the test mode port (when there is one) of the record, from the
/// printed output of the stage `scan`.
fn test_ports(out: &Value) -> Result<(&str, Option<&str>)> {
    let enable = out
        .get("scan_enable")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("the output of `{INSERT_STEP}` names no scan enable port"))?;
    let mode = out.get("test_mode").and_then(Value::as_str);
    Ok((enable, mode))
}

/// The chain fields `(clock, scan in, scan out)` of the output of the stage `scan`.
fn chains(out: &Value) -> Result<Vec<(&str, &str, &str)>> {
    let list = out
        .get("chains")
        .and_then(Value::as_array)
        .with_context(|| format!("the output of `{INSERT_STEP}` has no `chains`"))?;
    list.iter()
        .map(|c| {
            let f = |k: &str| {
                c.get(k)
                    .and_then(Value::as_str)
                    .with_context(|| format!("a chain of `{INSERT_STEP}` has no `{k}`"))
            };
            Ok((f("clock")?, f("scan_in")?, f("scan_out")?))
        })
        .collect()
}

/// The knobs of the equivalence check that the record gives, as `NAME=VALUE`: the scan enable and
/// the test mode port at their functional value 0, and the scan outs left out. A shared scan
/// enable is a functional input, free in functional mode (the test mode gates it), so only the
/// test mode is held; a shared scan out is an output of the RTL too, so it is not left out. With
/// nothing left out there is no `equiv.ignore_outputs`. A port held for an asynchronous control
/// has no functional value in the record (the insertion leaves it free in functional mode), so
/// none is held here.
///
/// # Errors
/// The output of the stage `scan` lacks a field.
pub(crate) fn equiv_sets(insert: &Value) -> Result<Vec<String>> {
    let (enable, mode) = test_ports(insert)?;
    let shared = insert
        .get("scan_enable_shared")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut constants = BTreeMap::new();
    if !shared {
        constants.insert(enable.to_owned(), "0".to_owned());
    }
    if let Some(m) = mode {
        constants.insert(m.to_owned(), "0".to_owned());
    }
    // Only the scan outs the insertion created: a functional port that carries a scan out through
    // a multiplexer is an output of the RTL too.
    let created: Vec<&str> = insert
        .get("ports_created")
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let ignored: Vec<&str> = chains(insert)?
        .iter()
        .map(|c| c.2)
        .filter(|p| created.contains(p))
        .collect();
    let mut sets = vec![format!(
        "equiv.constants={}",
        super::synth::toml_inline_table(&constants)?
    )];
    if !ignored.is_empty() {
        sets.push(format!(
            "equiv.ignore_outputs={}",
            serde_json::to_string(&ignored)?
        ));
    }
    Ok(sets)
}

/// The ports of the record held in test besides the scan enable and the test mode, with their
/// value in shift, in the order of the output of the stage `scan`.
fn held(insert: &Value) -> Vec<(&str, bool)> {
    insert
        .get("held")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(|h| Some((h.get("port")?.as_str()?, h.get("shift")?.as_bool()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The constraint file of the shift mode: the test clock of each chain domain at `period_ns`, the
/// scan enable and the test mode at 1, and the scan ports timed against the clock of their chain.
///
/// # Errors
/// The output of the stage `scan` lacks a field.
pub(crate) fn shift_sdc(insert: &Value, period_ns: f64) -> Result<String> {
    let (enable, mode) = test_ports(insert)?;
    let mut text = format!(
        "# The shift mode of the scan chains: the record of the stage `scan`, the test clock at \
         {period_ns} ns.\n"
    );
    let chains = chains(insert)?;
    let mut clocks: Vec<&str> = chains.iter().map(|c| c.0).collect();
    clocks.sort_unstable();
    clocks.dedup();
    for c in clocks {
        let _ = writeln!(
            text,
            "create_clock -name {c} -period {period_ns} [get_ports {{{c}}}]"
        );
    }
    for p in std::iter::once(enable).chain(mode) {
        let _ = writeln!(text, "set_case_analysis 1 [get_ports {{{p}}}]");
    }
    // The ports the record holds in test (an asynchronous control from a top port): the value
    // of the shift mode.
    for (port, shift) in held(insert) {
        let _ = writeln!(
            text,
            "set_case_analysis {} [get_ports {{{port}}}]",
            u8::from(shift)
        );
    }
    for (clock, si, so) in chains {
        let _ = writeln!(
            text,
            "set_input_delay 0 -clock {clock} [get_ports {{{si}}}]"
        );
        let _ = writeln!(
            text,
            "set_output_delay 0 -clock {clock} [get_ports {{{so}}}]"
        );
    }
    Ok(text)
}

/// Writes the constraint file of the shift mode to `path` from the output of the stage `scan` in
/// `outputs` (by step).
///
/// # Errors
/// There is no output, it lacks a field, or the file cannot be written.
pub(crate) fn write_shift_sdc(
    path: &Path,
    outputs: &BTreeMap<String, Value>,
    sets: &[String],
) -> Result<()> {
    let insert = outputs
        .get(INSERT_STEP)
        .with_context(|| format!("no printed output of `{INSERT_STEP}`"))?;
    let text = shift_sdc(insert, test_period_ns(sets)?)?;
    std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn insert() -> Value {
        json!({
            "scan_enable": "scan_en",
            "test_mode": "test_mode",
            "ports_created": ["scan_en", "test_mode", "scan_in_0", "scan_out_0", "scan_out_1"],
            "chains": [
                {"clock": "clk_i", "scan_in": "scan_in_0", "scan_out": "scan_out_0"},
                {"clock": "clk_i", "scan_in": "scan_in_1", "scan_out": "scan_out_1"},
            ],
        })
    }

    fn sets(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The knobs of the equivalence check come from the record in the output of the stage `scan`:
    /// the scan enable and the test mode at 0, every scan out ignored.
    #[test]
    fn equiv_constants_come_from_the_record() {
        assert_eq!(
            equiv_sets(&insert()).unwrap(),
            [
                "equiv.constants={ \"scan_en\" = \"0\", \"test_mode\" = \"0\" }",
                "equiv.ignore_outputs=[\"scan_out_0\",\"scan_out_1\"]",
            ]
        );
        // Without a test mode port only the scan enable is held, and a renamed port is used.
        let mut one = insert();
        one["test_mode"] = Value::Null;
        one["scan_enable"] = json!("se");
        let got = equiv_sets(&one).unwrap();
        assert_eq!(got[0], "equiv.constants={ \"se\" = \"0\" }");
        // A record with no scan enable is an error, never a default name.
        let mut none = insert();
        none["scan_enable"] = json!("");
        let e = equiv_sets(&none).unwrap_err();
        assert!(e.to_string().contains("names no scan enable port"), "{e}");
    }

    #[test]
    fn the_shift_mode_holds_the_test_ports_at_one_and_clocks_at_the_test_period() {
        let text = shift_sdc(&insert(), 25.0).unwrap();
        let lines: Vec<&str> = text.lines().skip(1).collect();
        assert_eq!(
            lines,
            [
                "create_clock -name clk_i -period 25 [get_ports {clk_i}]",
                "set_case_analysis 1 [get_ports {scan_en}]",
                "set_case_analysis 1 [get_ports {test_mode}]",
                "set_input_delay 0 -clock clk_i [get_ports {scan_in_0}]",
                "set_output_delay 0 -clock clk_i [get_ports {scan_out_0}]",
                "set_input_delay 0 -clock clk_i [get_ports {scan_in_1}]",
                "set_output_delay 0 -clock clk_i [get_ports {scan_out_1}]",
            ],
            "{text}"
        );
    }

    #[test]
    fn the_shift_mode_holds_the_held_async_ports_at_their_shift_value() {
        let mut rec = insert();
        rec["held"] = json!([
            {"port": "rst_ni", "shift": true, "functional": null},
            {"port": "set_i", "shift": false, "functional": null},
        ]);
        let text = shift_sdc(&rec, 25.0).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let at = |l: &str| {
            lines
                .iter()
                .position(|x| *x == l)
                .unwrap_or_else(|| panic!("{l}: {text}"))
        };
        let (a, b) = (
            at("set_case_analysis 1 [get_ports {rst_ni}]"),
            at("set_case_analysis 0 [get_ports {set_i}]"),
        );
        assert!(
            a < b && at("set_case_analysis 1 [get_ports {test_mode}]") < a,
            "{text}"
        );
        // A record without the field (an output of an older run) holds nothing more.
        assert!(!shift_sdc(&insert(), 25.0).unwrap().contains("rst_ni"));
    }

    #[test]
    fn the_ports_of_a_variant_come_from_the_table() {
        let t = "[[variant]]\nid = \"a.b\"\nscan_enable = \"test_en_i\"\n";
        let want = ScanPorts {
            scan_enable: Some("test_en_i".to_owned()),
            ..ScanPorts::default()
        };
        assert_eq!(ports_in(t, "a.b").unwrap(), Some(want.clone()));
        assert_eq!(ports_in(t, "c.d").unwrap(), None);
        let twice = format!("{t}{t}");
        assert!(
            ports_in(&twice, "a.b")
                .unwrap_err()
                .to_string()
                .contains("twice")
        );
        // A shared scan enable needs the test mode that gates it.
        let bad = "[[variant]]\nid = \"a.b\"\nshared_scan_enable = \"x\"\n";
        let e = ports_in(bad, "a.b").unwrap_err();
        assert!(e.to_string().contains("has no test mode"), "{e}");
        // The steps around the insertion name the port; with no row they have no parameter.
        let p = params("dft_insert", Path::new("/s"), Some(&want)).unwrap();
        assert_eq!(
            p,
            json!({"scan": true, "scan_ports": {"scan_enable": "test_en_i"}})
        );
        assert_eq!(
            params("dft_insert", Path::new("/s"), None),
            Some(json!({"scan": true}))
        );
    }

    /// The test mode and the shared ports go to the insertion; the checks name the test mode
    /// only (the shared scan enable is a functional input, not held before the insertion).
    #[test]
    fn the_shared_ports_go_to_the_insertion() {
        let p = ScanPorts {
            test_mode: Some("tm".to_owned()),
            shared_scan_enable: Some("en".to_owned()),
            shared_scan_in: vec!["a[0]".to_owned(), "a[1]".to_owned()],
            shared_scan_out: vec!["o[0]".to_owned(), "o[1]".to_owned()],
            chains: Some(2),
            ..ScanPorts::default()
        };
        assert_eq!(
            params("dft_insert", Path::new("/s"), Some(&p)).unwrap(),
            json!({"scan": true, "scan_ports": {
                "test_mode": "tm",
                "shared_scan_enable": "en",
                "shared_scan_in": ["a[0]", "a[1]"],
                "shared_scan_out": ["o[0]", "o[1]"],
            }})
        );
        for step in [
            "dft_check",
            "dft_check_after",
            "dft_check_placed",
            "dft_check_netlist",
        ] {
            assert_eq!(
                params(step, Path::new("/s"), Some(&p)).unwrap(),
                json!({"test_mode": "tm"}),
                "{step}"
            );
        }
        assert_eq!(flow_sets(Some(&p)), ["--set", "dft.chains=2"]);
        assert_eq!(flow_sets(None), Vec::<String>::new());
    }

    /// The real table: the Ibex variants share existing ports, so the design gets no port, and
    /// the number of shared scan ins and outs is the number of chains.
    #[test]
    fn the_table_of_ibex_shares_existing_ports() {
        let real = std::fs::read_to_string(crate::workspace_root().join(TABLE)).unwrap();
        for id in ["ibex.minimal", "ibex.full"] {
            let p = ports_in(&real, id).unwrap().unwrap();
            assert_eq!(p.test_mode.as_deref(), Some("test_en_i"), "{id}");
            assert!(p.shared_scan_enable.is_some(), "{id}");
            let n = p.chains.unwrap() as usize;
            assert_eq!(
                (p.shared_scan_in.len(), p.shared_scan_out.len()),
                (n, n),
                "{id}"
            );
        }
    }

    /// A shared scan enable is free in functional mode: only the test mode is held at 0, and no
    /// output is left out when the scan outs are functional ports.
    #[test]
    fn a_shared_scan_enable_holds_only_the_test_mode() {
        let rec = json!({
            "scan_enable": "en",
            "scan_enable_shared": true,
            "test_mode": "tm",
            "ports_created": [],
            "chains": [{"clock": "clk_i", "scan_in": "a[0]", "scan_out": "o[0]"}],
        });
        assert_eq!(
            equiv_sets(&rec).unwrap(),
            ["equiv.constants={ \"tm\" = \"0\" }"]
        );
        // The shift mode still drives the pin and the test mode to 1.
        let text = shift_sdc(&rec, 25.0).unwrap();
        assert!(
            text.contains("set_case_analysis 1 [get_ports {en}]"),
            "{text}"
        );
        assert!(
            text.contains("set_case_analysis 1 [get_ports {tm}]"),
            "{text}"
        );
    }

    #[test]
    fn the_period_is_the_knob_or_its_default_and_a_bad_value_is_refused() {
        assert_eq!(test_period_ns(&[]).unwrap().to_bits(), 100.0_f64.to_bits());
        let s = sets(&["dft.test_period_ns=40", "dft.test_period_ns=20.5"]);
        assert_eq!(test_period_ns(&s).unwrap().to_bits(), 20.5_f64.to_bits());
        for bad in ["0", "-1", "x", "nan"] {
            let e = test_period_ns(&sets(&[&format!("dft.test_period_ns={bad}")])).unwrap_err();
            assert!(
                e.to_string().contains("not a positive number"),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn the_last_value_of_the_knob_decides() {
        assert!(!on(&[]));
        assert!(on(&sets(&["corpus.scan=true"])));
        assert!(!on(&sets(&["corpus.scan=true", "corpus.scan=false"])));
        assert!(on(&sets(&["corpus.scan=false", "corpus.scan=true"])));
        assert!(!on(&sets(&["corpus.scan_x=true"])));
    }

    /// With the variant on the pattern of the scan cells leaves the list and no other does;
    /// with it off the list is as it was.
    #[test]
    fn the_scan_cells_come_out_of_the_dont_use_list_of_asap7() {
        let list = sets(&["*x1p*_ASAP7*", "*xp*_ASAP7*", "SDF*", "ICG*"]);
        let (got, lifted) = dont_use(&list, true);
        assert_eq!(got, ["*x1p*_ASAP7*", "*xp*_ASAP7*", "ICG*"]);
        assert!(lifted);
        assert_eq!(dont_use(&list, false), (list.clone(), false));
        // The list of the ASAP7 kit: the scan cells come out, the other two patterns stay.
        let text =
            std::fs::read_to_string(crate::workspace_root().join("bench/reference/synth.toml"))
                .unwrap();
        let data: toml::Value = toml::from_str(&text).unwrap();
        let kit: Vec<String> = data["kit"]["asap7"]["dont_use"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert!(kit.contains(&LIFTED.to_owned()), "{kit:?}");
        let (got, lifted) = dont_use(&kit, true);
        assert!(lifted);
        assert_eq!(got.len() + 1, kit.len());
        assert!(got.iter().all(|p| p != LIFTED), "{got:?}");
        // A kit without the pattern says nothing.
        let sky = sets(&["sky130_fd_sc_hd__probe_p_8"]);
        assert_eq!(dont_use(&sky, true), (sky, false));
        assert!(note(true, true).contains("`SDF*`"));
        assert_eq!(note(true, false), "");
        assert_eq!(note(false, true), "");
    }

    #[test]
    fn the_steps_of_the_variant_have_a_stage_and_a_command_each() {
        for (p, _) in all_steps() {
            assert!(stage_of(p).is_some(), "{p}");
        }
        assert_eq!(stage_of("map"), None);
        // The insertion and the hand-off of the netlist are before the floorplan.
        assert_eq!(stage_of("dft_insert"), Some("synth"));
        assert_eq!(stage_of("dft_stil"), Some("synth"));
        assert_eq!(stage_of("dft_reorder"), Some("placement"));
    }
}
