//! Concurrent signal assignments (IEEE 1076-2008 11.6), as continuous assignments or as
//! combinational procedures.

use downto::design::{
    Alternative, Branch, Choice, Delay, ExprId, Process, ProcessOrigin, SpanId, Stmt, StmtId,
    StmtKind, Value, WaveformElement,
};
use sc_frontend::exchange::model::{
    CaseItem, CaseKind, Check, Expr, InsideItem, Proc, ProcKind, Stmt as XStmt, Timing,
};

use super::expr::{Node, Val};
use super::shape::Shape;
use super::{Adapter, R, Stop, index};
use crate::vhdl::{Class, Dim, LOGIC_ANY, LOGIC_ONE, LOGIC_WEAK, LOGIC_ZERO};

impl Adapter<'_> {
    pub(super) fn process(&mut self, process: &Process) -> R<()> {
        match process.origin {
            ProcessOrigin::Assignment => {}
            // `Adapter::unit` has recorded it.
            ProcessOrigin::Assertion => return Ok(()),
            // `downto` reports each one as an error.
            ProcessOrigin::Psl => return self.refuse(process.span, "PSL directive"),
            ProcessOrigin::Process => return self.refuse(process.span, "process statement"),
            ProcessOrigin::Call => {
                return self.refuse(process.span, "concurrent procedure call");
            }
        }
        if process.postponed {
            return self.refuse(process.span, "postponed assignment");
        }
        let unit = &self.du().unit;
        if let [only] = &*process.body
            && let Stmt {
                kind:
                    StmtKind::SignalAssign {
                        target,
                        delay,
                        waveform,
                    },
                span,
                ..
            } = &unit.stmts[only.index()]
        {
            let Some(value) = self.waveform(*delay, waveform, *span)? else {
                return Ok(());
            };
            let lhs = self.target(*target)?;
            let rhs = self.expr(value)?;
            return self.assign(&lhs, &rhs, process.span);
        }
        let body = self.body(&process.body, process.span)?;
        let span = self.span(process.span);
        self.module.procs.push(Proc {
            kind: ProcKind::Always,
            timing: Timing::Implicit,
            body,
            span,
        });
        Ok(())
    }

    fn push_stmt(&mut self, stmt: XStmt) -> u32 {
        self.module.stmts.push(stmt);
        index(self.module.stmts.len() - 1)
    }

    /// The value of a waveform; none for `unaffected`. A delay is left out and recorded.
    fn waveform(
        &mut self,
        delay: Delay,
        waveform: &[WaveformElement],
        span: SpanId,
    ) -> R<Option<ExprId>> {
        let [element] = waveform else {
            if waveform.is_empty() {
                return Ok(None);
            }
            return self.refuse(span, "waveform of several elements");
        };
        let Some(value) = element.value else {
            return self.refuse(span, "null waveform element");
        };
        if element.after.is_some() || matches!(delay, Delay::Inertial { reject: Some(_) }) {
            let span = self.span(span);
            self.ignore("statement", "after delay", span);
        }
        Ok(Some(value))
    }

    /// The statements `ids` as one.
    fn body(&mut self, ids: &[StmtId], span: SpanId) -> R<u32> {
        let mut items = Vec::with_capacity(ids.len());
        for &id in ids {
            items.push(self.stmt(id)?);
        }
        if let [only] = &*items {
            return Ok(*only);
        }
        let span = self.span(span);
        Ok(self.push_stmt(if items.is_empty() {
            XStmt::Empty { span }
        } else {
            XStmt::Block { items, span }
        }))
    }

    fn stmt(&mut self, id: StmtId) -> R<u32> {
        let stmt = &self.du().unit.stmts[id.index()];
        let span = stmt.span;
        match &stmt.kind {
            StmtKind::Null => {
                let span = self.span(span);
                Ok(self.push_stmt(XStmt::Empty { span }))
            }
            StmtKind::SignalAssign {
                target,
                delay,
                waveform,
            } => {
                let Some(value) = self.waveform(*delay, waveform, span)? else {
                    let span = self.span(span);
                    return Ok(self.push_stmt(XStmt::Empty { span }));
                };
                let lhs = self.target(*target)?;
                let rhs = self.expr(value)?;
                let (l, r) = self.assignment(&lhs, &rhs, span)?;
                let span = self.span(span);
                let e = self.push(Expr::Assign {
                    lhs: l,
                    rhs: r,
                    nonblocking: false,
                    op: None,
                    ty: lhs.ty,
                    span,
                });
                Ok(self.push_stmt(XStmt::Expr { e, span }))
            }
            StmtKind::If {
                branches,
                otherwise,
            } => self.if_chain(branches, otherwise, span),
            StmtKind::Case {
                matching,
                selector,
                alternatives,
            } => self.case(*matching, *selector, alternatives, span),
            StmtKind::Unknown(_) => Err(Stop),
            _ => self.refuse(span, "sequential statement"),
        }
    }

    fn if_chain(&mut self, branches: &[Branch], otherwise: &[StmtId], span: SpanId) -> R<u32> {
        let mut next = if otherwise.is_empty() {
            None
        } else {
            Some(self.body(otherwise, span)?)
        };
        for branch in branches.iter().rev() {
            let then_ = self.body(&branch.body, span)?;
            let cond = self.expr(branch.condition)?;
            let cond = self.node(&cond, span)?;
            let at = self.span(span);
            next = Some(self.push_stmt(XStmt::If {
                cond,
                then_,
                else_: next,
                check: Check::None,
                span: at,
            }));
        }
        next.ok_or(Stop)
    }

    /// A case statement. The choices cover every value (IEEE 1076-2008 10.9), so without
    /// `others` the last alternative that a driven value can choose is the default.
    fn case(
        &mut self,
        matching: bool,
        selector: ExprId,
        alternatives: &[Alternative],
        span: SpanId,
    ) -> R<u32> {
        let declared = &self.du().unit.exprs[selector.index()];
        let sel = self.expr(selector)?;
        let shape = match sel.shape {
            Shape::Scalar { .. } => self.known_shape(self.unit, declared.ty, span)?,
            _ => sel.shape.clone(),
        };
        if !matches!(shape.width(), Some(1..)) {
            return self.refuse(span, "case selector that is composite or a null array");
        }
        if sel.odd() {
            return self.refuse(span, "case selector with a constant metavalue");
        }
        let sel = self.fit_to(&sel, &shape, span)?;
        let mut items: Vec<CaseItem> = Vec::with_capacity(alternatives.len());
        let mut default = None;
        for alternative in alternatives {
            let mut item = CaseItem {
                matches: Vec::new(),
                ranges: Vec::new(),
                body: 0,
            };
            let mut others = false;
            for choice in &alternative.choices {
                match choice {
                    Choice::Others => others = true,
                    Choice::Value(value) => {
                        item.matches
                            .extend(self.choice(matching, value, &shape, span)?);
                    }
                    Choice::Range(range) => {
                        let logic = Shape::Scalar {
                            class: Class::Logic,
                            width: 1,
                            signed: false,
                        };
                        if matching || shape == logic {
                            return self.refuse(span, "range of std_ulogic as a choice");
                        }
                        let dim = Dim::of(range).or_else(|e| self.refuse(span, e))?;
                        if dim.len > 0 {
                            let (low, high) = (dim.left.min(dim.right), dim.left.max(dim.right));
                            let mut bound = |v: i32| {
                                let v = self.constant(&Value::Integer(v.into()), &shape, span)?;
                                self.fit_to(&v, &shape, span)
                            };
                            item.ranges.push(InsideItem {
                                lo: Some(bound(low)?),
                                hi: Some(bound(high)?),
                            });
                        }
                    }
                    Choice::Field(_) | Choice::Expr(_) | Choice::Dynamic(_) => {
                        return self.refuse(span, "choice that is not static");
                    }
                }
            }
            if others {
                default = Some(self.body(&alternative.body, span)?);
            } else if !item.matches.is_empty() || !item.ranges.is_empty() {
                item.body = self.body(&alternative.body, span)?;
                items.push(item);
            }
        }
        if default.is_none() {
            default = items.pop().map(|item| item.body);
        }
        let Some(last) = default else {
            return self.refuse(
                span,
                "case statement without a choice that a driven bit has",
            );
        };
        if items.is_empty() {
            return Ok(last);
        }
        let ranges = items.iter().any(|i| !i.ranges.is_empty());
        let span = self.span(span);
        Ok(self.push_stmt(XStmt::Case {
            kind: match (matching, ranges) {
                (true, _) => CaseKind::Casex,
                (false, true) => CaseKind::Inside,
                (false, false) => CaseKind::Case,
            },
            check: Check::None,
            sel,
            items,
            default,
            span,
        }))
    }

    /// The constant of one choice; none for a choice with a metavalue, which no driven value
    /// chooses.
    fn choice(
        &mut self,
        matching: bool,
        value: &Value,
        shape: &Shape,
        span: SpanId,
    ) -> R<Option<u32>> {
        let mark = self.mark();
        let val: Val = self.constant(value, shape, span)?;
        if matching {
            let known = [LOGIC_ZERO, LOGIC_ONE, LOGIC_ANY];
            if val.logic.iter().flatten().any(|p| !known.contains(p)) {
                return self.refuse(span, "matching with a value other than '0', '1' and '-'");
            }
        } else if let Some(logic) = &val.logic {
            if logic.iter().any(|p| LOGIC_WEAK.contains(p)) {
                return self.refuse(span, "comparison with the weak values 'L' and 'H'");
            }
            if logic.iter().any(|p| ![LOGIC_ZERO, LOGIC_ONE].contains(p)) {
                self.back(&mark);
                return Ok(None);
            }
        }
        debug_assert!(!matches!(val.node, Node::Null));
        self.fit_to(&val, shape, span).map(Some)
    }
}
