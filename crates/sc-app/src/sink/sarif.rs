//! The SARIF sink: diagnostics as a SARIF 2.1.0 log, deterministic.
//!
//! `artifactLocation.uri` is the file path exactly as the diagnostic gives it: a relative path
//! stays relative. The die position (`at`) of an object location is not emitted.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use craft_api::diag::{CodeInfo, Diagnostic, Location, Severity};
use craft_api::event::{Event, EventBody};
use serde_json::{Value, json};

use super::{Sink, io_error};
use craft_cmd_base::BuildId;

/// Our diagnostic field and the SARIF field it becomes. Used by the reference pages.
pub const SARIF_MAPPING: &[(&str, &str)] = &[
    ("code", "result.ruleId"),
    ("severity", "result.level (error, warning, note)"),
    ("message", "result.message.text"),
    ("step", "result.properties.step"),
    (
        "location span file",
        "physicalLocation.artifactLocation.uri",
    ),
    ("location span start", "physicalLocation.region.byteOffset"),
    (
        "location span end minus start",
        "physicalLocation.region.byteLength",
    ),
    ("location object", "logicalLocations[0] (kind object)"),
    ("code summary", "rule.shortDescription.text"),
    ("code explanation", "rule.fullDescription.text"),
    ("build id", "tool.driver.version"),
];

fn level(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

fn location(l: &Location) -> Value {
    match l {
        Location::Span { file, start, end } => json!({
            "physicalLocation": {
                "artifactLocation": { "uri": file },
                "region": {
                    "byteOffset": start,
                    "byteLength": end.saturating_sub(*start),
                },
            },
        }),
        Location::Object { obj, .. } => json!({
            "logicalLocations": [{ "name": obj.to_string(), "kind": "object" }],
        }),
    }
}

fn result(step: &str, d: &Diagnostic) -> Value {
    json!({
        "ruleId": d.code().as_str(),
        "level": level(d.severity()),
        "message": { "text": d.message },
        "locations": d.locations.iter().map(location).collect::<Vec<_>>(),
        "properties": { "step": step },
    })
}

/// Builds the SARIF log: one run, one result per diagnostic event in event order. The rules
/// are the codes used, sorted. A code missing from `codes` gets a rule with only its id.
#[must_use]
pub fn sarif(events: &[Event], codes: &[CodeInfo], build: &BuildId) -> Value {
    let diags: Vec<(&str, &Diagnostic)> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some((e.step.as_str(), &**diagnostic)),
            _ => None,
        })
        .collect();
    let used: BTreeSet<&str> = diags.iter().map(|(_, d)| d.code().as_str()).collect();
    let rules: Vec<Value> = used
        .iter()
        .map(|id| match codes.iter().find(|c| c.code.as_str() == *id) {
            Some(c) => json!({
                "id": id,
                "shortDescription": { "text": c.summary },
                "fullDescription": { "text": c.explanation },
            }),
            None => json!({ "id": id }),
        })
        .collect();
    let results: Vec<Value> = diags.iter().map(|(s, d)| result(s, d)).collect();
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": { "driver": {
                "name": "siliconcraft",
                "version": build.text,
                "rules": rules,
            } },
            "results": results,
        }],
    })
}

/// Collects events and writes the SARIF log in `finish`.
#[derive(Debug)]
pub struct SarifSink {
    path: PathBuf,
    codes: Vec<CodeInfo>,
    build: BuildId,
    events: Vec<Event>,
}

impl SarifSink {
    /// Checks that the file can be created. An existing file is replaced in `finish`.
    ///
    /// # Errors
    ///
    /// `IO0002` if the file cannot be created.
    pub fn create(path: &Path, codes: Vec<CodeInfo>, build: BuildId) -> Result<Self, Diagnostic> {
        std::fs::File::create(path).map_err(|e| io_error("create", path, &e))?;
        Ok(Self {
            path: path.to_path_buf(),
            codes,
            build,
            events: Vec::new(),
        })
    }
}

impl Sink for SarifSink {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        self.events.extend_from_slice(events);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        let log = sarif(&self.events, &self.codes, &self.build);
        let mut text = serde_json::to_string_pretty(&log)
            .map_err(|e| io_error("write", &self.path, &std::io::Error::other(e)))?;
        text.push('\n');
        std::fs::write(&self.path, text).map_err(|e| io_error("write", &self.path, &e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::{Code, ObjRef};
    use craft_core::id::InstId;

    const A: Code = Code::error("APP0001");
    const B: Code = Code::warning("DB0001");

    fn infos() -> Vec<CodeInfo> {
        vec![
            CodeInfo {
                code: B,
                summary: "b summary",
                explanation: "b explanation",
            },
            CodeInfo {
                code: A,
                summary: "a summary",
                explanation: "a explanation",
            },
        ]
    }

    fn ev(step: &str, d: Diagnostic) -> Event {
        Event {
            step: step.into(),
            body: EventBody::Diagnostic {
                task: None,
                seq: 0,
                diagnostic: Box::new(d),
            },
        }
    }

    fn events() -> Vec<Event> {
        vec![
            ev(
                "a/b",
                Diagnostic::new(A, "bad").at(Location::Span {
                    file: "x.lib".into(),
                    start: 10,
                    end: 25,
                }),
            ),
            ev(
                "c",
                Diagnostic::new(B, "odd").at(Location::Object {
                    obj: ObjRef::Inst(InstId::new(3)),
                    at: None,
                }),
            ),
            ev("c", Diagnostic::new(B, "again")),
        ]
    }

    #[test]
    fn sarif_shape() {
        let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
        let v = sarif(&events(), &infos(), &build);
        assert_eq!(v["version"], "2.1.0");
        assert_eq!(
            v["$schema"],
            "https://json.schemastore.org/sarif-2.1.0.json"
        );
        let run = &v["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "siliconcraft");
        assert_eq!(run["tool"]["driver"]["version"], build.text.as_str());
        let r = run["results"].as_array().unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0]["level"], "error");
        assert_eq!(r[0]["ruleId"], "APP0001");
        assert_eq!(r[0]["properties"]["step"], "a/b");
        let region = &r[0]["locations"][0]["physicalLocation"]["region"];
        assert_eq!(region["byteOffset"], 10);
        assert_eq!(region["byteLength"], 15);
        assert_eq!(
            r[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
            "x.lib"
        );
        assert_eq!(r[1]["level"], "warning");
        assert_eq!(
            r[1]["locations"][0]["logicalLocations"][0]["name"],
            "inst#3"
        );
        assert_eq!(
            r[1]["locations"][0]["logicalLocations"][0]["kind"],
            "object"
        );
        let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
        let ids: Vec<&str> = rules.iter().map(|x| x["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["APP0001", "DB0001"]);
        assert_eq!(rules[0]["shortDescription"]["text"], "a summary");
        assert_eq!(rules[0]["fullDescription"]["text"], "a explanation");
    }

    #[test]
    fn sarif_no_events() {
        let build = BuildId::from_parts("0.0.0", None, false);
        let v = sarif(&[], &infos(), &build);
        assert_eq!(v["version"], "2.1.0");
        let run = &v["runs"][0];
        assert_eq!(run["results"].as_array().unwrap().len(), 0);
        assert_eq!(run["tool"]["driver"]["rules"].as_array().unwrap().len(), 0);
        assert_eq!(run["tool"]["driver"]["version"], "0.0.0+unknown");
    }

    #[test]
    fn sarif_ignores_non_diagnostic_events() {
        let begin = Event {
            step: "a".into(),
            body: EventBody::StepBegin {
                command: "db.stats".into(),
                pipeline: None,
            },
        };
        let build = BuildId::from_parts("0.0.0", None, false);
        let v = sarif(&[begin], &infos(), &build);
        assert_eq!(v["runs"][0]["results"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn sarif_file_is_stable() {
        let build = BuildId::from_parts("0.0.0", None, false);
        let t = tempfile::tempdir().unwrap();
        let write = |name: &str| {
            let p = t.path().join(name);
            let mut s = SarifSink::create(&p, infos(), build.clone()).unwrap();
            s.events(&events()).unwrap();
            s.finish().unwrap();
            std::fs::read(p).unwrap()
        };
        let a = write("a.sarif");
        assert_eq!(a, write("b.sarif"));
        let back: Value = serde_json::from_slice(&a).unwrap();
        assert_eq!(back, sarif(&events(), &infos(), &build));
    }

    #[test]
    fn create_in_missing_dir_is_io_error() {
        let t = tempfile::tempdir().unwrap();
        let build = BuildId::from_parts("0.0.0", None, false);
        let e = SarifSink::create(&t.path().join("no/such/x.sarif"), vec![], build).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
    }
}
