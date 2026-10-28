// Fixture indices are bounded by the literal 2,000-row sample; converted values fit i64.
#![allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
//! Exact timing rows and endpoint samples shared by the native report panels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Check {
    Setup,
    Hold,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Group {
    Launch,
    Data,
    Capture,
}
impl Group {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Launch => "Launch clock",
            Self::Data => "Data path",
            Self::Capture => "Capture clock",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Edge,
    Source,
    Network,
    Pin,
    Net,
    Adjustment,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Clock,
    Cell,
    Net,
    Adjustment,
    Bad,
    Met,
}
#[derive(Clone, Debug)]
pub struct Row {
    pub group: Group,
    pub kind: Kind,
    pub point: &'static str,
    pub cell: &'static str,
    pub trans_ps: Option<i64>,
    pub incr_ps: i64,
    pub path_ps: i64,
    pub edge: Option<char>,
    pub stage: Option<u8>,
}
#[derive(Clone)]
pub struct TimingPath {
    pub check: Check,
    pub scenario: &'static str,
    pub startpoint: &'static str,
    pub endpoint: &'static str,
    pub period_ps: i64,
    pub rows: Vec<Row>,
    pub arrival_ps: i64,
    pub required_ps: i64,
    pub slack_ps: i64,
}
#[derive(Clone)]
pub struct Segment {
    pub label: String,
    pub value_ps: i64,
    pub role: Role,
    pub rows: Vec<usize>,
    pub detail: String,
}
impl TimingPath {
    pub fn recompute(&mut self) {
        let mut value = 0;
        for row in &mut self.rows {
            if row.group == Group::Capture && row.kind == Kind::Edge {
                value = 0;
            }
            value += row.incr_ps;
            row.path_ps = value;
            if row.group == Group::Data {
                self.arrival_ps = value;
            }
            if row.group == Group::Capture {
                self.required_ps = value;
            }
        }
        self.slack_ps = match self.check {
            Check::Setup => self.required_ps - self.arrival_ps,
            Check::Hold => self.arrival_ps - self.required_ps,
        };
    }
    #[allow(clippy::too_many_lines)] // The explicit check vocabulary is kept together.
    pub fn budget(&self) -> [Vec<Segment>; 2] {
        let mut result = [Vec::new(), Vec::new()];
        for (index, row) in self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.group == Group::Launch && !matches!(r.kind, Kind::Pin))
        {
            result[0].push(Segment {
                label: match row.kind {
                    Kind::Edge => "Clock edge",
                    Kind::Source => "Source latency",
                    _ => "Network latency",
                }
                .into(),
                value_ps: row.incr_ps,
                role: Role::Clock,
                rows: vec![index],
                detail: row.point.into(),
            });
        }
        for (index, row) in self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.group == Group::Data)
        {
            result[0].push(Segment {
                label: row
                    .point
                    .rsplit('/')
                    .take(2)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("/"),
                value_ps: row.incr_ps,
                role: if row.kind == Kind::Net {
                    Role::Net
                } else {
                    Role::Cell
                },
                rows: vec![index],
                detail: format!(
                    "{} · {}",
                    row.point,
                    if row.kind == Kind::Net {
                        "Net"
                    } else {
                        "Cell/pin"
                    }
                ),
            });
        }
        for kind in [Kind::Edge, Kind::Source, Kind::Network] {
            if let Some((index, row)) = self
                .rows
                .iter()
                .enumerate()
                .find(|(_, r)| r.group == Group::Capture && r.kind == kind)
            {
                result[1].push(Segment {
                    label: match kind {
                        Kind::Edge => "Clock edge",
                        Kind::Source => "Source latency",
                        _ => "Network latency",
                    }
                    .into(),
                    value_ps: if kind == Kind::Edge && self.check == Check::Setup {
                        row.incr_ps - self.period_ps
                    } else {
                        row.incr_ps
                    },
                    role: Role::Clock,
                    rows: vec![index],
                    detail: if kind == Kind::Edge && self.check == Check::Setup {
                        "Capture edge remainder; clock period is shown separately".into()
                    } else {
                        row.point.into()
                    },
                });
            }
        }
        let adjustment = |name: &str| {
            self.rows
                .iter()
                .enumerate()
                .find(|(_, r)| r.group == Group::Capture && r.point == name)
                .map(|(index, row)| Segment {
                    label: if name.contains("reconvergence") {
                        "CRP"
                    } else if name.contains("uncertainty") {
                        "Uncertainty"
                    } else if self.check == Check::Setup {
                        "Setup"
                    } else {
                        "Hold"
                    }
                    .into(),
                    value_ps: row.incr_ps,
                    role: Role::Adjustment,
                    rows: vec![index],
                    detail: format!("{name} · signed adjustment"),
                })
        };
        if self.check == Check::Setup {
            for name in ["clock reconvergence pessimism", "clock uncertainty"] {
                if let Some(s) = adjustment(name) {
                    result[1].push(s);
                }
            }
            result[1].push(Segment {
                label: "Clock period".into(),
                value_ps: self.period_ps,
                role: Role::Clock,
                rows: self
                    .rows
                    .iter()
                    .position(|r| r.group == Group::Capture && r.kind == Kind::Edge)
                    .into_iter()
                    .collect(),
                detail: "Clock period counted once; excluded from capture edge remainder".into(),
            });
            if let Some(s) = adjustment("library setup time") {
                result[1].push(s);
            }
        } else {
            for name in [
                "clock uncertainty",
                "clock reconvergence pessimism",
                "library hold time",
            ] {
                if let Some(s) = adjustment(name) {
                    result[1].push(s);
                }
            }
        }
        let side = usize::from(
            !((self.check == Check::Setup && self.slack_ps >= 0)
                || (self.check == Check::Hold && self.slack_ps < 0)),
        );
        result[side].push(Segment {
            label: "Slack".into(),
            value_ps: self.slack_ps,
            role: if self.slack_ps < 0 {
                Role::Bad
            } else {
                Role::Met
            },
            rows: Vec::new(),
            detail: format!("Signed timing margin = {} ns", ns(self.slack_ps, true)),
        });
        result
    }
}
pub fn ns(ps: i64, signed: bool) -> String {
    format!(
        "{}{}.{:03}",
        if ps < 0 {
            "−"
        } else if signed && ps > 0 {
            "+"
        } else {
            ""
        },
        ps.abs() / 1000,
        ps.abs() % 1000
    )
}
#[allow(clippy::too_many_lines)] // This is the approved literal timing fixture.
pub fn path(check: Check) -> TimingPath {
    let mut rows = Vec::new();
    let mut add = |group, kind, point, cell, trans, incr, edge, stage| {
        rows.push(Row {
            group,
            kind,
            point,
            cell,
            trans_ps: trans,
            incr_ps: incr,
            path_ps: 0,
            edge,
            stage,
        });
    };
    let setup = check == Check::Setup;
    let (source, source_clock, source_cell, target, target_clock, target_cell) = if setup {
        (
            "u_core/u_decode/op_reg[0]/Q",
            "u_core/u_decode/op_reg[0]/CLK",
            "DFFHQX2",
            "u_core/u_alu/capture_reg/D",
            "u_core/u_alu/capture_reg/CLK",
            "DFFHQX1",
        )
    } else {
        (
            "u_core/u_ctrl/state_reg[2]/Q",
            "u_core/u_ctrl/state_reg[2]/CLK",
            "DFFQX1",
            "u_core/u_decode/op_reg[0]/D",
            "u_core/u_decode/op_reg[0]/CLK",
            "DFFHQX2",
        )
    };
    add(
        Group::Launch,
        Kind::Edge,
        "clock clk (rise edge)",
        "",
        None,
        0,
        None,
        None,
    );
    add(
        Group::Launch,
        Kind::Source,
        "clock source latency",
        "",
        None,
        0,
        None,
        None,
    );
    add(
        Group::Launch,
        Kind::Network,
        "clock network latency (propagated)",
        "",
        None,
        if setup { 312 } else { 305 },
        None,
        None,
    );
    add(
        Group::Launch,
        Kind::Pin,
        source_clock,
        source_cell,
        Some(if setup { 45 } else { 30 }),
        0,
        Some('r'),
        None,
    );
    if setup {
        for (point, cell, trans, incr, edge, stage, net) in [
            (source, "DFFHQX2", 52, 258, 'r', Some(1), false),
            ("n_op0", "net", 54, 31, 'r', None, true),
            (
                "u_core/u_alu/U12/Y",
                "NAND2X1",
                48,
                142,
                'f',
                Some(2),
                false,
            ),
            ("n12", "net", 50, 27, 'f', None, true),
            (
                "u_core/u_alu/U23/Y",
                "AOI21X1",
                61,
                188,
                'r',
                Some(3),
                false,
            ),
            ("n23", "net", 66, 45, 'r', None, true),
            ("u_core/u_alu/U41/Y", "XOR2X1", 58, 231, 'f', Some(4), false),
            ("n41", "net", 63, 52, 'f', None, true),
            ("u_core/u_alu/U58/Y", "BUFX4", 40, 118, 'r', Some(5), false),
            ("n58", "net", 44, 39, 'r', None, true),
            ("u_core/u_alu/U67/Y", "NOR2X1", 72, 164, 'f', Some(6), false),
            ("n67", "net", 79, 58, 'f', None, true),
            (target, "DFFHQX1", 79, 0, 'f', None, false),
        ] {
            add(
                Group::Data,
                if net { Kind::Net } else { Kind::Pin },
                point,
                cell,
                Some(trans),
                incr,
                Some(edge),
                stage,
            );
        }
    } else {
        for (point, cell, trans, incr, stage, net) in [
            (source, "DFFQX1", 34, 201, Some(1), false),
            ("n_st2", "net", 35, 18, None, true),
            ("u_core/u_ctrl/U9/Y", "BUFX1", 29, 74, Some(2), false),
            ("n9", "net", 30, 12, None, true),
            (target, "DFFHQX2", 30, 0, None, false),
        ] {
            add(
                Group::Data,
                if net { Kind::Net } else { Kind::Pin },
                point,
                cell,
                Some(trans),
                incr,
                Some('r'),
                stage,
            );
        }
    }
    add(
        Group::Capture,
        Kind::Edge,
        "clock clk (rise edge)",
        "",
        None,
        if setup { 1200 } else { 0 },
        None,
        None,
    );
    add(
        Group::Capture,
        Kind::Source,
        "clock source latency",
        "",
        None,
        0,
        None,
        None,
    );
    add(
        Group::Capture,
        Kind::Network,
        "clock network latency (propagated)",
        "",
        None,
        if setup { 298 } else { 331 },
        None,
        None,
    );
    add(
        Group::Capture,
        Kind::Pin,
        target_clock,
        target_cell,
        Some(if setup { 44 } else { 31 }),
        0,
        Some('r'),
        None,
    );
    add(
        Group::Capture,
        Kind::Adjustment,
        "clock reconvergence pessimism",
        "",
        None,
        if setup { 60 } else { -60 },
        None,
        None,
    );
    if setup {
        add(
            Group::Capture,
            Kind::Adjustment,
            "clock uncertainty",
            "",
            None,
            -100,
            None,
            None,
        );
        add(
            Group::Capture,
            Kind::Adjustment,
            "library setup time",
            target_cell,
            None,
            -85,
            None,
            None,
        );
    } else {
        add(
            Group::Capture,
            Kind::Adjustment,
            "library hold time",
            target_cell,
            None,
            22,
            None,
            None,
        );
        add(
            Group::Capture,
            Kind::Adjustment,
            "clock uncertainty",
            "",
            None,
            30,
            None,
            None,
        );
    }
    let mut result = TimingPath {
        check,
        scenario: if setup { "func_ss" } else { "func_ff" },
        startpoint: source,
        endpoint: target,
        period_ps: 1200,
        rows,
        arrival_ps: 0,
        required_ps: 0,
        slack_ps: 0,
    };
    result.recompute();
    result
}
#[derive(Clone)]
pub struct Endpoint {
    pub index: usize,
    pub name: String,
    pub startpoint: String,
    pub slack_fs: i64,
}
pub const COUNTS: [usize; 23] = [
    2, 4, 7, 9, 12, 16, 58, 90, 130, 174, 210, 234, 228, 204, 174, 138, 104, 76, 52, 36, 24, 12, 6,
];
pub fn endpoints() -> Vec<Endpoint> {
    let mut values = Vec::with_capacity(2000);
    for (bin, count) in COUNTS.into_iter().enumerate() {
        let total: [i64; 6] = [
            -560_000, -904_000, -1_215_000, -1_134_000, -888_000, -432_000,
        ];
        for i in 0..count {
            let slack = if bin == 0 {
                [-292_000, -268_000][i]
            } else if bin < 6 {
                let n = count as i64;
                let mean = total[bin].div_euclid(n);
                let rest = total[bin].rem_euclid(n);
                let low = -300_000 + bin as i64 * 50_000;
                let spread = 9000_i64.min(mean - low).min(low + 50_000 - mean) * 6 / 10;
                mean + i64::from((i as i64) < rest)
                    + (2 * i as i64 - (n - 1)) * spread / (2 * (n - 1))
            } else if bin == 22 {
                850_000 + i as i64 * 670_000
            } else {
                -300_000 + bin as i64 * 50_000 + 50_000 * (2 * i as i64 + 1) / (2 * count as i64)
            };
            let index = values.len();
            values.push(Endpoint {
                index,
                name: if index == 0 {
                    "u_core/u_alu/capture_reg/D".into()
                } else {
                    format!(
                        "u_core/{}/hist_reg[{index}]/D",
                        if index % 4 == 0 { "u_decode" } else { "u_alu" }
                    )
                },
                startpoint: format!("u_core/u_decode/op_reg[{}]/Q", index % 8),
                slack_fs: slack,
            });
        }
    }
    values
}
pub fn bin_index(slack_fs: i64) -> usize {
    for index in 0_u8..22 {
        let upper = -300_000 + (i64::from(index) + 1) * 50_000;
        if slack_fs < upper {
            return usize::from(index);
        }
    }
    22
}
pub fn histogram(values: &[Endpoint]) -> Vec<Vec<usize>> {
    let mut bins = vec![Vec::new(); 23];
    for value in values {
        bins[bin_index(value.slack_fs)].push(value.index);
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_fixture_math_and_budget_magnitudes() {
        let setup = path(Check::Setup);
        let hold = path(Check::Hold);
        assert_eq!(
            (setup.arrival_ps, setup.required_ps, setup.slack_ps),
            (1665, 1373, -292)
        );
        assert_eq!(
            (hold.arrival_ps, hold.required_ps, hold.slack_ps),
            (610, 323, 287)
        );
        assert_eq!(
            setup
                .budget()
                .map(|row| row.iter().map(|s| s.value_ps.abs()).sum::<i64>()),
            [1665, 2035]
        );
        assert_eq!(
            hold.budget()
                .map(|row| row.iter().map(|s| s.value_ps.abs()).sum::<i64>()),
            [610, 730]
        );
        let data = setup.rows.iter().filter(|r| r.group == Group::Data).count();
        assert_eq!(
            setup.budget()[0]
                .iter()
                .filter(|s| matches!(s.role, Role::Cell | Role::Net))
                .count(),
            data
        );
    }
    #[test]
    fn histogram_matches_the_approved_distribution() {
        let values = endpoints();
        assert_eq!(values.len(), 2000);
        assert_eq!(values.iter().map(|e| e.slack_fs).min(), Some(-292_000));
        assert_eq!(values.iter().filter(|e| e.slack_fs < 0).count(), 50);
        assert_eq!(
            values
                .iter()
                .filter(|e| e.slack_fs < 0)
                .map(|e| e.slack_fs)
                .sum::<i64>(),
            -5_133_000
        );
        assert_eq!(
            histogram(&values)
                .iter()
                .map(std::vec::Vec::len)
                .sum::<usize>(),
            2000
        );
    }
}
