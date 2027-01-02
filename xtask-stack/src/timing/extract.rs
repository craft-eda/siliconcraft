//! The net side of the independent extraction: the SPEF that `OpenROAD` estimates from the
//! placed DEF against ours, per net the total wire capacitance and the largest Elmore delay
//! from the driver to a sink.
//!
//! The files are read by `sc_spef::read`; [`nets_of`] flattens them to [`Net`]s of ground
//! capacitors (a coupling capacitor is refused) and resistors. A pin `<instance>:<pin>` is
//! `<instance>/<pin>` and an internal node `<net>/<n>`, so the names of both files and of
//! `OpenSTA` meet.
//!
//! The Elmore delay is computed on the RC tree rooted at the driver, with the library input
//! capacitance at every cell sink and none at a port (Rubinstein, Penfield and Horowitz,
//! IEEE TCAD 2(3), 1983; the same sum as `sc_timing::wire::elmore`). A resistor from a node to
//! itself carries no current and is dropped. A net whose resistors do not form a tree that
//! reaches every sink has no Elmore delay and is counted.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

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

/// Reads a SPEF file with the reader of the platform; the notes it raises are dropped.
///
/// # Errors
/// The first diagnostics of the reader, with their codes, when the file is not read.
pub fn read_spef(text: &str, file: &str) -> Result<sc_spef::Spef> {
    match sc_spef::read(text.as_bytes(), file) {
        Ok((spef, _notes)) => Ok(spef),
        Err(diags) => {
            let shown: Vec<String> = diags
                .iter()
                .take(3)
                .map(|d| format!("{}: {}", d.code().as_str(), d.message))
                .collect();
            bail!("{file}: {}", shown.join("; "))
        }
    }
}

/// The name of a node of net `net`: a pin is `<instance>/<pin>`, an internal node
/// `<net>/<n>`, a port its name.
fn node_name(node: &sc_spef::SpefNode, net: &str) -> String {
    match node {
        sc_spef::SpefNode::Port(p) => p.clone(),
        sc_spef::SpefNode::Pin { inst, pin } => format!("{inst}/{pin}"),
        sc_spef::SpefNode::Internal(n) => format!("{net}/{n}"),
    }
}

/// The nets of a SPEF file as [`Net`]s: a bus bit net is named `<name>[<bit>]`, and the first
/// driving connection is the driver (an output pin or an input port).
///
/// # Errors
/// A coupling capacitor: the comparison is of ground capacitance only.
pub fn nets_of(spef: &sc_spef::Spef) -> Result<Vec<Net>> {
    nets_with(spef, false)
}

/// [`nets_of`] with the coupling capacitors grounded: each one is a capacitor to ground, of
/// its whole value, at its node of the net (both timers take the coupling of a net so, with no
/// Miller factor); the partner net does the same with its end of it.
///
/// # Errors
/// The file has no usable net.
pub fn nets_of_grounded(spef: &sc_spef::Spef) -> Result<Vec<Net>> {
    nets_with(spef, true)
}

fn nets_with(spef: &sc_spef::Spef, ground_coupling: bool) -> Result<Vec<Net>> {
    use sc_spef::{SpefConn, SpefDir};
    let mut out = Vec::with_capacity(spef.nets.len());
    for n in &spef.nets {
        let name = n
            .bit
            .map_or_else(|| n.name.clone(), |b| format!("{}[{b}]", n.name));
        let mut net = Net {
            name,
            ..Net::default()
        };
        for c in &n.conns {
            let (node, drives) = match c {
                SpefConn::Port { name, dir, .. } => (name.clone(), *dir == SpefDir::Input),
                SpefConn::Pin { inst, pin, dir, .. } => {
                    (format!("{inst}/{pin}"), *dir == SpefDir::Output)
                }
            };
            if drives && net.driver.is_none() {
                net.driver = Some(node);
            } else {
                net.sinks.push(node);
            }
        }
        for c in &n.caps {
            if c.b.is_some() && !ground_coupling {
                bail!("net {}: a coupling capacitor", net.name);
            }
            net.caps.push((node_name(&c.a, &net.name), c.ff));
        }
        for (a, b, r) in &n.res {
            net.res
                .push((node_name(a, &net.name), node_name(b, &net.name), *r));
        }
        out.push(net);
    }
    Ok(out)
}

/// The Liberty cell of every instance pin of a `*CONN` section that names one with `*D`, by pin
/// name as [`nets_of`] gives it.
pub fn sink_cells(spef: &sc_spef::Spef) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for n in &spef.nets {
        for c in &n.conns {
            if let sc_spef::SpefConn::Pin {
                inst,
                pin,
                cell: Some(cell),
                ..
            } = c
            {
                out.insert(format!("{inst}/{pin}"), cell.clone());
            }
        }
    }
    out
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
    let tree = rooted(ids.len(), &edges).ok()?;
    let at: Vec<usize> = sinks
        .iter()
        .map(|&s| Some(tree.new_of[s]).filter(|&k| k != usize::MAX))
        .collect::<Option<_>>()?;
    let mut c = vec![0.0; tree.parent.len()];
    for (old, &new) in tree.new_of.iter().enumerate() {
        if new != usize::MAX {
            c[new] = cap[old];
        }
    }
    let (_, delay) = craft_core::rc::elmore(&tree.parent, &tree.r, &c);
    at.iter().map(|&s| delay[s]).reduce(f64::max)
}

/// The resistors of a net read as a tree from node 0, the driver, breadth first: a parent has a
/// lower index than its children, the form [`craft_core::rc::elmore`] takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Rooted {
    /// The parent of each node of the tree; the root's is itself.
    pub parent: Vec<u32>,
    /// The resistance in kOhm from the parent to the node; 0 for the root.
    pub r: Vec<f64>,
    /// The node of the tree for each node of the net, `usize::MAX` for one the driver does not
    /// reach.
    pub new_of: Vec<usize>,
    /// The resistors from a node to itself that were dropped: they carry no current.
    pub self_res: usize,
}

/// The resistors among the nodes the driver reaches do not form a tree: a second way to a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loop;

/// The tree of the resistors `edges` (two nodes below `n` and kOhm) from node 0.
///
/// A resistor from a node to itself carries no current (IEEE 1481) and is dropped, counted in
/// [`Rooted::self_res`]. A resistor of any small value is an ordinary one.
///
/// # Errors
/// [`Loop`] when the part the driver reaches has a loop.
pub fn rooted(n: usize, edges: &[(usize, usize, f64)]) -> std::result::Result<Rooted, Loop> {
    let self_res = edges.iter().filter(|e| e.0 == e.1).count();
    let edges: Vec<(usize, usize, f64)> = edges.iter().filter(|e| e.0 != e.1).copied().collect();
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for &(a, b, r) in &edges {
        adj[a].push((b, r));
        adj[b].push((a, r));
    }
    let mut new_of = vec![usize::MAX; n];
    let mut order = vec![0_usize];
    let (mut parent, mut r) = (vec![0_u32], vec![0.0_f64]);
    if n > 0 {
        new_of[0] = 0;
    }
    let mut head = 0;
    while head < order.len() && n > 0 {
        let u = order[head];
        for &(v, res) in &adj[u] {
            if new_of[v] == usize::MAX {
                new_of[v] = order.len();
                order.push(v);
                parent.push(u32::try_from(head).map_err(|_| Loop)?);
                r.push(res);
            }
        }
        head += 1;
    }
    // A tree has one resistor less than the nodes it reaches.
    let reached = edges
        .iter()
        .filter(|e| new_of[e.0] != usize::MAX && new_of[e.1] != usize::MAX)
        .count();
    if reached + 1 != order.len() {
        return Err(Loop);
    }
    Ok(Rooted {
        parent,
        r,
        new_of,
        self_res,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "*SPEF \"ieee 1481-1999\"\n*DESIGN \"t\"\n*DIVIDER /\n*DELIMITER :\n\
        *BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n";
    const UNITS: &str = "*C_UNIT 1 PF\n*R_UNIT 1 OHM\n";

    #[test]
    fn names_units_and_the_name_map_are_read() {
        let text = format!(
            "{HEADER}{UNITS}*NAME_MAP\n*1 g\\[2\\]\\.q[1]\n*2 u\\[1\\]\n\n\
             *D_NET *1 0.003\n*CONN\n*I *2:X O *D buf\n*P y O\n*CAP\n1 *1:0 0.001\n\
             2 *2:X 0.002\n*RES\n1 *2:X *1:0 500\n2 *1:0 y 1000\n*END\n"
        );
        let nets = nets_of(&read_spef(&text, "t.spef").unwrap()).unwrap();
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
        let bad = |units: &str, body: &str| read_spef(&format!("{HEADER}{units}{body}"), "t.spef");
        assert!(bad("*C_UNIT 1 XF\n*R_UNIT 1 OHM\n", "").is_err());
        assert!(bad(UNITS, "*D_NET *9 1\n*END\n").is_err());
        // A coupling capacitor is read by the reader and refused by the comparison.
        let coupled = bad(
            UNITS,
            "*D_NET a 2\n*CONN\n*P a I\n*CAP\n1 a:1 b:1 2\n*END\n*D_NET b 2\n*CONN\n*P b I\n*CAP\n1 b:1 a:1 2\n*END\n",
        )
        .unwrap();
        assert!(nets_of(&coupled).is_err());
        // Grounded (the file is in pF), each net gets the whole coupling at its own node.
        let g = nets_of_grounded(&coupled).unwrap();
        assert_eq!(g.len(), 2);
        assert!(
            g.iter().all(|n| (n.total_c() - 2000.0).abs() < 1e-9),
            "{g:?}"
        );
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
