//! The PPA goals of the project (`bench/reference/ppa-goals.toml`), read for the benchmark data.
//!
//! The goals are set by the maintainer of the project for the fully routed design; they are not
//! measured. The file is read into `benchmarks.json` (`ppa_goals`), and the benchmark pages put them
//! next to the latest routed result of our flow. Every design id must be a variant of the corpus
//! manifest, a design is listed once (a TOML table cannot repeat), the values are finite and above
//! zero, and an unknown key is an error.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::pulp::set::MANIFEST;

/// The goals file, relative to the workspace root.
pub(crate) const GOALS_FILE: &str = "bench/reference/ppa-goals.toml";

/// One point of a design: the clock period and the area and power at it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Point {
    pub period_ns: f64,
    pub area_mm2: f64,
    pub power_mw: f64,
}

/// The two points of one design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Goal {
    /// The goal for area.
    pub area: Point,
    /// The goal for timing.
    pub timing: Point,
}

/// The ids of the variants of the manifest; the rest of each entry is read by its own reader.
#[derive(Deserialize)]
struct Ids {
    variant: Vec<Id>,
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

/// The file: the stage, library and corner once, and one entry per design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Goals {
    pub stage: String,
    pub library: String,
    pub corner: String,
    /// The activity of an input port in the power goals, in transitions per cycle of the fastest
    /// clock.
    pub power_input_activity: f64,
    /// What the power goals say about memories.
    pub power_memories: String,
    pub design: BTreeMap<String, Goal>,
}

impl Goals {
    /// Parses the text and checks the values.
    pub(crate) fn parse(text: &str) -> Result<Goals> {
        let g: Goals = toml::from_str(text).context("parsing the PPA goals")?;
        if !g.power_input_activity.is_finite() || g.power_input_activity <= 0.0 {
            bail!(
                "ppa-goals.toml: power_input_activity is {}, not a positive number",
                g.power_input_activity
            );
        }
        if g.power_memories.trim().is_empty() {
            bail!("ppa-goals.toml: power_memories is empty");
        }
        for (id, goal) in &g.design {
            for (name, p) in [("area", &goal.area), ("timing", &goal.timing)] {
                for (key, v) in [
                    ("period_ns", p.period_ns),
                    ("area_mm2", p.area_mm2),
                    ("power_mw", p.power_mw),
                ] {
                    if !v.is_finite() || v <= 0.0 {
                        bail!("ppa-goals.toml: {id}: {name}.{key} is {v}, not a positive number");
                    }
                }
            }
        }
        Ok(g)
    }

    /// Requires every design to be a variant of the manifest text.
    pub(crate) fn check_ids(&self, manifest: &str) -> Result<()> {
        let m: Ids = toml::from_str(manifest).context("reading the variants of the manifest")?;
        for id in self.design.keys() {
            if !m.variant.iter().any(|v| &v.id == id) {
                bail!("ppa-goals.toml: {id} is not a variant of {MANIFEST}");
            }
        }
        Ok(())
    }

    /// Reads and checks the file under `root`.
    pub(crate) fn load(root: &Path) -> Result<Goals> {
        let read = |rel: &str| {
            std::fs::read_to_string(root.join(rel)).with_context(|| format!("cannot read {rel}"))
        };
        let g = Goals::parse(&read(GOALS_FILE)?).with_context(|| GOALS_FILE.to_owned())?;
        g.check_ids(&read(MANIFEST)?)?;
        Ok(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "stage = \"routed\"\nlibrary = \"l\"\ncorner = \"c\"\npower_input_activity = 0.1\npower_memories = \"none\"\n";
    const ONE: &str = "[design.\"ibex.minimal\"]\narea = { period_ns = 13.0, area_mm2 = 0.098, power_mw = 1.85 }\ntiming = { period_ns = 5.285, area_mm2 = 0.123, power_mw = 5.0 }\n";

    fn text(body: &str) -> String {
        format!("{HEAD}\n{body}")
    }

    fn error(body: &str) -> String {
        format!("{:#}", Goals::parse(&text(body)).unwrap_err())
    }

    #[test]
    fn a_design_is_read_with_both_points() {
        let g = Goals::parse(&text(ONE)).unwrap();
        let d = &g.design["ibex.minimal"];
        assert_eq!(d.area.period_ns, 13.0);
        assert_eq!(d.timing.area_mm2, 0.123);
        assert_eq!(d.timing.power_mw, 5.0);
    }

    #[test]
    fn a_value_that_is_not_positive_and_finite_is_refused() {
        for bad in ["0.0", "-1.0", "nan", "inf"] {
            let body = ONE.replace("power_mw = 1.85", &format!("power_mw = {bad}"));
            let e = error(&body);
            assert!(e.contains("ibex.minimal: area.power_mw"), "{bad}: {e}");
        }
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let e = error(&ONE.replace("area_mm2 = 0.098", "area_mm2 = 0.098, extra = 1"));
        assert!(e.contains("extra"), "{e}");
        assert!(Goals::parse(&format!("{HEAD}other = 1\n{ONE}")).is_err());
    }

    #[test]
    fn a_missing_point_or_value_is_refused() {
        let e = error(
            "[design.\"ibex.minimal\"]\narea = { period_ns = 1.0, area_mm2 = 1.0, power_mw = 1.0 }\n",
        );
        assert!(e.contains("timing"), "{e}");
        let e = error(&ONE.replace(", power_mw = 1.85", ""));
        assert!(e.contains("power_mw"), "{e}");
    }

    #[test]
    fn the_power_conditions_are_required_and_checked() {
        let no_activity = HEAD.replace("power_input_activity = 0.1\n", "");
        assert!(Goals::parse(&format!("{no_activity}{ONE}")).is_err());
        let zero = HEAD.replace("= 0.1", "= 0.0");
        let e = format!("{:#}", Goals::parse(&format!("{zero}{ONE}")).unwrap_err());
        assert!(e.contains("power_input_activity is 0"), "{e}");
        let blank = HEAD.replace("\"none\"", "\" \"");
        let e = format!("{:#}", Goals::parse(&format!("{blank}{ONE}")).unwrap_err());
        assert!(e.contains("power_memories is empty"), "{e}");
    }

    #[test]
    fn a_design_listed_twice_is_refused() {
        assert!(Goals::parse(&text(&format!("{ONE}{ONE}"))).is_err());
    }

    #[test]
    fn a_design_that_is_no_variant_is_refused() {
        let manifest = "[[variant]]\nid = \"ibex.minimal\"\n";
        let g = Goals::parse(&text(&ONE.replace("ibex.minimal", "ibex.nothing"))).unwrap();
        let e = format!("{:#}", g.check_ids(manifest).unwrap_err());
        assert!(e.contains("ibex.nothing is not a variant"), "{e}");
    }

    #[test]
    fn the_file_of_the_repository_is_valid() {
        let root = std::env::var_os("CARGO_MANIFEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap();
        let root = root.parent().unwrap();
        let g = Goals::load(root).unwrap();
        assert_eq!(g.design.len(), 20);
        assert_eq!(g.power_input_activity, 0.1);
        assert_eq!(g.design["ibex.minimal"].timing.period_ns, 5.285);
        assert_eq!(g.design["gemmini.rocket16x16"].area.area_mm2, 149.22);
    }
}
