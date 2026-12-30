//! The text of the timing reports of the benches: the `OpenSTA` script and numbers, and the
//! `summary.txt` of `timing.report`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Endpoint counts of one timer: all endpoints and those with a setup and with a hold slack.
#[derive(Debug, PartialEq, Eq)]
pub struct Counts {
    pub endpoints: u64,
    pub timed_setup: u64,
    pub timed_hold: u64,
}

/// The slacks of one timer in ns, its endpoint counts and its timing diagnostics.
#[derive(Debug, PartialEq)]
pub struct Timing {
    pub setup_worst: f64,
    pub setup_tns: f64,
    pub setup_violators: Option<u64>,
    pub hold_worst: f64,
    pub counts: Counts,
    /// The header lines of the `note[TIM...]` and `warning[TIM...]` diagnostics, once each.
    pub notes: Vec<String>,
}

pub(crate) fn number(line: &str, prefix: &str) -> Option<f64> {
    line.trim().strip_prefix(prefix)?.trim().parse().ok()
}

/// The endpoints of the `report_checks -format end` tables of `OpenSTA`: the number of different
/// endpoints in the setup tables and in the hold tables.
pub(crate) fn sta_timed(text: &str) -> (u64, u64) {
    let mut sets = [BTreeSet::new(), BTreeSet::new()];
    let mut which = None;
    for l in text.lines() {
        if l.starts_with("max_delay/setup") {
            which = Some(0);
        } else if l.starts_with("min_delay/hold") {
            which = Some(1);
        } else if let Some(i) = which
            && (l.trim_end().ends_with("(MET)") || l.trim_end().ends_with("(VIOLATED)"))
            && let Some(pin) = l.split_whitespace().next()
        {
            sets[i].insert(pin.to_owned());
        }
    }
    (sets[0].len() as u64, sets[1].len() as u64)
}

/// The numbers of the `OpenSTA` script: `worst slack max|min`, `tns max`, `ENDPOINTS n` and the
/// end tables.
pub fn parse_sta(text: &str) -> Option<Timing> {
    let find = |prefix: &str| text.lines().find_map(|l| number(l, prefix));
    let (timed_setup, timed_hold) = sta_timed(text);
    Some(Timing {
        setup_worst: find("worst slack max")?,
        setup_tns: find("tns max")?,
        setup_violators: None,
        hold_worst: find("worst slack min")?,
        counts: Counts {
            endpoints: text
                .lines()
                .find_map(|l| l.trim().strip_prefix("ENDPOINTS ")?.parse().ok())?,
            timed_setup,
            timed_hold,
        },
        notes: Vec::new(),
    })
}

/// The `Endpoints:` and `Timed:` lines of `summary.txt`.
pub(crate) fn summary_counts(text: &str) -> Option<Counts> {
    let after = |p: &str| text.lines().find_map(|l| l.trim().strip_prefix(p));
    let endpoints = after("Endpoints:")?.trim().parse().ok()?;
    let timed = after("Timed:")?;
    let part = |key: &str| -> Option<u64> {
        timed
            .split(',')
            .find_map(|x| x.trim().strip_prefix(key)?.trim().parse().ok())
    };
    Some(Counts {
        endpoints,
        timed_setup: part("setup")?,
        timed_hold: part("hold")?,
    })
}

/// The first line of each `note[TIM...]` and `warning[TIM...]` diagnostic of an `siliconcraft` run, once.
pub fn timing_notes(output: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in output.lines() {
        if (l.starts_with("note[TIM") || l.starts_with("warning[TIM")) && !v.iter().any(|x| x == l)
        {
            v.push(l.to_owned());
        }
    }
    v
}

/// The `(total)` rows of `summary.txt` of `timing.report` (ps) as ns.
pub fn parse_summary(text: &str) -> Option<Timing> {
    let mut rows: Vec<(f64, f64, u64)> = Vec::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() == 5 && f[0] == "(total)" && f[1] == "all" {
            rows.push((f[2].parse().ok()?, f[3].parse().ok()?, f[4].parse().ok()?));
        }
    }
    let [setup, hold] = rows[..] else {
        return None;
    };
    Some(Timing {
        setup_worst: setup.0 / 1000.0,
        setup_tns: setup.1 / 1000.0,
        setup_violators: Some(setup.2),
        hold_worst: hold.0 / 1000.0,
        counts: summary_counts(text)?,
        notes: Vec::new(),
    })
}

/// The Tcl script of `OpenSTA`.
pub(crate) fn sta_script(lib: &Path, netlist: &Path, top: &str, sdc: &Path) -> String {
    format!(
        "read_liberty {lib}\nread_verilog {nl}\nlink_design {top}\nread_sdc {sdc}\n\
         report_worst_slack -max -digits 4\nreport_worst_slack -min -digits 4\n\
         report_wns -digits 4\nreport_tns -digits 4\n\
         puts \"ENDPOINTS [llength [sta::endpoints]]\"\n\
         report_checks -path_delay max -group_path_count 1000000 -unique_paths_to_endpoint \
         -format end -digits 3\n\
         report_checks -path_delay min -group_path_count 1000000 -unique_paths_to_endpoint \
         -format end -digits 3\n",
        lib = lib.display(),
        nl = netlist.display(),
        sdc = sdc.display(),
    )
}

/// The `OpenSTA` output lines that are warnings and not in `ALLOWED_STA_WARNINGS`.
pub fn unexpected_warnings(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|l| l.trim_start().starts_with("Warning"))
        .filter(|l| !ALLOWED_STA_WARNINGS.iter().any(|a| l.contains(a)))
        .map(str::to_owned)
        .collect()
}

/// Text of `OpenSTA` warnings that a run may print, each with the reason. None so far.
pub(crate) const ALLOWED_STA_WARNINGS: &[&str] = &[];

/// Runs `OpenSTA` on `script`; any warning outside `ALLOWED_STA_WARNINGS` is an error. The output
/// of both streams is kept in `log`.
pub(crate) fn run_sta(bin: &Path, script: &Path, log: &Path) -> Result<String> {
    let out = Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(log, &text)?;
    if !out.status.success() {
        bail!("OpenSTA exited with {}:\n{text}", out.status);
    }
    let bad = unexpected_warnings(&text);
    if !bad.is_empty() {
        bail!(
            "OpenSTA printed {} unexpected warnings (see {}):\n{}",
            bad.len(),
            log.display(),
            bad.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opensta_numbers_are_read() {
        let t = "worst slack max -0.1509\nworst slack min 0.3312\nwns max -0.1509\n\
                 tns max -7.4192\nENDPOINTS 222\n\
                 max_delay/setup group clk\nEndpoint Required Actual Slack\n----\n\
                 a/D (c)  2.8  2.3  0.5 (MET)\nb/D (c)  2.8  2.9  -0.1 (VIOLATED)\n\
                 a/D (c)  2.8  2.3  0.5 (MET)\n\
                 min_delay/hold group clk\na/D (c)  0.1  0.5  0.4 (MET)\n";
        assert_eq!(
            parse_sta(t),
            Some(Timing {
                setup_worst: -0.1509,
                setup_tns: -7.4192,
                setup_violators: None,
                hold_worst: 0.3312,
                counts: Counts {
                    endpoints: 222,
                    timed_setup: 2,
                    timed_hold: 1
                },
                notes: Vec::new()
            })
        );
        assert_eq!(parse_sta("worst slack max 1\n"), None);
    }

    #[test]
    fn summary_total_rows_are_read_in_ns() {
        let s = "Setup\nGroup Class WNS TNS V\nclk all 1.0 2.0 3\n\
                 (total)  all     -268.7654  -22307.5268          83\n\nHold\n\
                 (total)  all      388.5741      0.0000           0\n\
                 Endpoints: 2653\nTimed: setup 2482, hold 2480\nNot timed: setup 171, hold 173\n";
        let t = parse_summary(s).unwrap();
        assert!((t.setup_worst + 0.268_765_4).abs() < 1e-12, "{t:?}");
        assert!((t.setup_tns + 22.307_526_8).abs() < 1e-12, "{t:?}");
        assert_eq!(t.setup_violators, Some(83));
        assert_eq!(
            t.counts,
            Counts {
                endpoints: 2653,
                timed_setup: 2482,
                timed_hold: 2480
            }
        );
        assert!((t.hold_worst - 0.388_574_1).abs() < 1e-12, "{t:?}");
        assert_eq!(parse_summary("(total)  all  1 2 3\n"), None);
        // Without the counts the summary is rejected, not defaulted.
        assert_eq!(
            parse_summary("(total)  all  1 2 3\n(total)  all  1 2 3\n"),
            None
        );
    }

    #[test]
    fn opensta_warnings_are_found_on_either_stream() {
        let t = "worst slack max 1\nWarning: 1 unannotated\n  Warning: indented\nnot a Warning\n";
        assert_eq!(unexpected_warnings(t).len(), 2);
        assert_eq!(
            unexpected_warnings("worst slack max 1\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn sc_notes_are_kept_once() {
        let o = "step x\nnote[TIM0501]: 5 endpoints\nsrc\nwarning[TIM0502]: latch\nnote[TIM0501]: 5 endpoints\nerror[X]: no\n";
        assert_eq!(
            timing_notes(o),
            ["note[TIM0501]: 5 endpoints", "warning[TIM0502]: latch"]
        );
    }

    #[test]
    fn script_reads_the_sdc_after_linking() {
        let s = sta_script(
            Path::new("/l.lib"),
            Path::new("/n.v"),
            "top",
            Path::new("/c.sdc"),
        );
        let link = s.find("link_design top").unwrap();
        assert!(link < s.find("read_sdc /c.sdc").unwrap());
    }
}
