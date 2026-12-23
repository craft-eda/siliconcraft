//! Events and metrics: deterministic records of a run, and the buffer that collects them.
//!
//! Events are ordered by step, task key and sequence number. They carry no wall-clock time,
//! progress or host data.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diag::Diagnostic;
use crate::live::Live;

/// The stable key of a parallel work item, used for ordering and random streams.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(transparent)]
pub struct TaskKey(pub u64);

/// How a step ended.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// The step ran to the end.
    Ok,
    /// The step failed.
    Failed,
    /// The step was switched off and did not run.
    Disabled,
}

/// The body of an event.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventBody {
    /// A step starts.
    StepBegin {
        /// The command the step runs.
        command: String,
        /// The canonical pipeline of the step, only when it differs from the default
        /// pipeline of the command.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pipeline: Option<String>,
    },
    /// A diagnostic raised inside a step.
    Diagnostic {
        /// The task that raised it, if it came from parallel work.
        task: Option<TaskKey>,
        /// The sequence number within the task key.
        seq: u32,
        /// The diagnostic.
        diagnostic: Box<Diagnostic>,
    },
    /// One row of a loop of the step (`Live::row`). The rows of a step come after its
    /// diagnostics, sorted by iteration and then by the order they were sent.
    Row {
        /// The event kind of the loop (`progress::Kind::name`). Written as `row_kind`, since
        /// `kind` names the event.
        #[serde(rename = "row_kind")]
        kind: String,
        /// The iteration.
        iter: u32,
        /// The most iterations the loop runs, if known.
        limit: Option<u32>,
        /// The value of the target of this run (`progress::Kind::target`), when the row carries
        /// one; else the value of the kind holds. Left out of the JSON when none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<f64>,
        /// One value per field of the kind.
        values: Vec<f64>,
        /// How many loops of the step were open when this loop got its first row or stop
        /// (0 is the outermost).
        depth: u8,
    },
    /// How a loop of the step stopped (`Live::stop`). It follows the last row of its loop.
    Stop {
        /// The event kind of the loop. Written as `row_kind`.
        #[serde(rename = "row_kind")]
        kind: String,
        /// The stop reason, one of the stops of the kind.
        code: String,
        /// The depth of the loop, as on its rows.
        depth: u8,
    },
    /// A step ends.
    StepEnd {
        /// How it ended.
        status: StepStatus,
        /// Kernel name to the backend that actually ran.
        backends: BTreeMap<String, String>,
    },
}

/// A record in `events.jsonl`: a step start, a diagnostic, a loop row or stop, or a step end.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Event {
    /// The step path.
    pub step: String,
    /// What happened.
    #[serde(flatten)]
    pub body: EventBody,
}

/// A named numeric value recorded per step or per iteration.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Metric {
    /// The step path.
    pub step: String,
    /// The sequence number within the step.
    pub seq: u32,
    /// The iteration, if the value is per iteration.
    pub iter: Option<u32>,
    /// The metric name.
    pub name: String,
    /// The value. Always finite.
    pub value: f64,
}

/// A diagnostic with its task key and sequence number.
pub type SeqDiag = (Option<TaskKey>, u32, Diagnostic);

/// Collects diagnostics and metrics of one step.
///
/// For parallel code, give each task key its own buffer. Then [`EventBuf::take_sorted`] gives
/// the same output whatever order the buffers were appended in. This holds for diagnostics
/// and for metrics (record them with [`EventBuf::metric_in`]). Only when one task key is in
/// more than one buffer must the append order not depend on threads.
#[derive(Default, Debug)]
pub struct EventBuf {
    diags: Vec<SeqDiag>,
    next_seq: BTreeMap<Option<TaskKey>, u32>,
    metrics: Vec<(Option<TaskKey>, u32, Metric)>,
    next_metric_seq: BTreeMap<Option<TaskKey>, u32>,
    live: Live,
}

fn bump(next: &mut BTreeMap<Option<TaskKey>, u32>, task: Option<TaskKey>, what: &str) -> u32 {
    let n = next.entry(task).or_insert(0);
    let seq = *n;
    let Some(after) = n.checked_add(1) else {
        panic!("{what} sequence number overflow");
    };
    *n = after;
    seq
}

impl EventBuf {
    /// Sets the live handle. A metric is copied to it when it reaches this buffer: at
    /// [`EventBuf::metric_in`], and for the metrics of task buffers at [`EventBuf::append`].
    /// The record is not changed.
    pub fn set_live(&mut self, l: Live) {
        self.live = l;
    }

    /// Records a diagnostic and assigns the next sequence number of its task key.
    ///
    /// # Panics
    ///
    /// Panics if one task key gets more than `u32::MAX` diagnostics.
    pub fn diag(&mut self, task: Option<TaskKey>, d: Diagnostic) {
        let seq = bump(&mut self.next_seq, task, "diagnostic");
        self.diags.push((task, seq, d));
    }

    /// The number of diagnostics recorded so far: a point for [`EventBuf::drop_diags_since`].
    #[must_use]
    pub fn diag_mark(&self) -> usize {
        self.diags.len()
    }

    /// Drops the diagnostics recorded after `mark` ([`EventBuf::diag_mark`]), for a caller that
    /// takes back the work that noted them. Metrics stay.
    pub fn drop_diags_since(&mut self, mark: usize) {
        self.diags.truncate(mark);
    }

    /// Records a metric from serial code, with no task key. See [`EventBuf::metric_in`].
    ///
    /// # Panics
    ///
    /// Panics if there are more than `u32::MAX` metrics.
    pub fn metric(&mut self, iter: Option<u32>, name: &str, value: f64) {
        self.metric_in(None, iter, name, value);
    }

    /// Records a metric of a task and assigns the next metric sequence number of its task
    /// key. The step is left empty for the runner to fill. [`EventBuf::take_sorted`] orders
    /// metrics by task key and sequence number, so parallel tasks can record into their own
    /// buffers.
    ///
    /// A negative zero is stored as zero. A value that is NaN or infinite is not recorded.
    /// Instead a warning `API0005` is recorded with the metric name in its payload, so the
    /// loss shows in the events.
    ///
    /// # Panics
    ///
    /// Panics if one task key gets more than `u32::MAX` metrics.
    pub fn metric_in(&mut self, task: Option<TaskKey>, iter: Option<u32>, name: &str, value: f64) {
        if !value.is_finite() {
            let d = Diagnostic::new(crate::diag::API0005, "metric value not finite")
                .with_payload(serde_json::json!({ "metric": name, "iter": iter }));
            self.diag(task, d);
            return;
        }
        let seq = bump(&mut self.next_metric_seq, task, "metric");
        let value = if value == 0.0 { 0.0 } else { value };
        self.live.metric(seq, task.map(|t| t.0), iter, name, value);
        self.metrics.push((
            task,
            seq,
            Metric {
                step: String::new(),
                seq: 0,
                iter,
                name: name.to_owned(),
                value,
            },
        ));
    }

    /// Adds the records of `other`. Keeps its per-task order and continues each task's
    /// sequence numbers after the ones already here.
    pub fn append(&mut self, other: EventBuf) {
        for (task, _, d) in other.diags {
            self.diag(task, d);
        }
        for (task, _, m) in other.metrics {
            let seq = bump(&mut self.next_metric_seq, task, "metric");
            self.live
                .metric(seq, task.map(|t| t.0), m.iter, &m.name, m.value);
            self.metrics.push((task, seq, m));
        }
    }

    /// Takes all records. Diagnostics are sorted by `(task, seq)` with `None` first. Metrics
    /// are sorted the same way and then numbered `0, 1, 2, ...` in that order. The buffer is
    /// empty afterwards.
    ///
    /// The runner calls this once per step. Sequence numbering restarts after it.
    pub fn take_sorted(&mut self) -> (Vec<SeqDiag>, Vec<Metric>) {
        let mut diags = std::mem::take(&mut self.diags);
        diags.sort_by_key(|(t, s, _)| (*t, *s));
        self.next_seq.clear();
        let mut metrics = std::mem::take(&mut self.metrics);
        metrics.sort_by_key(|(t, s, _)| (*t, *s));
        self.next_metric_seq.clear();
        let metrics = metrics
            .into_iter()
            .zip(0u32..)
            .map(|((_, _, m), seq)| Metric { seq, ..m })
            .collect();
        (diags, metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(msg: &str) -> Diagnostic {
        Diagnostic::new(crate::diag::API0001, msg)
    }

    #[test]
    fn event_json_shape() {
        let e = Event {
            step: "a.b".into(),
            body: EventBody::Diagnostic {
                task: Some(TaskKey(3)),
                seq: 0,
                diagnostic: Box::new(d("x")),
            },
        };
        let v = serde_json::to_value(&e).unwrap();
        let o = v.as_object().unwrap();
        for k in ["step", "kind", "task", "seq", "diagnostic"] {
            assert!(o.contains_key(k), "missing {k}");
        }
        assert_eq!(o["kind"], "diagnostic");
        assert_eq!(o["task"], 3);
        let back: Event = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn step_end_json() {
        let e = Event {
            step: "a".into(),
            body: EventBody::StepEnd {
                status: StepStatus::Ok,
                backends: BTreeMap::new(),
            },
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"step":"a","kind":"step_end","status":"ok","backends":{}}"#
        );
    }

    fn task_buf(task: Option<TaskKey>, n: usize) -> EventBuf {
        let mut b = EventBuf::default();
        for i in 0..n {
            b.diag(task, d(&format!("{task:?}-{i}")));
        }
        b
    }

    fn keys() -> Vec<Option<TaskKey>> {
        vec![Some(TaskKey(3)), Some(TaskKey(1)), None, Some(TaskKey(2))]
    }

    #[test]
    fn sorted_by_task_then_seq() {
        let mut fwd = EventBuf::default();
        for k in keys() {
            fwd.append(task_buf(k, 2));
        }
        let mut rev = EventBuf::default();
        for k in keys().into_iter().rev() {
            rev.append(task_buf(k, 2));
        }
        let (a, _) = fwd.take_sorted();
        let (b, _) = rev.take_sorted();
        assert_eq!(a, b);
        assert_eq!(a[0].0, None);
        let order: Vec<_> = a.iter().map(|(t, s, _)| (*t, *s)).collect();
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(order, sorted);
    }

    #[test]
    fn append_continues_seq() {
        let t = Some(TaskKey(1));
        let mut a = task_buf(t, 1);
        a.append(task_buf(t, 2));
        let (out, _) = a.take_sorted();
        let seqs: Vec<u32> = out.iter().map(|x| x.1).collect();
        assert_eq!(seqs, [0, 1, 2]);
        assert_eq!(out[1].2.message, "Some(TaskKey(1))-0");
    }

    #[test]
    fn payload_keys_sorted() {
        let mut m = serde_json::Map::new();
        m.insert("b".into(), 1.into());
        m.insert("a".into(), 2.into());
        let e = Event {
            step: "s".into(),
            body: EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d("x").with_payload(serde_json::Value::Object(m))),
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""payload":{"a":2,"b":1}"#), "{s}");
    }

    #[test]
    fn metrics_sequenced_and_zero_normalised() {
        let mut b = EventBuf::default();
        b.metric(Some(1), "hpwl", -0.0);
        b.metric(None, "n", 2.0);
        let mut c = EventBuf::default();
        c.metric(None, "m", 1.0);
        b.append(c);
        let (diags, m) = b.take_sorted();
        assert_eq!(diags.len(), 0);
        assert_eq!(m.iter().map(|x| x.seq).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(m[0].value.is_sign_positive());
        assert_eq!(b.take_sorted().1.len(), 0);
    }

    #[test]
    fn task_metrics_sorted_like_diagnostics() {
        let bufs = |order: &[u64]| {
            let mut all = EventBuf::default();
            for &t in order {
                let mut b = EventBuf::default();
                b.metric_in(
                    Some(TaskKey(t)),
                    None,
                    "a",
                    f64::from(u32::try_from(t).unwrap()),
                );
                b.metric_in(Some(TaskKey(t)), Some(1), "b", 0.5);
                all.append(b);
            }
            all.take_sorted().1
        };
        let fwd = bufs(&[0, 1, 2, 3]);
        assert_eq!(fwd, bufs(&[3, 1, 0, 2]));
        assert_eq!(
            fwd.iter().map(|m| m.seq).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5, 6, 7]
        );
        assert_eq!(fwd[2].value.to_bits(), 1.0f64.to_bits());
    }

    #[test]
    fn non_finite_metric_gives_diagnostic() {
        let mut b = EventBuf::default();
        b.metric(Some(2), "a", f64::NAN);
        b.metric(None, "b", f64::INFINITY);
        b.metric(None, "c", f64::NEG_INFINITY);
        let (diags, m) = b.take_sorted();
        assert_eq!(m.len(), 0);
        assert_eq!(diags.len(), 3);
        for (i, (task, seq, dg)) in diags.iter().enumerate() {
            assert_eq!(*task, None);
            assert_eq!(*seq as usize, i);
            assert_eq!(dg.code().as_str(), "API0005");
            assert_eq!(dg.severity(), crate::diag::Severity::Warning);
        }
        assert_eq!(diags[0].2.payload["metric"], "a");
        assert_eq!(diags[0].2.payload["iter"], 2);
    }

    #[test]
    fn seq_restarts_after_take() {
        let mut b = task_buf(Some(TaskKey(1)), 2);
        let _ = b.take_sorted();
        b.diag(Some(TaskKey(1)), d("again"));
        let (out, _) = b.take_sorted();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, 0);
    }

    #[test]
    fn row_and_stop_json() {
        let e = Event {
            step: "a".into(),
            body: EventBody::Row {
                kind: "k.iter".into(),
                iter: 3,
                limit: Some(10),
                target: None,
                values: vec![1.5, -2.0],
                depth: 1,
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(
            s,
            r#"{"step":"a","kind":"row","row_kind":"k.iter","iter":3,"limit":10,"values":[1.5,-2.0],"depth":1}"#
        );
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
        let e = Event {
            step: "a".into(),
            body: EventBody::Stop {
                kind: "k.iter".into(),
                code: "converged".into(),
                depth: 0,
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(
            s,
            r#"{"step":"a","kind":"stop","row_kind":"k.iter","code":"converged","depth":0}"#
        );
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
    }

    #[test]
    fn step_begin_json() {
        let e = Event {
            step: "a".into(),
            body: EventBody::StepBegin {
                command: "place.run".into(),
                pipeline: None,
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert_eq!(
            s,
            r#"{"step":"a","kind":"step_begin","command":"place.run"}"#
        );
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
    }

    #[test]
    fn metric_json() {
        let m = Metric {
            step: "a".into(),
            seq: 1,
            iter: Some(4),
            name: "hpwl".into(),
            value: 1.5,
        };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(
            s,
            r#"{"step":"a","seq":1,"iter":4,"name":"hpwl","value":1.5}"#
        );
        assert_eq!(serde_json::from_str::<Metric>(&s).unwrap(), m);
    }
}
