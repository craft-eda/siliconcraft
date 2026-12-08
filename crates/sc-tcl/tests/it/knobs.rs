//! Knobs from a Tcl script: `knob set` for the calls after it and `-knobs` for one call, with
//! the step hashes of the same TOML flow.

use sc_app::flow::Flow;
use sc_app::run::{Invocation, execute};
use sc_app::session::CancelHandle;

use crate::common::opts;
use crate::{registry, run_tcl};

const FLOW: &str = r#"
[knobs]
chn.depth = 5

[[step]]
path = "grow"
command = "t.grow"
params = { n = 300 }

[[step]]
path = "level"
command = "t.level"
knobs = { tst.level = 7 }

[[step]]
path = "more"
command = "t.grow"
params = { n = 10 }
knobs = { chn.depth = 9 }
"#;

const SCRIPT: &str = "\
knob set chn.depth 5
print [knob chn.depth]
t.grow -n 300 -label grow
t.level -label level -knobs {tst.level 7}
print [knob tst.level]
t.grow -n 10 -knobs {chn.depth 9} -label more
";

fn lock_steps(run: &std::path::Path) -> serde_json::Value {
    let text = std::fs::read_to_string(run.join("config.lock")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["steps"].clone()
}

#[test]
fn script_knobs_give_the_hashes_of_the_same_toml_flow() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(&CancelHandle::default());
    let flow = execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(FLOW, "flow.toml", &reg).unwrap(),
            opts: opts(),
            run_dir: Some(dir.path().join("toml")),
            input_run: None,
            sarif: None,
            notes: Vec::new(),
        },
    )
    .unwrap();
    assert!(flow.ok);
    let tcl = run_tcl(reg.clone(), dir.path(), "tcl", SCRIPT);
    assert_eq!(tcl.report.error, None);
    assert_eq!(tcl.printed(), ["5", "1"]);
    assert_eq!(tcl.report.report, flow);
    let lock = lock_steps(&dir.path().join("toml"));
    assert_eq!(lock, lock_steps(&dir.path().join("tcl")));
    assert_eq!(lock["more"]["knobs"]["chn.depth"], 9, "{lock}");
    // Without the knobs, the hash of the first step differs.
    let plain = run_tcl(reg, dir.path(), "plain", "t.grow -n 300 -label grow\n");
    assert_ne!(
        lock_steps(&dir.path().join("plain"))["grow"]["hash"],
        lock["grow"]["hash"]
    );
    assert_eq!(plain.report.error, None);
}

#[test]
fn knob_values_are_read_by_the_type_of_the_knob() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
knob set diag.policy {TIM0303 allow TIM0304 allow}
print [knob diag.policy]
knob set diag.deny_warnings true
print [knob diag.deny_warnings]
",
    );
    assert_eq!(r.report.error, None);
    assert_eq!(r.printed(), ["TIM0303 allow TIM0304 allow", "1"]);
}

#[test]
fn a_bad_knob_of_a_tcl_script_gives_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        dir.path(),
        "r",
        "\
proc code {body} {
    if {[catch {uplevel 1 $body} m o]} {
        return \"[lindex [dict get $o -errorcode] 1]: $m\"
    }
    return ok
}
print [code {knob set no.such 1}]
print [code {knob set run.threads 2}]
print [code {knob set chn.depth deep}]
print [code {t.grow -n 1 -knobs {chn.depth}}]
print [code {t.grow -n 1 -knobs}]
print [code {t.grow -n 1 -knobs {run.threads 2}}]
print [code {t.grow -n 1 -knobs {tst.level 2}}]
print [code {t.grow -n 1 -knobs {no.such 2}}]
",
    );
    assert_eq!(r.report.error, None);
    let p = r.printed();
    let codes: Vec<&str> = p.iter().map(|l| l.split(':').next().unwrap()).collect();
    assert_eq!(
        codes,
        [
            "APP1326", "APP1327", "API0004", "APP1328", "APP1328", "APP0205", "APP0206", "APP0201"
        ]
    );
    assert!(p[0].contains("`no.such`"), "{}", p[0]);
    assert!(
        p[1].contains("`run.threads`") && p[1].contains("--set"),
        "{}",
        p[1]
    );
    assert!(p[3].contains("`t.grow`"), "{}", p[3]);
    assert!(r.report.report.steps.is_empty());
}

#[test]
fn a_set_value_wins_over_the_script() {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::script(dir.path(), "knob set chn.depth 5\nprint [knob chn.depth]\n");
    let mut o = opts();
    o.set = vec![("chn.depth".to_owned(), sc_api::knob::KnobValue::Int(3))];
    let inv = sc_app::script::ScriptInvocation {
        script: file,
        libraries: Vec::new(),
        opts: o,
        run_dir: Some(dir.path().join("r")),
        sarif: None,
        notes: Vec::new(),
        limits: sc_app::script::ScriptLimits::default(),
    };
    let (report, _) = sc_tcl::execute(
        registry(&CancelHandle::default()),
        inv,
        Vec::new,
        Vec::new(),
        CancelHandle::default(),
        sc_tcl::TclLimits::default(),
    )
    .unwrap();
    assert_eq!(report.error, None);
    let events = std::fs::read_to_string(dir.path().join("r/events.jsonl")).unwrap();
    assert!(events.contains("\"message\":\"3\""), "{events}");
}
