//! The checks of the `pipeline` key: one test per code, with the details of its message, the
//! canonical text, the step key and the lock.

use craft_api::fact::{Fact, FactSet};
use craft_pass::CheckKind;
use serde_json::json;

use super::*;
use crate::config::{
    Identity, config_lock, non_default_pipeline, step_hashes, step_key_bytes, step_knobs,
};
use crate::flow::Flow;
use crate::resolve::{namespaces, resolve};
use craft_cmd_base::BuildId;

fn reg() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn step_text(command: &str, pipeline: &str) -> String {
    format!("[[step]]\npath = \"s\"\ncommand = \"{command}\"\npipeline = {pipeline:?}\n")
}

/// The code of the error of a flow with one step that names `pipeline`.
fn code(command: &str, pipeline: &str) -> String {
    match Flow::parse(&step_text(command, pipeline), "f.toml", &reg()) {
        Ok(f) => panic!("{pipeline}: parsed as {:?}", f.steps[0].pipeline),
        Err(d) => d.code().as_str().to_owned(),
    }
}

fn message(command: &str, pipeline: &str) -> String {
    Flow::parse(&step_text(command, pipeline), "f.toml", &reg())
        .unwrap_err()
        .message
}

#[test]
fn a_pipeline_that_breaks_the_grammar_is_app0109_with_its_column() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating"
        ),
        "APP0109"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=})",
    );
    assert!(m.contains("column 111") && m.contains("not a value"), "{m}");
    assert!(m.contains("step `s`"), "{m}");
    let m = message("synthesize", "gate(clock_gating)");
    assert!(m.contains("column 1") && m.contains("not an anchor"), "{m}");
}

#[test]
fn a_pipeline_on_a_command_that_runs_none_is_app0110() {
    assert_eq!(code("place.global", "placed(x)"), "APP0110");
    let m = message("db.stats", "bit(seq_constprop,scorr,dce,clock_gating)");
    assert!(m.contains("command `db.stats` runs no pipeline"), "{m}");
}

#[test]
fn an_anchor_of_another_ir_is_app0111() {
    assert_eq!(code("synthesize", "bit(clock_gating)"), "APP0111");
    let m = message("elaborate", "bit(ff_extract)");
    assert!(
        m.contains("anchored on `bit`") && m.contains("works on `word`"),
        "{m}"
    );
}

#[test]
fn a_name_that_is_no_pass_is_app0112() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(clock_gat)"
        ),
        "APP0112"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(clock_gat)",
    );
    assert!(m.contains("`clock_gat` is not a pass"), "{m}");
}

#[test]
fn a_pass_of_another_ir_than_the_anchor_is_app0113() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(ff_extract)"
        ),
        "APP0113"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(ff_extract)",
    );
    assert!(m.contains("works on the `word` IR, not on `bit`"), "{m}");
}

#[test]
fn a_unit_kind_the_ir_does_not_have_is_app0114() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(windows(clock_gating))"
        ),
        "APP0114"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(nets(clock_gating))",
    );
    assert!(
        m.contains("no unit kind `nets`") && m.contains("scopes, regions, cones"),
        "{m}"
    );
}

#[test]
fn a_pass_of_the_whole_subject_in_a_nest_is_app0115() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(scopes(clock_gating))"
        ),
        "APP0115"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(cones(clock_gating))",
    );
    assert!(
        m.contains("`clock_gating` works on the whole subject"),
        "{m}"
    );
}

#[test]
fn an_option_the_pass_does_not_have_is_app0116() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{enable=true})"
        ),
        "APP0116"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{width=2})",
    );
    assert!(
        m.contains("no option `width`") && m.contains("min_width"),
        "{m}"
    );
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop{k=1})",
    );
    assert!(m.contains("it has none"), "{m}");
}

#[test]
fn a_value_out_of_the_knob_range_is_the_api0004_of_the_knob() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=0})"
        ),
        "API0004"
    );
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=true})"
        ),
        "API0004"
    );
    let d = Flow::parse(
        &step_text(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=0})",
        ),
        "f.toml",
        &reg(),
    )
    .unwrap_err();
    assert_eq!(d.step.as_deref(), Some("s"));
    assert!(
        d.message.contains("synth.clock_gating.min_width"),
        "{}",
        d.message
    );
}

#[test]
fn a_pass_twice_is_app0118() {
    let p = "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce, dce)";
    assert_eq!(code("synthesize", p), "APP0118");
    assert!(message("synthesize", p).contains("pass `dce` twice"));
}

#[test]
fn a_pass_that_changes_the_ir_cannot_be_left_out_and_any_other_can() {
    let m = message(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce)",
    );
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce)"
        ),
        "APP0127"
    );
    assert!(
        m.contains("leaves out pass `techmap`") && m.contains("netlist"),
        "{m}"
    );
    let ok = step_text(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(techmap)",
    );
    assert!(Flow::parse(&ok, "f.toml", &reg()).is_ok());
}

#[test]
fn a_pass_before_the_pass_it_consumes_is_app0119() {
    assert_eq!(
        code(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce, seq_constprop)"
        ),
        "APP0119"
    );
    let m = message("elaborate", "word(gvn, width_reduce)");
    assert!(m.contains("runs pass `gvn` before `width_reduce`"), "{m}");
    // A pass may leave out the one it consumes.
    let ok = step_text("elaborate", "word(gvn)");
    assert!(Flow::parse(&ok, "f.toml", &reg()).is_ok());
}

#[test]
fn a_fact_needed_after_an_earlier_pass_broke_it_is_app0124() {
    const BREAK: PassMeta = PassMeta::new("a", "x", IrKind::Bit)
        .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
        .with_check(CheckKind::Exempt { reason: "x" });
    const NEED: PassMeta = PassMeta::new("b", "x", IrKind::Bit)
        .with_facts(&[Fact::Netlist], &[], &[])
        .with_check(CheckKind::Exempt { reason: "x" });
    let reg = reg();
    let ok = check(&reg, "s", "elaborate", "word(gvn)").unwrap();
    let bad = Checked {
        metas: vec![&BREAK, &NEED],
        ..ok.clone()
    };
    let none = FrameFacts::NONE;
    let d = bad.fact_order("s", &none, &none).unwrap();
    assert_eq!(d.code().as_str(), "APP0124");
    assert!(d.message.contains("needs fact `netlist`"), "{}", d.message);
    assert!(ok.fact_order("s", &none, &none).is_none());
}

/// The result of `resolve` for one `synthesize` step with `knobs` in `[knobs.synth]`.
fn gates(knobs: &str, pipeline: &str) -> Result<(), (String, String)> {
    let reg = reg();
    let text = format!(
        "[knobs.run]\nself_check = true\n\n{}{knobs}\n{}",
        if knobs.is_empty() {
            ""
        } else {
            "[knobs.synth]\n"
        },
        step_text("synthesize", pipeline)
    );
    let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
    resolve(&reg, &flow, &[])
        .map(|_| ())
        .map_err(|d| (d.code().as_str().to_owned(), d.message))
}

#[test]
fn a_pass_named_with_its_enable_knob_off_is_app0120() {
    let all = "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating,techmap)";
    gates("", all).unwrap();
    let (c, m) = gates("seq_constprop = false", all).unwrap_err();
    assert_eq!(c, "APP0120");
    assert!(
        m.contains("pass `seq_constprop`") && m.contains("`synth.seq_constprop` is off"),
        "{m}"
    );
    let (c, m) = gates("scorr = false", all).unwrap_err();
    assert_eq!(c, "APP0120");
    assert!(
        m.contains("pass `scorr`") && m.contains("`synth.scorr`"),
        "{m}"
    );
}

#[test]
fn a_pass_left_out_with_its_enable_knob_on_is_app0121() {
    let (c, m) = gates(
        "",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(scorr, dce, clock_gating,techmap)",
    )
    .unwrap_err();
    assert_eq!(c, "APP0121");
    assert!(m.contains("leaves out pass `seq_constprop`"), "{m}");
    // With both knobs off the pass is left out; the pass without a gate may always be.
    assert!(
        gates(
            "seq_constprop = false\nscorr = false",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce, clock_gating,techmap)"
        )
        .is_ok()
    );
    assert!(
        gates(
            "",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop, scorr, clock_gating,techmap)"
        )
        .is_ok()
    );
}

#[test]
fn a_set_of_the_knob_of_a_pass_option_is_app0122() {
    let reg = reg();
    let flow = Flow::parse(
        &step_text(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)",
        ),
        "f.toml",
        &reg,
    )
    .unwrap();
    let set = [("synth.clock_gating.min_width".to_owned(), KnobValue::Int(3))];
    let d = resolve(&reg, &flow, &set).unwrap_err();
    assert_eq!(d.code().as_str(), "APP0122");
    assert!(
        d.message.contains("`synth.clock_gating.min_width`") && d.message.contains("step `s`"),
        "{}",
        d.message
    );
    // Another knob is no conflict, and the same knob in the table of the step is none either:
    // the option wins over it.
    let other = [(
        "synth.clock_gating.implication".to_owned(),
        KnobValue::Bool(false),
    )];
    assert!(resolve(&reg, &flow, &other).is_ok());
    let text = format!(
        "{}[step.knobs.synth.clock_gating]\nmin_width = 5\n",
        step_text(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)"
        )
    );
    let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
    assert!(resolve(&reg, &flow, &[]).is_ok());
}

#[test]
fn the_canonical_text_is_the_same_for_every_spelling() {
    let reg = reg();
    let a = check(
        &reg,
        "s",
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit( seq_constprop, scorr, dce, clock_gating { min_width = 2 , implication = true },techmap)",
    )
    .unwrap()
    .canonical();
    let b = check(
        &reg,
        "s",
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{implication=true,min_width=2},techmap)",
    )
    .unwrap()
    .canonical();
    assert_eq!(
        a,
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{implication=true,min_width=2},techmap)"
    );
    assert_eq!(a, b);
}

#[test]
fn the_default_text_names_every_pass_in_order() {
    assert_eq!(
        default_text("elaborate", &json!({})).as_deref(),
        Some("word(mark_array_reads,ff_extract,width_reduce,gvn,canonicalize)")
    );
    assert_eq!(
        default_text("synthesize", &json!({})).as_deref(),
        Some(
            "word(memory_share,memory_map,retype_array_reg,flatten_array_reg,sroa,split_hold_runs,ff_extract,width_reduce,gvn,canonicalize{undef=false},expand_array_get,expand_shiftx,predecode,refine_undef,csa_merge,expand_mul,legalize_booth,lower),bit(port_constants,inline,legalize_dff,seq_constprop,scorr,dce,expand_xor,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,fx,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,balance,late_cofactor,relax_area,clock_gating,tree_arrival,datapath,techmap),netlist(uniquify,remap_timing,insert_ties,buffer_trial)"
        )
    );
    // The pass `scan` is in the default text with `scan` on only.
    assert_eq!(
        default_text("synthesize", &json!({"scan": true})).as_deref(),
        Some(
            "word(memory_share,memory_map,retype_array_reg,flatten_array_reg,sroa,split_hold_runs,ff_extract,width_reduce,gvn,canonicalize{undef=false},expand_array_get,expand_shiftx,predecode,refine_undef,csa_merge,expand_mul,legalize_booth,lower),bit(port_constants,inline,legalize_dff,seq_constprop,scorr,dce,expand_xor,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,fx,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,balance,late_cofactor,relax_area,clock_gating,tree_arrival,datapath,techmap),netlist(uniquify,scan,remap_timing,insert_ties,buffer_trial)"
        )
    );
    // The tail follows `buffering`: `logical_trees` with `logical`, neither with `off`.
    let tail = |buffering: &str| {
        let text = default_text("synthesize", &json!({ "buffering": buffering })).unwrap();
        text.rsplit_once("insert_ties").unwrap().1.to_owned()
    };
    assert_eq!(tail("full"), ",buffer_trial)");
    assert_eq!(tail("logical"), ",logical_trees)");
    assert_eq!(tail("off"), ")");
    assert_eq!(default_text("db.stats", &json!({})), None);
}

#[test]
fn the_namespaces_of_a_default_pipeline_are_those_of_the_command() {
    let reg = reg();
    for host in crate::passes::pipelines() {
        let plain = format!("[[step]]\npath = \"s\"\ncommand = \"{}\"\n", host.command);
        let named = step_text(
            host.command,
            &default_text(host.command, &json!({})).unwrap(),
        );
        let (a, b) = (
            Flow::parse(&plain, "f.toml", &reg).unwrap(),
            Flow::parse(&named, "f.toml", &reg).unwrap(),
        );
        let set = |f: &Flow| {
            let mut v: Vec<String> = namespaces(&reg, &f.steps[0])
                .into_iter()
                .map(str::to_owned)
                .collect();
            v.sort();
            v.dedup();
            v
        };
        assert_eq!(set(&a), set(&b), "{}", host.command);
    }
}

fn hash_of(text: &str) -> String {
    let reg = reg();
    let flow = Flow::parse(text, "f.toml", &reg).unwrap();
    let res = resolve(&reg, &flow, &[]).unwrap();
    let h = step_hashes(&reg, &flow, &res, &[0]).unwrap();
    h.hashes[0].unwrap().to_string()
}

fn clock_gate_step(extra: &str) -> String {
    format!("[[step]]\npath = \"s\"\ncommand = \"synthesize\"\n{extra}")
}

#[test]
fn a_step_without_the_key_hashes_as_before_and_with_the_key_differently() {
    let plain = clock_gate_step("");
    let reg = reg();
    let flow = Flow::parse(&plain, "f.toml", &reg).unwrap();
    let res = resolve(&reg, &flow, &[]).unwrap();
    let knobs = step_knobs(&reg, &flow.steps[0], &res.for_step(&reg, &flow, 0));
    // The key of a step without `pipeline` has no field for it.
    let bytes = step_key_bytes(&reg, &flow.steps[0], &knobs, &[], &serde_json::json!({}));
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("pipeline"), "{text}");
    let named = clock_gate_step(
        "pipeline = \"word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating,techmap)\"\n",
    );
    assert_ne!(
        hash_of(&plain),
        hash_of(&named),
        "an explicit default pipeline is hashed"
    );
    let other = clock_gate_step(
        "pipeline = \"word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)\"\n",
    );
    assert_ne!(hash_of(&named), hash_of(&other));
    // The same options in another spelling and order give the same hash.
    let a = clock_gate_step(
        "pipeline = \"word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2,implication=false},techmap)\"\n",
    );
    let b = clock_gate_step(
        "pipeline = \"word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit( seq_constprop, scorr, dce, clock_gating{ implication = false, min_width = 2 },techmap)\"\n",
    );
    assert_eq!(hash_of(&a), hash_of(&b));
    assert_ne!(hash_of(&a), hash_of(&other));
}

#[test]
fn the_text_in_the_step_key_is_the_canonical_text_pinned() {
    let reg = reg();
    let text = step_text(
        "synthesize",
        "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2,implication=false},techmap)",
    );
    let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
    assert_eq!(
        flow.steps[0].pipeline.as_deref(),
        Some(
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{implication=false,min_width=2},techmap)"
        )
    );
    let res = resolve(&reg, &flow, &[]).unwrap();
    let knobs = step_knobs(&reg, &flow.steps[0], &res.for_step(&reg, &flow, 0));
    let bytes = step_key_bytes(&reg, &flow.steps[0], &knobs, &[], &serde_json::json!({}));
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        text.contains(r#""pipeline":"word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{implication=false,min_width=2},techmap)""#),
        "{text}"
    );
}

#[test]
fn the_lock_and_the_record_name_a_pipeline_only_when_it_is_not_the_default() {
    let reg = reg();
    let id = Identity {
        tool: "t".into(),
        arch: "a".into(),
        isa: "i".into(),
        workers: std::collections::BTreeMap::new(),
    };
    let lock_of = |flow: &Flow| {
        let res = resolve(&reg, flow, &[]).unwrap();
        let hashes = step_hashes(&reg, flow, &res, &[0]).unwrap();
        config_lock(&reg, flow, &[0], &res, &hashes, &id).unwrap()
    };
    let named = Flow::parse(
        &step_text(
            "synthesize",
            "word(memory_share,memory_map,retype_array_reg,flatten_array_reg,sroa,split_hold_runs,ff_extract,width_reduce,gvn,canonicalize{undef=false},expand_array_get,expand_shiftx,predecode,refine_undef,csa_merge,expand_mul,legalize_booth,lower),bit(port_constants,inline,legalize_dff,seq_constprop,scorr,dce,expand_xor,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,fx,balance,rewrite,refactor,balance,rewrite,rewrite{zeros=true},balance,refactor{zeros=true},rewrite{zeros=true},balance,resub{k=6,n=2},fraig,dc2,balance,late_cofactor,relax_area,clock_gating,tree_arrival,datapath,techmap),netlist(uniquify,remap_timing,insert_ties,buffer_trial)",
        ),
        "f",
        &reg,
    )
    .unwrap();
    assert_eq!(non_default_pipeline(&named.steps[0]), None);
    let lock = lock_of(&named);
    assert_eq!(lock.steps["s"].pipeline, None);
    assert!(
        !serde_json::to_string(&lock.steps["s"])
            .unwrap()
            .contains("pipeline")
    );
    let other = Flow::parse(
        &step_text(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)",
        ),
        "f",
        &reg,
    )
    .unwrap();
    assert_eq!(
        non_default_pipeline(&other.steps[0]).as_deref(),
        Some(
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)"
        )
    );
    assert_eq!(
        lock_of(&other).steps["s"].pipeline.as_deref(),
        Some(
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(seq_constprop,scorr,dce,clock_gating{min_width=2},techmap)"
        )
    );
}

#[test]
fn the_facts_of_the_default_pipeline_are_those_of_the_command() {
    let reg = reg();
    for host in crate::passes::pipelines() {
        let meta = reg.command(host.command).unwrap().meta();
        // A command with stages keeps its own contract; each stage is checked in `finish`.
        if !host.stage.is_empty() {
            continue;
        }
        let c = check(
            &reg,
            "s",
            host.command,
            &default_text(host.command, &json!({})).unwrap(),
        )
        .unwrap();
        let d = c.facts(&meta.prologue, &meta.epilogue);
        let set = |l: &[Fact]| l.iter().copied().collect::<FactSet>();
        assert_eq!(d.requires, set(meta.requires), "{}", host.command);
        assert_eq!(d.provides, set(meta.provides), "{}", host.command);
        assert_eq!(d.invalidates, set(meta.invalidates), "{}", host.command);
    }
}

#[test]
fn the_facts_of_a_step_are_the_walk_over_the_passes_it_names() {
    let reg = reg();
    // A command with stages keeps its own contract whatever the text names.
    let flow = Flow::parse(
        &step_text(
            "synthesize",
            "word(retype_array_reg,width_reduce,gvn,canonicalize,lower),bit(dce,techmap)",
        ),
        "f.toml",
        &reg,
    )
    .unwrap();
    let e = crate::contract::apply(&reg, &flow.steps[0], FactSet::new()).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0701");
    // The prologue of `elaborate` provides `word` before its passes, so `word(...)` of
    // passes that need `word` is satisfied by the step alone.
    let flow = Flow::parse(&step_text("elaborate", "word(gvn)"), "f.toml", &reg).unwrap();
    let mut rtl = FactSet::new();
    rtl.insert(Fact::Rtl);
    let after = crate::contract::apply(&reg, &flow.steps[0], rtl);
    assert!(after.is_ok_and(|f| f.contains(Fact::Word)));
}

const REPEATED: PassMeta = PassMeta::new("p", "a repeatable pass", IrKind::Bit)
    .with_options(&[("opt", "a.b")])
    .with_repeatable();

const ONCE: PassMeta = PassMeta::new("p", "a pass", IrKind::Bit).with_options(&[("opt", "a.b")]);

#[test]
fn options_bind_to_the_pass_they_are_written_on_when_a_repeatable_pass_is_named_twice() {
    let pipeline = Pipeline::parse("bit(p,p{opt=3})").unwrap();
    let specs = pipeline.passes();
    assert_eq!(specs.len(), 2);
    let plan = plan_of(&[&REPEATED, &REPEATED], &specs);
    assert_eq!(plan.passes[0].options, vec![]);
    assert_eq!(
        plan.passes[1].options,
        vec![("a.b".to_owned(), KnobValue::Int(3))]
    );
    let base = KnobValues::new();
    assert!(!plan.values_at(0, &base).is_given("a.b"));
    assert!(plan.values_at(1, &base).is_given("a.b"));
    assert_eq!((plan.occurrence(0), plan.occurrence(1)), (0, 1));
}

#[test]
fn only_a_repeatable_pass_may_be_named_twice() {
    assert!(check_twice("s", &[&REPEATED, &REPEATED]).is_none());
    let d = check_twice("s", &[&ONCE, &ONCE]).unwrap();
    assert_eq!(d.code().as_str(), "APP0118");
    assert_eq!(d.message, "pipeline of step `s` names pass `p` twice");
}
