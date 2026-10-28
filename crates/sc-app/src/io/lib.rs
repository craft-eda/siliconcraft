//! `lib.load`: loads compiled libraries into the design.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::LibSet;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::blake3_text;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(LibLoadCmd));
}

/// The parameters of `lib.load`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibLoadParams {
    /// The name of the corner the libraries are for.
    pub corner: String,
    /// The compiled library files, in `LibCellId` order.
    pub sclib: Vec<String>,
}

/// The output of `lib.load`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LibLoaded {
    /// The name of the corner.
    pub corner: String,
    /// The number of library cells in the set.
    pub cells: u32,
    /// The identity of each library, `blake3:<hex>`, in load order.
    pub libraries: Vec<String>,
}

struct LibLoadCmd;

impl Command<Ctx> for LibLoadCmd {
    type Params = LibLoadParams;
    type Output = LibLoaded;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "lib.load",
            "Load compiled libraries for one corner",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["sclib"],
        )
        .with_description(
            "Loads compiled libraries (`.sclib` files) for one corner into the design. After it the design has masters with sizes, pins and timing, and the fact `library` holds.\n\n\
            The design takes one library set. A second load is an error. The files are listed in cell ID order, and the cells of two libraries must not share a name.\n\n\
            Every command that reads a netlist, a floorplan or a placement needs the library first.",
        )
        .with_examples(const { &[
            Example::command("Load the library built by `lib.build`", "lib load --corner tt --sclib out/help/hd.sclib"),
        ]})
        .with_see_also(&["lib.build", "io.read_verilog"])
        .with_diagnostics(&["DB0201", "DB0202", "DB0203", "DB0205", "DB0206", "SCL0001", "SCL0002", "SCL0004"])
        .with_undoable(true)
        .with_facts(&[], &[Fact::Library], &[])
        .with_plain_strings(&["corner"])
    }

    fn run(&self, ctx: &mut Ctx, p: LibLoadParams) -> Result<LibLoaded, Diagnostic> {
        let set = LibSet::load(&p.corner, &p.sclib)?;
        let out = LibLoaded {
            corner: p.corner,
            cells: set.cell_count(),
            libraries: set.libs.iter().map(|l| blake3_text(l.digest)).collect(),
        };
        let mut t = ctx.db.begin();
        t.set_libs(set)?;
        let _ = t.commit("lib.load");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_db::MasterRef;
    use sc_kernel::Ctx;
    use sc_libbuild::LibFitKnobs;
    use serde_json::json;

    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(
        reg: &Registry,
        id: &str,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// Builds sky130 into `out` and returns the digest of the library.
    fn build_sky130(reg: &Registry, ctx: &mut Ctx, out: &str) -> String {
        let dir = sc_io::testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let p = json!({
            "liberty": dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": dir.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        let built = run(reg, "lib.build", ctx, p).unwrap();
        built["digest"].as_str().unwrap().to_owned()
    }

    #[test]
    fn lib_load_contract() {
        let reg = standard();
        let m = reg.command("lib.load").unwrap().meta();
        assert_eq!(m.inputs, ["sclib"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.provides, [sc_api::fact::Fact::Library]);
        assert!(m.requires.is_empty() && m.invalidates.is_empty());
        assert!(m.undoable);
        assert_eq!(m.kind, sc_api::command::CommandKind::Mutation);
    }

    #[test]
    fn lib_load_sky130() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("hd.sclib").display().to_string();
        let mut ctx = ctx();
        let digest = build_sky130(&reg, &mut ctx, &out);
        let r = run(
            &reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": [out]}),
        )
        .unwrap();
        assert_eq!(r["corner"], "tt");
        assert_eq!(r["cells"], 437);
        assert_eq!(r["libraries"], json!([digest]));
        let snap = ctx.db.snapshot();
        let libs = snap.design.libs.as_ref().unwrap();
        let cell = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
        drop(snap);
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        t.add_inst("u0", top, MasterRef::LibCell(cell)).unwrap();
        let _ = t.commit("inst");
    }

    #[test]
    fn lib_load_twice_is_db0205() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("hd.sclib").display().to_string();
        let mut ctx = ctx();
        build_sky130(&reg, &mut ctx, &out);
        let p = json!({"corner": "tt", "sclib": [out]});
        run(&reg, "lib.load", &mut ctx, p.clone()).unwrap();
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0205");
    }

    #[test]
    fn lib_load_missing_file_is_db0206() {
        let reg = standard();
        let mut ctx = ctx();
        let p = json!({"corner": "tt", "sclib": ["/nonexistent/x.sclib"]});
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0206");
        assert!(ctx.db.snapshot().design.libs.is_none());
    }

    #[test]
    fn lib_load_no_files_is_db0204() {
        let reg = standard();
        let mut ctx = ctx();
        let e = run(
            &reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": []}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "DB0204");
    }

    #[test]
    fn lib_load_rejects_unknown_param() {
        let reg = standard();
        let mut ctx = ctx();
        let p = json!({"corner": "tt", "sclib": [], "x": 1});
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }
}
