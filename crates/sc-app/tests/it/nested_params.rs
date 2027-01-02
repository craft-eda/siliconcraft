//! Nested file params (`design.sdc`, `libs[].path`, `dumps[].path`) in `inputs` and
//! `outputs`: the step hash, resume and the producer rule through a whole run, and the
//! registry refusing a nested string that is not classified.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use crate::common;

use std::path::{Path, PathBuf};

use common::{opts, registry_with};

use craft_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::run::{Invocation, execute};
use sc_app::session::RunReport;
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct Design {
    sdc: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Lib {
    path: String,
}

#[derive(Deserialize, JsonSchema)]
struct BundleParams {
    /// The design.
    design: Option<Design>,
    /// The libraries.
    libs: Vec<Lib>,
}

fn size(path: &str) -> Result<u64, Diagnostic> {
    let bytes = std::fs::read(path)
        .map_err(|e| Diagnostic::new(craft_format::IO0002, format!("cannot read `{path}`: {e}")))?;
    Ok(u64::try_from(bytes.len()).unwrap())
}

/// Reads the nested files and returns their total size.
struct Bundle;

impl Command<Ctx> for Bundle {
    type Params = BundleParams;
    type Output = u64;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.bundle",
            "Reads nested files.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["design.sdc", "libs[].path"],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, p: BundleParams) -> Result<u64, Diagnostic> {
        let mut total = 0;
        for path in p
            .design
            .and_then(|d| d.sdc)
            .iter()
            .chain(p.libs.iter().map(|l| &l.path))
        {
            total += size(path)?;
        }
        Ok(total)
    }
}

#[derive(Deserialize, JsonSchema)]
struct Dump {
    path: String,
}

#[derive(Deserialize, JsonSchema)]
struct MakeParams {
    /// The dumps.
    dumps: Vec<Dump>,
}

/// Writes the nested output files.
struct Make;

impl Command<Ctx> for Make {
    type Params = MakeParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.make",
            "Writes nested files.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
        .with_outputs(&["dumps[].path"])
    }

    fn run(&self, _: &mut Ctx, p: MakeParams) -> Result<(), Diagnostic> {
        for d in &p.dumps {
            std::fs::write(&d.path, b"made").map_err(|e| {
                Diagnostic::new(
                    craft_format::IO0002,
                    format!("cannot write `{}`: {e}", d.path),
                )
            })?;
        }
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
struct Loose {
    note: String,
}

#[derive(Deserialize, JsonSchema)]
struct LooseParams {
    inner: Loose,
}

/// A command that forgot to classify a nested string.
struct Forgetful;

impl Command<Ctx> for Forgetful {
    type Params = LooseParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "t.forgetful",
            "Has an unclassified nested string.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }

    fn run(&self, _: &mut Ctx, p: LooseParams) -> Result<(), Diagnostic> {
        drop(p.inner.note);
        Ok(())
    }
}

fn go(
    root: &Path,
    name: &str,
    flow: &str,
    from: Option<&str>,
    input: Option<&str>,
) -> Result<RunReport, Diagnostic> {
    let reg = registry_with(|r| {
        r.add(Box::new(Bundle));
        r.add(Box::new(Make));
    });
    let mut opts = opts();
    opts.from = from.map(str::to_owned);
    execute(
        reg.clone(),
        Invocation {
            flow: Flow::parse(flow, "flow.toml", &reg)?,
            opts,
            run_dir: Some(root.join(name)),
            input_run: input.map(|i| root.join(i)),
            sarif: None,
            notes: Vec::new(),
        },
    )
}

fn path(root: &Path, name: &str) -> PathBuf {
    root.join(name)
}

fn bundle_flow(sdc: &Path, lib: &Path) -> String {
    format!(
        "[[step]]\npath = \"first\"\ncommand = \"t.bundle\"\n\
         params = {{ design = {{ sdc = {:?} }}, libs = [{{ path = {:?} }}] }}\n\
         [[step]]\npath = \"second\"\ncommand = \"t.bundle\"\nparams = {{ libs = [] }}\n",
        sdc.to_str().unwrap(),
        lib.to_str().unwrap()
    )
}

#[test]
fn resume_refuses_changed_nested_input_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (sdc, lib) = (path(root, "a.sdc"), path(root, "a.lib"));
    std::fs::write(&sdc, b"sdc1").unwrap();
    std::fs::write(&lib, b"lib1").unwrap();
    let flow = bundle_flow(&sdc, &lib);
    assert!(go(root, "a", &flow, None, None).unwrap().ok);
    assert!(go(root, "ok", &flow, Some("second"), Some("a")).unwrap().ok);
    // Each nested file, on its own, makes the stored checkpoint stale.
    for (k, file) in [&sdc, &lib].into_iter().enumerate() {
        std::fs::write(file, b"changed").unwrap();
        let name = format!("stale{k}");
        let e = go(root, &name, &flow, Some("second"), Some("a")).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0602", "{}", file.display());
        assert!(!root.join(&name).exists());
        std::fs::write(file, if k == 0 { b"sdc1".as_slice() } else { b"lib1" }).unwrap();
    }
    assert!(
        go(root, "back", &flow, Some("second"), Some("a"))
            .unwrap()
            .ok
    );
}

#[test]
fn nested_output_feeds_a_later_reader() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let made = path(root, "made.lib");
    let flow = format!(
        "[[step]]\npath = \"make\"\ncommand = \"t.make\"\nparams = {{ dumps = [{{ path = {0:?} }}] }}\n\
         [[step]]\npath = \"use\"\ncommand = \"t.bundle\"\nparams = {{ libs = [{{ path = {0:?} }}] }}\n",
        made.to_str().unwrap()
    );
    // `made.lib` does not exist yet: `use` reads what `make` writes, so it is not digested.
    assert!(!made.exists());
    assert!(go(root, "a", &flow, None, None).unwrap().ok);
    assert!(made.exists());
    // Another step off the chain that writes the same nested path is refused (`APP0303`).
    let twice = format!(
        "{flow}[[step]]\npath = \"other\"\ncommand = \"t.make\"\nafter = \"make\"\n\
         params = {{ dumps = [{{ path = {:?} }}] }}\n",
        made.to_str().unwrap()
    );
    let e = go(root, "b", &twice, None, None).unwrap_err();
    assert_eq!(e.code().as_str(), "APP0303", "{}", e.message);
    assert!(e.message.contains("`other`"), "{}", e.message);
}

#[test]
fn unclassified_nested_string_is_refused() {
    let mut r = Registry::new();
    r.add(Box::new(Forgetful));
    let e = r.finish().err().unwrap();
    assert_eq!(e.code().as_str(), "APP0018");
    assert!(
        e.message.contains("`t.forgetful`") && e.message.contains("`inner.note`"),
        "{}",
        e.message
    );
}

/// The step creates the missing parent folders of every declared output file before the command
/// runs, so a writer never fails on a missing folder; a parent that is a file is `APP0506`.
#[test]
fn a_step_creates_the_folders_of_its_output_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (a, b) = (root.join("x/y/a.txt"), root.join("z/b.txt"));
    let flow = format!(
        "[[step]]\npath = \"make\"\ncommand = \"t.make\"\n\
         params = {{ dumps = [{{ path = {:?} }}, {{ path = {:?} }}] }}\n",
        a.to_str().unwrap(),
        b.to_str().unwrap()
    );
    let report = go(root, "run", &flow, None, None).unwrap();
    assert!(report.ok, "{report:?}");
    assert_eq!(std::fs::read(&a).unwrap(), b"made");
    assert_eq!(std::fs::read(&b).unwrap(), b"made");

    std::fs::write(root.join("file"), b"").unwrap();
    let c = root.join("file/c.txt");
    let flow = format!(
        "[[step]]\npath = \"make\"\ncommand = \"t.make\"\n\
         params = {{ dumps = [{{ path = {:?} }}] }}\n",
        c.to_str().unwrap()
    );
    let report = go(root, "bad", &flow, None, None).unwrap();
    assert!(!report.ok);
    let events = std::fs::read_to_string(root.join("bad/events.jsonl")).unwrap();
    assert!(
        events.contains("APP0506") && events.contains("file/c.txt"),
        "{events}"
    );
    assert!(!events.contains("IO0002"), "{events}");
}
