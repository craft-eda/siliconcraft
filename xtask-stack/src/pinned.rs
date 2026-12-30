//! The pinned gate-level designs of `bench/designs.toml`.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::pulp::kit_table::ManifestRef;

/// A clock the SDC of a pinned design creates.
#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Clock {
    pub name: String,
    pub port: String,
    pub period_ns: f64,
}

/// The pin of the RTL of a pinned design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    dead_code,
    reason = "the entry is parsed whole; a test reads some fields and the rest is the pin of the source"
)]
pub struct SourcePin {
    pub repository: String,
    pub commit: String,
    /// The nix file that fetches it; it holds the same commit.
    pub nix: String,
    pub env: String,
    pub licence: String,
}

/// One entry of `bench/designs.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    dead_code,
    reason = "the entry is parsed whole; a test reads some fields and the rest is the pin of the source"
)]
pub struct Pinned {
    pub name: String,
    pub top: String,
    pub manifest: Option<ManifestRef>,
    /// The entry of the frontend corpus that runs the design through `read` and
    /// `elaborate` (`cargo xtask frontend corpus`). Its sources, top and parameters are
    /// those of the reference synthesis; a test checks it.
    pub frontend: Option<ManifestRef>,
    pub source: SourcePin,
    pub parameters: Vec<String>,
    pub sdc: String,
    pub clocks: Vec<Clock>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinnedFile {
    pub(crate) design: Vec<Pinned>,
}

/// The list of the pinned designs, relative to the workspace root.
pub(crate) const PINNED: &str = "bench/designs.toml";

/// The designs of `bench/designs.toml`.
///
/// # Errors
/// A file that cannot be read or parsed.
pub fn pinned_designs(root: &Path) -> Result<Vec<Pinned>> {
    let listed: PinnedFile = toml::from_str(
        &std::fs::read_to_string(root.join(PINNED))
            .with_context(|| format!("cannot read {PINNED}"))?,
    )
    .with_context(|| format!("bad {PINNED}"))?;
    Ok(listed.design)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulp::kit_table::{CONFIG, Config};
    use anyhow::bail;
    use std::path::PathBuf;

    /// The clocks that an SDC creates with `create_clock -name N -period P [get_ports X]`. `P` is a
    /// number or a `$variable` set by `set variable number`.
    fn sdc_clocks(sdc: &str) -> Result<Vec<Clock>> {
        let mut vars: Vec<(String, f64)> = Vec::new();
        let mut clocks = Vec::new();
        for l in sdc.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            let value = |x: &str| -> Option<f64> {
                match x.strip_prefix('$') {
                    Some(v) => vars.iter().find(|(n, _)| n == v).map(|(_, f)| *f),
                    None => x.parse().ok(),
                }
            };
            if w.first() == Some(&"set")
                && w.len() == 3
                && let Some(f) = value(w[2])
            {
                vars.push((w[1].to_owned(), f));
            } else if w.first() == Some(&"create_clock") {
                let after = |key: &str| w.iter().position(|x| *x == key).and_then(|i| w.get(i + 1));
                let name = after("-name").context("create_clock without -name")?;
                let period = after("-period")
                    .and_then(|x| value(x))
                    .with_context(|| format!("create_clock {name}: no numeric -period"))?;
                let port = after("get_ports]")
                    .or_else(|| w.last())
                    .map(|x| x.trim_matches(|c| c == ']' || c == '{' || c == '}'))
                    .context("create_clock without a port")?;
                let port = w
                    .iter()
                    .position(|x| x.starts_with("[get_ports"))
                    .and_then(|i| w.get(i + 1))
                    .map_or(port, |x| {
                        x.trim_matches(|c| c == ']' || c == '{' || c == '}')
                    });
                clocks.push(Clock {
                    name: (*name).to_owned(),
                    port: port.to_owned(),
                    period_ns: period,
                });
            }
        }
        Ok(clocks)
    }

    /// Checks an entry of `bench/designs.toml` against the files it names: the clocks of the SDC,
    /// the commit of the nix file, the top and the parameters of the synthesis entry, and the `abc`
    /// delay target, which is the shortest clock period.
    fn check_listed(root: &Path, d: &Pinned, cfg: &Config) -> Result<()> {
        let name = &d.name;
        let sdc = std::fs::read_to_string(root.join(&d.sdc))
            .with_context(|| format!("{name}: cannot read {}", d.sdc))?;
        if sdc_clocks(&sdc)? != d.clocks {
            bail!("{name}: the clocks of the SDC differ from {PINNED}");
        }
        let nix = std::fs::read_to_string(root.join(&d.source.nix))
            .with_context(|| format!("{name}: cannot read {}", d.source.nix))?;
        if crate::sc_tools::nix_rev(&nix) != Some(d.source.commit.as_str()) {
            bail!(
                "{name}: the pin {} is not the commit of {}",
                d.source.commit,
                d.source.nix
            );
        }
        let s = cfg
            .design
            .get(name)
            .with_context(|| format!("{CONFIG}: no design `{name}`"))?;
        if s.top != d.top {
            bail!(
                "{name}: top `{}` in {CONFIG}, `{}` in {PINNED}",
                s.top,
                d.top
            );
        }
        if s.reset.is_empty() {
            bail!("{name}: no reset port for the sequential check");
        }
        if s.manifest.as_ref().map(|m| (&m.file, &m.id))
            != d.manifest.as_ref().map(|m| (&m.file, &m.id))
        {
            bail!("{name}: the manifest differs between {CONFIG} and {PINNED}");
        }
        if d.manifest.is_none() && s.parameters != d.parameters {
            bail!("{name}: the parameters differ between {CONFIG} and {PINNED}");
        }
        let Some(f) = &d.frontend else {
            bail!("{name}: no `frontend` entry in {PINNED}");
        };
        let text = std::fs::read_to_string(root.join(&f.file))
            .with_context(|| format!("{name}: cannot read {}", f.file))?;
        let m = crate::corpus::Manifest::parse(&text).with_context(|| f.file.clone())?;
        if !m.design.iter().any(|e| e.id == f.id) {
            bail!("{name}: {} has no design `{}`", f.file, f.id);
        }
        let shortest = d
            .clocks
            .iter()
            .map(|c| c.period_ns)
            .fold(f64::MAX, f64::min);
        let target = f64::from(u32::try_from(s.target_ps).context("abc delay target")?);
        if (target - shortest * 1000.0).abs() > 1e-6 {
            bail!(
                "{name}: the abc delay target is {} ps, the shortest period {shortest} ns",
                s.target_ps
            );
        }
        Ok(())
    }

    fn listed() -> Vec<Pinned> {
        pinned_designs(&workspace()).unwrap()
    }

    fn workspace() -> PathBuf {
        crate::xtask_dir().join("..")
    }

    #[test]
    fn sdc_clocks_resolve_variables_and_ports() {
        let s = "set p 2.5\ncreate_clock -name a -period $p [get_ports a_i]\n\
                 create_clock -name b -period 4 [get_ports {b_i}]\n";
        assert_eq!(
            sdc_clocks(s).unwrap(),
            [
                Clock {
                    name: "a".into(),
                    port: "a_i".into(),
                    period_ns: 2.5
                },
                Clock {
                    name: "b".into(),
                    port: "b_i".into(),
                    period_ns: 4.0
                },
            ]
        );
        assert!(sdc_clocks("create_clock -name a -period $nope [get_ports x]\n").is_err());
    }

    #[test]
    fn the_listed_designs_match_their_sdc_sources_and_synthesis_inputs() {
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(workspace().join(CONFIG)).unwrap()).unwrap();
        let all = listed();
        assert_eq!(all.len(), 2);
        for d in &all {
            check_listed(&workspace(), d, &cfg).unwrap();
        }
    }

    #[test]
    fn a_wrong_period_or_target_is_found() {
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(workspace().join(CONFIG)).unwrap()).unwrap();
        let mut d = listed().remove(1);
        d.clocks[0].period_ns += 0.1;
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("clocks of the SDC"), "{e}");
        let mut d = listed().remove(1);
        d.source.commit.push('0');
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("pin"), "{e}");
        let mut cfg = cfg;
        cfg.design.get_mut("cdc-fifo-gray").unwrap().target_ps += 1;
        let d = listed().remove(1);
        let e = check_listed(&workspace(), &d, &cfg)
            .unwrap_err()
            .to_string();
        assert!(e.contains("shortest period"), "{e}");
    }
}
