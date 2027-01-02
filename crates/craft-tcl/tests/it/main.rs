//! The Tcl front end of flow scripts, on the test commands of `sc-app`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    clippy::assert_is_empty,
    clippy::redundant_closure_for_method_calls,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

// The test commands and helpers of the `sc-app` integration tests: the fixture of the core.
#[path = "../../../sc-app/tests/it/common/mod.rs"]
mod common;

mod coverage;
mod errors;
mod flows;
mod glob;
mod knobs;
mod order;
mod sandbox;
mod values;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use craft_tcl::{StackUse, TclLimits};
use sc_app::Registry;
use sc_app::script::{ScriptInvocation, ScriptLimits, ScriptReport};
use sc_app::session::CancelHandle;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a test run gives.
pub struct Ran {
    pub report: ScriptReport,
    pub used: StackUse,
    /// The run directory, if the run has one.
    pub run_dir: Option<PathBuf>,
}

impl Ran {
    /// The code of the error that ended the script.
    pub fn code(&self) -> Option<&str> {
        self.report.error.as_ref().map(|e| e.code())
    }

    /// The steps that ran, by path.
    pub fn steps(&self) -> Vec<&str> {
        self.report
            .report
            .steps
            .iter()
            .map(|(p, _)| p.as_str())
            .collect()
    }

    /// The text of `events.jsonl`.
    pub fn events(&self) -> String {
        std::fs::read_to_string(self.run_dir.as_ref().unwrap().join("events.jsonl")).unwrap()
    }

    /// The lines the script printed (`APP1316`), in order.
    pub fn printed(&self) -> Vec<String> {
        self.events()
            .lines()
            .filter_map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).ok()?;
                let d = v.get("diagnostic")?;
                (d["code"] == "APP1316").then(|| d["message"].as_str().unwrap().to_owned())
            })
            .collect()
    }
}

/// Writes `text` as `flow.tcl` in `dir`.
pub fn script(dir: &Path, text: &str) -> PathBuf {
    let p = dir.join("flow.tcl");
    std::fs::write(&p, text).unwrap();
    p
}

/// Runs the script file `file` with a run directory `dir/run`.
pub fn run_file(
    reg: Arc<Registry>,
    file: &Path,
    run: &Path,
    limits: ScriptLimits,
    tcl: TclLimits,
    cancel: CancelHandle,
) -> Ran {
    let inv = ScriptInvocation {
        script: file.to_path_buf(),
        libraries: Vec::new(),
        opts: common::opts(),
        run_dir: Some(run.to_path_buf()),
        sarif: None,
        notes: Vec::new(),
        limits,
    };
    let (report, used) = craft_tcl::execute(reg, inv, Vec::new, Vec::new(), cancel, tcl).unwrap();
    Ran {
        report,
        used,
        run_dir: Some(run.to_path_buf()),
    }
}

/// Runs `text` as a Tcl script with `reg`, its run directory `dir/<run>`.
pub fn run_tcl(reg: Arc<Registry>, dir: &Path, run: &str, text: &str) -> Ran {
    let file = script(dir, text);
    run_file(
        reg,
        &file,
        &dir.join(run),
        ScriptLimits::default(),
        TclLimits::default(),
        CancelHandle::default(),
    )
}

pub fn meta(id: &'static str) -> CommandMeta {
    CommandMeta::new(
        id,
        "A test command.",
        CommandKind::Mutation,
        Stability::Experimental,
        &[],
        &[],
    )
    .with_stub_help()
}

/// The parameters of `t.echo`.
#[derive(Deserialize, JsonSchema)]
pub struct EchoParams {
    /// Numbers.
    nums: Vec<f64>,
    /// Words.
    words: Vec<String>,
    /// An integer.
    n: i64,
    /// A flag.
    #[serde(default)]
    flag: bool,
}

/// The nested part of the output of `t.echo`.
#[derive(Serialize, JsonSchema)]
pub struct Inner {
    words: Vec<String>,
    nums: Vec<f64>,
    half: f64,
}

/// The output of `t.echo`: its parameters, nested, with the fields out of name order.
#[derive(Serialize, JsonSchema)]
pub struct EchoOut {
    n: i64,
    flag: bool,
    inner: Inner,
    none: Option<i64>,
}

/// Gives its parameters back, nested.
struct Echo;

impl Command<Ctx> for Echo {
    type Params = EchoParams;
    type Output = EchoOut;

    fn meta(&self) -> CommandMeta {
        meta("t.echo").with_plain_strings(&["words"])
    }

    fn run(&self, _: &mut Ctx, p: EchoParams) -> Result<EchoOut, Diagnostic> {
        Ok(EchoOut {
            n: p.n,
            flag: p.flag,
            inner: Inner {
                half: f64::from(i32::try_from(p.n).unwrap_or(0)) / 2.0,
                words: p.words,
                nums: p.nums,
            },
            none: None,
        })
    }
}

/// The use of a net of `t.nets`.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Use {
    /// Power.
    Power,
    /// Ground.
    Ground,
}

/// One net of `t.nets`.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetItem {
    /// The name.
    name: String,
    /// The use.
    #[serde(rename = "use")]
    use_: Use,
    /// Pin patterns.
    pins: Vec<String>,
    /// A weight.
    weight: Option<f64>,
}

/// The parameters of `t.nets`.
#[derive(Deserialize, JsonSchema)]
pub struct NetsParams {
    /// The nets.
    nets: Vec<NetItem>,
}

/// Gives its list of objects back.
struct Nets;

impl Command<Ctx> for Nets {
    type Params = NetsParams;
    type Output = Vec<NetItem>;

    fn meta(&self) -> CommandMeta {
        meta("t.nets").with_plain_strings(&["nets[].name", "nets[].pins"])
    }

    fn run(&self, _: &mut Ctx, p: NetsParams) -> Result<Vec<NetItem>, Diagnostic> {
        Ok(p.nets)
    }
}

/// Requests the cancel of the run.
struct CancelNow(CancelHandle);

impl Command<Ctx> for CancelNow {
    type Params = common::NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.cancel")
    }

    fn run(&self, _: &mut Ctx, _: common::NoParams) -> Result<(), Diagnostic> {
        self.0.request();
        Ok(())
    }
}

/// The test registry with `t.echo`, `t.nets` and `t.cancel` (which cancels `cancel`).
pub fn registry(cancel: &CancelHandle) -> Arc<Registry> {
    let cancel = cancel.clone();
    common::registry_with(move |r| {
        r.add(Box::new(Echo));
        r.add(Box::new(Nets));
        r.add(Box::new(CancelNow(cancel)));
    })
}
