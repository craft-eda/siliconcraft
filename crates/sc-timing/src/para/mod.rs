//! The parasitics estimator: what the timer tells it about a net (`NetSpec`) in, the wire model
//! of the net out (Steiner tree, RC tree, pi model, Elmore delays).
//!
//! - `cache`: the wire model of a net and the models a timer holds, one per net of its graph.
//! - `estimator`: the store of the models with cursors on the database and the placement
//!   ([`Estimator`]), the positions of pins ([`Placed`]) and the spec fingerprint.
//! - `hypo`: the wire model of a net that is not in the graph (`hypothetical_net`).
//! - `write`: the trees as the model builds them, for a parasitics writer.
//!
//! The module depends on the wire primitives (`wire/`), the packed library and the tree builder,
//! and on no module of the timer (`prop/`, `graph/`, `incr/`, `cons/`, `source/`, `timer.rs`); the
//! test `para_uses_no_timer_module` checks the `use` lines. The timer describes a net in a
//! [`NetSpec`] (pins in its sink order, with their locations, and the sink capacitances) and
//! the estimator never reads the graph, the constraints or the netlist source.

pub mod cache;
pub mod estimator;
pub mod hypo;
pub mod write;

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner};

use crate::types::Rf;
use crate::wire::elmore::{RcTree, elmore};
use crate::wire::pi::{Pi, pi_model};
use crate::wire::unit_rc::UnitRc;
use crate::wire::{Fallback, NetPin, located_pins};

pub use cache::{NetWire, WireModel};
pub use estimator::{DIRTY_LOG_LEN, Estimator, Fingerprint, ParaStats, Placed, fingerprint};
pub use hypo::{HypoPin, hypothetical_net};
pub use write::{NetParasitics, Parasitics, net_parasitics};

/// What the timer tells the estimator about one net that has a wire model.
#[derive(Clone, Debug, PartialEq)]
pub struct NetSpec {
    /// The net name, for messages.
    pub name: String,
    /// The driver, then the sinks in the timer's order: the location (`None` if unplaced), the
    /// pin ID that breaks ties in the tree and the name for messages.
    pub pins: Vec<NetPin>,
    /// The capacitance of each sink by edge at the sinks, in fF, in sink order.
    pub sink_caps: [Vec<f64>; 2],
    /// Whether the net takes the unit RC of the clock network (its driver is a member).
    pub clock_unit: bool,
}

/// What the models of a timer are built with besides the spec of a net: its wire knobs as unit
/// RCs and tree parameters. An estimator keeps the one its entries were built with and drops
/// them for another.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCtx {
    /// The unit RC of signal nets.
    pub unit: UnitRc,
    /// The unit RC of the nets of the clock network, or why it cannot be made.
    pub clock_unit: Result<UnitRc, Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
}

impl WireCtx {
    /// What the estimator reads, with the FLUTE tables `lut`.
    #[must_use]
    pub fn env<'a>(&'a self, lut: &'a Lut) -> ParaEnv<'a> {
        ParaEnv {
            unit: &self.unit,
            clock_unit: &self.clock_unit,
            dbu_per_um: self.dbu_per_um,
            knobs: self.knobs,
            lut,
        }
    }
}

/// What the estimator reads besides the spec of a net.
pub struct ParaEnv<'a> {
    /// The unit RC of signal nets.
    pub unit: &'a UnitRc,
    /// The unit RC of the nets of the clock network. An error is raised only when a net that
    /// uses it is built.
    pub clock_unit: &'a Result<UnitRc, Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
    /// The FLUTE tables.
    pub lut: &'a Lut,
}

impl ParaEnv<'_> {
    /// The unit RC of a net that uses the clock unit (`clock`) or the signal one.
    ///
    /// # Errors
    /// `TIM0403` or `TIM0408` for the clock estimate, when it is the one in use and its layers
    /// cannot give a unit RC.
    pub fn unit_of(&self, clock: bool) -> Result<&UnitRc, Diagnostic> {
        if clock {
            self.clock_unit.as_ref().map_err(Clone::clone)
        } else {
            Ok(self.unit)
        }
    }
}

/// The Steiner tree of a net, with the driver as tree node 0 and the sinks, in sink order, as
/// the nodes after it.
///
/// # Errors
/// `TIM0401` when a pin of the net has no location.
pub fn net_tree(env: &ParaEnv<'_>, spec: &NetSpec) -> Result<Tree, Diagnostic> {
    let located: Vec<(Point, u32)> = located_pins(&spec.name, &spec.pins)?;
    Ok(steiner(&located, &env.knobs, env.lut))
}

/// The wire model of a net as the timer times it, with the fallbacks of its pi models.
///
/// # Errors
/// `TIM0401` for a pin without a location, then `TIM0403`/`TIM0408` for the unit RC.
pub fn wire_of_spec(
    env: &ParaEnv<'_>,
    spec: &NetSpec,
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    let tree = net_tree(env, spec)?;
    Ok(wire_of_tree(
        env,
        env.unit_of(spec.clock_unit)?,
        &tree,
        &spec.sink_caps,
    ))
}

/// The pi model and the Elmore delays of the sinks of `tree`, whose sink capacitances by edge
/// at the sinks are `caps` (in sink order).
pub(crate) fn wire_of_tree(
    env: &ParaEnv<'_>,
    unit: &UnitRc,
    tree: &Tree,
    caps: &[Vec<f64>; 2],
) -> (NetWire, Vec<Fallback>) {
    let mut fallbacks = Vec::new();
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let mut cs = vec![0.0];
        cs.extend_from_slice(&caps[rf.idx()]);
        let rc = RcTree::build(tree, unit, env.dbu_per_um, &cs);
        let (p, fb) = pi_model(&rc);
        if let Some(f) = fb {
            fallbacks.push(f);
        }
        pi[rf.idx()] = p;
        let delays = elmore(&rc);
        el[rf.idx()] = (0..caps[rf.idx()].len())
            .map(|s| delays[rc.node[s + 1] as usize])
            .collect();
    }
    (NetWire::new(pi, el), fallbacks)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    /// The modules of the crate that `para/` and `wire/` may name.
    const ALLOWED: [&str; 6] = ["wire", "para", "codes", "types", "delay", "knobs"];

    /// Removes comments and string literals, and all white space.
    fn squeeze(text: &str) -> String {
        let b: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < b.len() {
            match (b[i], b.get(i + 1)) {
                ('/', Some('/')) => {
                    while i < b.len() && b[i] != '\n' {
                        i += 1;
                    }
                }
                ('/', Some('*')) => {
                    i += 2;
                    while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                        i += 1;
                    }
                    i += 2;
                }
                ('"', _) => {
                    i += 1;
                    while i < b.len() && b[i] != '"' {
                        i += if b[i] == '\\' { 2 } else { 1 };
                    }
                    i += 1;
                }
                (c, _) => {
                    if !c.is_whitespace() {
                        out.push(c);
                    }
                    i += 1;
                }
            }
        }
        out
    }

    /// `s` without the `#[cfg(test)] mod` items (a block or a file declaration); the rest of
    /// the file stays.
    fn without_test_mods(s: &str) -> String {
        const MARK: &str = "#[cfg(test)]mod";
        let mut out = String::new();
        let mut rest = s;
        while let Some(at) = rest.find(MARK) {
            out.push_str(&rest[..at]);
            let tail = &rest[at + MARK.len()..];
            let open = tail.find(['{', ';']).expect("a test module has a body");
            if tail.as_bytes()[open] == b';' {
                rest = &tail[open + 1..];
                continue;
            }
            let mut depth = 0;
            let mut end = tail.len();
            for (k, c) in tail[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = open + k + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest = &tail[end..];
        }
        out.push_str(rest);
        out
    }

    /// The first segment of every item of the path or group that starts at `s`.
    fn heads(s: &str) -> Vec<String> {
        let ident = |t: &str| -> String {
            t.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        };
        let Some(group) = s.strip_prefix('{') else {
            return vec![ident(s)];
        };
        let mut out = Vec::new();
        let mut depth = 1;
        let mut item_start = true;
        for (k, c) in group.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                ',' if depth == 1 => item_start = true,
                _ if item_start && depth == 1 => {
                    out.push(ident(&group[k..]));
                    item_start = false;
                }
                _ => {}
            }
        }
        out
    }

    /// The modules of the crate that the non-test code of a file names through `crate::` or
    /// `super::` and that are not in `ALLOWED`. `mod_rs`: `super` is the parent of the file's
    /// module, which is the crate root for a `mod.rs` directly below it.
    fn outside(text: &str, mod_rs: bool) -> Vec<String> {
        let s = without_test_mods(&squeeze(text));
        let mut bad = Vec::new();
        let mut check = |head: String| {
            if !ALLOWED.contains(&head.as_str()) {
                bad.push(head);
            }
        };
        for (at, _) in s.match_indices("crate::") {
            for h in heads(&s[at + "crate::".len()..]) {
                check(h);
            }
        }
        for (at, _) in s.match_indices("super::") {
            if s[..at].ends_with("super::") {
                continue; // counted by the first `super::` of the chain
            }
            let mut n = 0;
            let mut tail = &s[at..];
            while let Some(t) = tail.strip_prefix("super::") {
                n += 1;
                tail = t;
            }
            // In a plain file `super` is `wire` or `para`, whose siblings are fine; one more
            // `super` reaches the crate root.
            let root = if mod_rs { n >= 1 } else { n >= 2 };
            if root {
                for h in heads(tail) {
                    check(h);
                }
            }
        }
        bad
    }

    /// `para/` and `wire/` name no module of the timer, and no re-export of the crate root.
    #[test]
    fn para_uses_no_timer_module() {
        let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src");
        let mut files = 0;
        for sub in ["para", "wire"] {
            for e in std::fs::read_dir(dir.join(sub)).unwrap() {
                let p = e.unwrap().path();
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                // A file that only holds the tests of a module is a test module.
                if p.extension().is_none_or(|x| x != "rs") || name.ends_with("_tests.rs") {
                    continue;
                }
                files += 1;
                let text = std::fs::read_to_string(&p).unwrap();
                let bad = outside(&text, name == "mod.rs");
                assert_eq!(bad, Vec::<String>::new(), "{}", p.display());
            }
        }
        assert!(files >= 11);
    }

    #[test]
    fn the_scan_sees_a_wrapped_group() {
        let src = "use crate::{\n    types::Rf,\n    graph::Graph,\n};\n";
        assert_eq!(outside(src, false), vec!["graph".to_owned()]);
    }

    #[test]
    fn the_scan_sees_a_root_re_export() {
        for name in ["Graph", "Timer", "TimingSource", "Path", "Move"] {
            let src = format!("use crate::{name};\n");
            assert_eq!(outside(&src, false), vec![name.to_owned()]);
        }
    }

    #[test]
    fn the_scan_sees_a_super_chain() {
        assert_eq!(
            outside("use super::super::prop::wire;", false),
            vec!["prop".to_owned()]
        );
        assert_eq!(
            outside("use super::prop::wire;", true),
            vec!["prop".to_owned()]
        );
        assert_eq!(outside("use super::pi::Pi;", false), Vec::<String>::new());
    }

    #[test]
    fn the_scan_goes_on_after_a_test_module() {
        let src = "use crate::types::Rf;\n#[cfg(test)]\nmod tests {\n    use crate::prop::x;\n}\nfn f() { let _ = crate::graph::G; }\n";
        assert_eq!(outside(src, false), vec!["graph".to_owned()]);
        let src = "#[cfg(test)]\nmod a_tests;\nuse crate::incr::E;\n";
        assert_eq!(outside(src, false), vec!["incr".to_owned()]);
    }

    #[test]
    fn the_scan_skips_comments_and_allows_what_is_allowed() {
        let src = "// crate::prop::x\n/* crate::graph::y */\nuse crate::{codes::A, wire::{Fallback, pi::Pi}, delay::PackedLib};\n";
        assert_eq!(outside(src, false), Vec::<String>::new());
    }
}
