//! Events and metrics: deterministic records of a run, and the buffer that collects them.
//!
//! Events are ordered by step, task key and sequence number. They carry no wall-clock time,
//! progress or host data.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diag::Diagnostic;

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
    },
    /// A diagnostic raised inside a step.
    Diagnostic {
        /// The task that raised it, if it came from parallel work.
        task: Option<TaskKey>,
        /// The sequence number within the task key.
        seq: u32,
        /// The diagnostic.
        diagnostic: Diagnostic,
    },
    /// A step ends.
    StepEnd {
        /// How it ended.
        status: StepStatus,
        /// Kernel name to the backend that actually ran.
        backends: BTreeMap<String, String>,
    },
}

/// A record in `events.jsonl`: a step start, a diagnostic or a step end.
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
/// the same output whatever order the buffers were appended in. Only when one task key is in
/// more than one buffer must the append order not depend on threads.
#[derive(Default, Debug)]
pub struct EventBuf {
    diags: Vec<SeqDiag>,
    next_seq: BTreeMap<Option<TaskKey>, u32>,
    metrics: Vec<Metric>,
}

impl EventBuf {
    fn next(&mut self, task: Option<TaskKey>) -> u32 {
        let n = self.next_seq.entry(task).or_insert(0);
        let seq = *n;
        *n += 1;
        seq
    }

    /// Records a diagnostic and assigns the next sequence number of its task key.
    pub fn diag(&mut self, task: Option<TaskKey>, d: Diagnostic) {
        let seq = self.next(task);
        self.diags.push((task, seq, d));
    }

    /// Records a metric and assigns the next metric sequence number. The step is left empty
    /// for the runner to fill. Call it from serial code only.
    ///
    /// A value that is NaN or infinite is not recorded and gives `false`. A negative zero is
    /// stored as zero.
    #[must_use = "false means the value was not finite and was not recorded"]
    pub fn metric(&mut self, iter: Option<u32>, name: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let seq = u32::try_from(self.metrics.len()).unwrap_or(u32::MAX);
        self.metrics.push(Metric {
            step: String::new(),
            seq,
            iter,
            name: name.to_owned(),
            value: if value == 0.0 { 0.0 } else { value },
        });
        true
    }

    /// Adds the records of `other`. Keeps its per-task order and continues each task's
    /// sequence numbers after the ones already here.
    pub fn append(&mut self, other: EventBuf) {
        for (task, _, d) in other.diags {
            self.diag(task, d);
        }
        for mut m in other.metrics {
            m.seq = u32::try_from(self.metrics.len()).unwrap_or(u32::MAX);
            self.metrics.push(m);
        }
    }

    /// Takes all records. Diagnostics are sorted by `(task, seq)` with `None` first, metrics
    /// are in sequence order. The buffer is empty afterwards.
    pub fn take_sorted(&mut self) -> (Vec<SeqDiag>, Vec<Metric>) {
        let mut diags = std::mem::take(&mut self.diags);
        diags.sort_by_key(|(t, s, _)| (*t, *s));
        self.next_seq.clear();
        let mut metrics = std::mem::take(&mut self.metrics);
        metrics.sort_by_key(|m| m.seq);
        (diags, metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::Code;

    fn d(msg: &str) -> Diagnostic {
        Diagnostic::note(Code::new("API0001"), msg)
    }

    #[test]
    fn event_json_shape() {
        let e = Event {
            step: "a.b".into(),
            body: EventBody::Diagnostic {
                task: Some(TaskKey(3)),
                seq: 0,
                diagnostic: d("x"),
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
                diagnostic: d("x").with_payload(serde_json::Value::Object(m)),
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains(r#""payload":{"a":2,"b":1}"#), "{s}");
    }

    #[test]
    fn metrics_finite_and_sequenced() {
        let mut b = EventBuf::default();
        assert!(!b.metric(None, "x", f64::NAN));
        assert!(!b.metric(None, "x", f64::INFINITY));
        assert!(b.metric(Some(1), "hpwl", -0.0));
        assert!(b.metric(None, "n", 2.0));
        let mut c = EventBuf::default();
        assert!(c.metric(None, "m", 1.0));
        b.append(c);
        let (_, m) = b.take_sorted();
        assert_eq!(m.iter().map(|x| x.seq).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(m[0].value.is_sign_positive());
        assert_eq!(b.take_sorted().1.len(), 0);
    }
}
