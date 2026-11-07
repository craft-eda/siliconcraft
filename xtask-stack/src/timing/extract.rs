//! The net side of the independent extraction: the SPEF that `OpenROAD` estimates from the
//! placed DEF against ours, per net the total wire capacitance and the largest Elmore delay
//! from the driver to a sink.
//!
//! The files are read here only to compare them; this is not a SPEF reader of the platform
//! (`sc-io` has none, the standard is not held). It reads what the two writers emit: the
//! header units, an optional `*NAME_MAP`, and per `*D_NET` the `*CONN`, `*CAP` (ground
//! capacitors only) and `*RES` sections. A name is unescaped (a backslash is dropped and the
//! character after it kept), and a pin `<instance>:<pin>` becomes `<instance>/<pin>`, so the
//! names of both files and of `OpenSTA` meet.
//!
//! The Elmore delay is computed on the RC tree rooted at the driver, with the library input
//! capacitance at every cell sink and none at a port (Rubinstein, Penfield and Horowitz,
//! IEEE TCAD 2(3), 1983; the same sum as `sc_timing::wire::elmore`). A resistor from a node to
//! itself carries no current and is dropped. A net whose resistors do not form a tree that
//! reaches every sink has no Elmore delay and is counted.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

/// One net of a SPEF file, in fF and kOhm.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Net {
    /// The net name, unescaped.
    pub name: String,
    /// The driver: a cell output pin (`O`) or an input port (`I`).
    pub driver: Option<String>,
    /// The other connections.
    pub sinks: Vec<String>,
    /// Ground capacitors by node.
    pub caps: Vec<(String, f64)>,
    /// Resistors.
    pub res: Vec<(String, String, f64)>,
}

impl Net {
    /// The total wire capacitance in fF.
    pub fn total_c(&self) -> f64 {
        self.caps.iter().map(|c| c.1).sum()
    }
}

/// Drops the escape characters of a SPEF name.
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The byte index of the last `:` in `s` that no backslash escapes.
fn last_delimiter(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut found = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b':' => found = Some(i),
            _ => {}
        }
        i += 1;
    }
    found
}

/// The scale of a unit line (`*C_UNIT 1 PF`) to fF or kOhm.
fn unit(words: &[&str], table: &[(&str, f64)]) -> Result<f64> {
    let [_, n, u] = words else {
        bail!("bad unit line {words:?}");
    };
    let n: f64 = n.parse().with_context(|| format!("bad unit {n}"))?;
    let s = table
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(u))
        .with_context(|| format!("unknown unit {u}"))?
        .1;
    Ok(n * s)
}

/// Reads the nets of a SPEF file.
///
/// # Errors
/// A unit, number or section line that is not of the forms above, a coupling capacitor, a
/// `*NAME_MAP` entry that is missing.
#[allow(
    clippy::many_single_char_names,
    reason = "w is a line's words, a and b its nodes"
)]
pub fn parse_spef(text: &str) -> Result<Vec<Net>> {
    let mut c_scale = 1.0;
    let mut r_scale = 1.0;
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut nets: Vec<Net> = Vec::new();
    let mut section = "";
    // The raw name of the current net, for its internal nodes.
    let name_of = |map: &BTreeMap<String, String>, t: &str| -> Result<String> {
        if let Some(rest) = t.strip_prefix('*') {
            let raw = map
                .get(rest)
                .with_context(|| format!("no name map entry *{rest}"))?;
            Ok(raw.clone())
        } else {
            Ok(t.to_owned())
        }
    };
    // A node: a pin `inst:pin` becomes `inst/pin`, an internal node `net:n` stays, both
    // unescaped; a port is its name.
    let node = |map: &BTreeMap<String, String>, t: &str| -> Result<String> {
        match last_delimiter(t) {
            Some(i) => {
                let head = name_of(map, &t[..i])?;
                Ok(format!("{}/{}", unescape(&head), unescape(&t[i + 1..])))
            }
            None => Ok(unescape(&name_of(map, t)?)),
        }
    };
    for (ln, line) in text.lines().enumerate() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let at = || format!("line {}", ln + 1);
        match w.as_slice() {
            ["*C_UNIT", ..] => c_scale = unit(&w, &[("FF", 1.0), ("PF", 1e3)]).with_context(at)?,
            ["*R_UNIT", ..] => {
                r_scale = unit(&w, &[("OHM", 1e-3), ("KOHM", 1.0)]).with_context(at)?;
            }
            ["*NAME_MAP"] => section = "*NAME_MAP",
            ["*PORTS"] => section = "*PORTS",
            [id, name] if section == "*NAME_MAP" && id.starts_with('*') => {
                map.insert(id[1..].to_owned(), (*name).to_owned());
            }
            ["*D_NET", name, _total] => {
                nets.push(Net {
                    name: unescape(&name_of(&map, name)?),
                    ..Net::default()
                });
                section = "";
            }
            ["*CONN" | "*CAP" | "*RES"] => section = w[0],
            ["*END"] => section = "",
            [kind, pin, dir, ..] if section == "*CONN" => {
                let net = nets.last_mut().with_context(at)?;
                let name = node(&map, pin)?;
                let drives = matches!((*kind, *dir), ("*I", "O") | ("*P", "I"));
                if drives && net.driver.is_none() {
                    net.driver = Some(name);
                } else {
                    net.sinks.push(name);
                }
            }
            [_, a, v] if section == "*CAP" => {
                let c: f64 = v.parse().with_context(at)?;
                let n = node(&map, a)?;
                nets.last_mut()
                    .with_context(at)?
                    .caps
                    .push((n, c * c_scale));
            }
            [_, _, _, _] if section == "*CAP" => bail!("{}: a coupling capacitor", at()),
            [_, a, b, v] if section == "*RES" => {
                let r: f64 = v.parse().with_context(at)?;
                let (a, b) = (node(&map, a)?, node(&map, b)?);
                nets.last_mut()
                    .with_context(at)?
                    .res
                    .push((a, b, r * r_scale));
            }
            _ => {}
        }
    }
    Ok(nets)
}

/// The Liberty cell of every instance pin of a `*CONN` section that names one with `*D`, by pin
/// name as [`parse_spef`] gives it. A file with a name map is not read here.
pub fn sink_cells(text: &str) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if let ["*I", pin, _dir, rest @ ..] = w.as_slice()
            && let Some(i) = rest.iter().position(|x| *x == "*D")
        {
            let cell = rest
                .get(i + 1)
                .with_context(|| format!("bad line {line}"))?;
            let at = last_delimiter(pin).with_context(|| format!("bad pin {pin}"))?;
            let name = format!("{}/{}", unescape(&pin[..at]), unescape(&pin[at + 1..]));
            out.insert(name, (*cell).to_owned());
        }
    }
    Ok(out)
}

/// The largest Elmore delay in ps from the driver to a sink, with `pin_cap` (fF by pin name)
/// at the sinks that have one. `None` when the resistors do not form a tree from the driver
/// that reaches every sink, or the net has no driver or no sink.
pub fn max_elmore(net: &Net, pin_cap: &BTreeMap<String, f64>) -> Option<f64> {
    fn id<'a>(s: &'a str, ids: &mut BTreeMap<&'a str, usize>) -> usize {
        let n = ids.len();
        *ids.entry(s).or_insert(n)
    }
    let driver = net.driver.as_ref()?;
    if net.sinks.is_empty() {
        return None;
    }
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    let _ = id(driver, &mut ids);
    let mut edges: Vec<(usize, usize, f64)> = Vec::new();
    for (a, b, r) in &net.res {
        if a != b {
            let (x, y) = (id(a, &mut ids), id(b, &mut ids));
            edges.push((x, y, *r));
        }
    }
    let mut cap = vec![0.0; ids.len()];
    for (n, c) in &net.caps {
        if let Some(&i) = ids.get(n.as_str()) {
            cap[i] += c;
        } else if net.caps.len() > 1 || !net.res.is_empty() {
            // A capacitor on a node no resistor reaches.
            return None;
        } else {
            // A net of one node: the capacitance is at the driver.
            cap[0] += c;
        }
    }
    let sinks: Vec<usize> = net
        .sinks
        .iter()
        .map(|s| ids.get(s.as_str()).copied())
        .collect::<Option<_>>()?;
    for s in &net.sinks {
        if let (Some(&i), Some(c)) = (ids.get(s.as_str()), pin_cap.get(s)) {
            cap[i] += c;
        }
    }
    let n = ids.len();
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for &(a, b, r) in &edges {
        adj[a].push((b, r));
        adj[b].push((a, r));
    }
    // Preorder from the driver; a second way to a node is a loop.
    let mut parent = vec![usize::MAX; n];
    let mut r_up = vec![0.0; n];
    let mut order = vec![0];
    parent[0] = 0;
    let mut k = 0;
    while k < order.len() {
        let v = order[k];
        let mut back = 0;
        for &(u, r) in &adj[v] {
            if u == parent[v] && back == 0 && v != 0 {
                back += 1;
                continue;
            }
            if parent[u] != usize::MAX {
                return None;
            }
            parent[u] = v;
            r_up[u] = r;
            order.push(u);
        }
        k += 1;
    }
    if sinks.iter().any(|&s| parent[s] == usize::MAX) {
        return None;
    }
    let mut down = cap.clone();
    for &v in order.iter().skip(1).rev() {
        down[parent[v]] += down[v];
    }
    let mut delay = vec![0.0; n];
    for &v in order.iter().skip(1) {
        delay[v] = delay[parent[v]] + r_up[v] * down[v];
    }
    sinks.iter().map(|&s| delay[s]).reduce(f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNITS: &str = "*C_UNIT 1 PF\n*R_UNIT 1 OHM\n";

    #[test]
    fn names_units_and_the_name_map_are_read() {
        let text = format!(
            "{UNITS}*NAME_MAP\n*1 g\\[2\\]\\.q[1]\n*2 u\\[1\\]\n\n\
             *D_NET *1 0.003\n*CONN\n*I *2:X O *D buf\n*P y O\n*CAP\n1 *1:0 0.001\n\
             2 *2:X 0.002\n*RES\n1 *2:X *1:0 500\n2 *1:0 y 1000\n*END\n"
        );
        let nets = parse_spef(&text).unwrap();
        assert_eq!(nets.len(), 1);
        let n = &nets[0];
        assert_eq!(n.name, "g[2].q[1]");
        assert_eq!(n.driver.as_deref(), Some("u[1]/X"));
        assert_eq!(n.sinks, ["y"]);
        assert_eq!(
            n.caps,
            [("g[2].q[1]/0".to_owned(), 1.0), ("u[1]/X".to_owned(), 2.0)]
        );
        assert_eq!(
            n.res[0],
            ("u[1]/X".to_owned(), "g[2].q[1]/0".to_owned(), 0.5)
        );
        assert!((n.total_c() - 3.0).abs() < 1e-12);
        assert!(parse_spef("*C_UNIT 1 XF\n").is_err());
        assert!(parse_spef("*D_NET *9 1\n").is_err());
        assert!(parse_spef("*D_NET n 1\n*CAP\n1 a b 2\n").is_err());
    }

    #[test]
    fn elmore_by_hand_with_pin_caps_and_a_self_loop() {
        // d -(1)- j, j -(2)- a, j -(3)- b. Wire caps: j 1, a 1, b 2; pin caps a 1, b 0.
        let net = Net {
            name: "n".to_owned(),
            driver: Some("u/X".to_owned()),
            sinks: vec!["v/A".to_owned(), "w/A".to_owned()],
            caps: vec![
                ("n:1".to_owned(), 1.0),
                ("v/A".to_owned(), 1.0),
                ("w/A".to_owned(), 2.0),
            ],
            res: vec![
                ("u/X".to_owned(), "n:1".to_owned(), 1.0),
                ("n:1".to_owned(), "v/A".to_owned(), 2.0),
                ("n:1".to_owned(), "w/A".to_owned(), 3.0),
                ("n:1".to_owned(), "n:1".to_owned(), 7.0),
            ],
        };
        let pins: BTreeMap<String, f64> = [("v/A".to_owned(), 1.0)].into_iter().collect();
        // Downstream of j: 1 + 2 + 2 = 5, so T(j) = 5; T(a) = 5 + 2 * 2 = 9; T(b) = 5 + 3 * 2.
        assert_eq!(max_elmore(&net, &pins), Some(11.0));
        assert_eq!(max_elmore(&net, &BTreeMap::new()), Some(4.0 + 6.0));
        // A loop, or a sink no resistor reaches, has no value.
        let mut looped = net.clone();
        looped.res.push(("v/A".to_owned(), "w/A".to_owned(), 1.0));
        assert_eq!(max_elmore(&looped, &pins), None);
        let mut cut = net.clone();
        cut.res.remove(2);
        assert_eq!(max_elmore(&cut, &pins), None);
    }
}
