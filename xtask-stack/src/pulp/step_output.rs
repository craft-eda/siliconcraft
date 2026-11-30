//! The printed output of a flow step (`sc run --print-output`) and the size of its checkpoint,
//! as the corpus rows keep them.

use std::path::Path;

use serde_json::Value;

use super::results::Status;
use super::timing;

/// The longest array a row keeps. A longer one is replaced by its length.
pub(crate) const MAX_ARRAY: usize = 64;

/// The first JSON value of a step's log, with every array longer than `MAX_ARRAY` replaced by
/// its length (recursively). `None` unless the step ended `ok` and the log has a JSON value.
pub(crate) fn step_output(status: Status, log: &str) -> Option<Value> {
    if status != Status::Ok {
        return None;
    }
    let json = timing::first_json(log).ok()?;
    let value = serde_json::Deserializer::from_str(json)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    Some(shorten(stage_output(value)))
}

/// [`stage_output`] on the text of a printed output, written back as JSON text. An output that
/// does not parse is returned as it is.
pub(crate) fn unwrap_stage(json: &str) -> String {
    serde_json::from_str::<Value>(json).map_or_else(
        |_| json.to_owned(),
        |v| serde_json::to_string_pretty(&stage_output(v)).unwrap_or_else(|_| json.to_owned()),
    )
}

/// The output of the one stage that a `synthesize` window ran: the object has `stages` with one
/// name and the output of that stage under it. Every other output is as it is, so a row holds
/// the fields of the stage and not the wrapper of the window.
fn stage_output(value: Value) -> Value {
    let one = value
        .get("stages")
        .and_then(Value::as_array)
        .filter(|s| s.len() == 1)
        .and_then(|s| s[0].as_str())
        .map(str::to_owned);
    match one {
        Some(name) if value.get(&name).is_some() => value[&name].clone(),
        _ => value,
    }
}

/// The size in bytes of the checkpoint `<step>.sckpt` that the step wrote in `run_dir`
/// (`run-<step>`), read right after the step. `None` when there is none: the step did not
/// write one, or only the small alias of a query step in a multi-step run.
pub(crate) fn checkpoint_bytes(run_dir: &Path, step: &str) -> Option<u64> {
    std::fs::metadata(run_dir.join("checkpoints").join(format!("{step}.sckpt")))
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
}

fn shorten(v: Value) -> Value {
    match v {
        Value::Array(a) if a.len() > MAX_ARRAY => Value::from(a.len()),
        Value::Array(a) => Value::Array(a.into_iter().map(shorten).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| (k, shorten(x))).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_checkpoint_size_is_that_of_the_step_file_only() {
        let dir = std::env::temp_dir().join(format!("sc-ckpt-{}", std::process::id()));
        let cps = dir.join("checkpoints");
        std::fs::create_dir_all(&cps).unwrap();
        assert_eq!(checkpoint_bytes(&dir, "global"), None);
        std::fs::write(cps.join("global.alias"), b"xx").unwrap();
        std::fs::write(cps.join("legalize.sckpt"), vec![0u8; 7]).unwrap();
        assert_eq!(
            checkpoint_bytes(&dir, "global"),
            None,
            "an alias is not a checkpoint"
        );
        assert_eq!(checkpoint_bytes(&dir, "legalize"), Some(7));
        std::fs::write(cps.join("global.sckpt"), vec![0u8; 1234]).unwrap();
        assert_eq!(checkpoint_bytes(&dir, "global"), Some(1234));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_whole_json() {
        let log =
            "note: x\n{\n\"a\": {\"b\": [1, 2, {\"c\": null}], \"d\": \"s\"}, \"e\": 1.5\n}\n";
        assert_eq!(
            step_output(Status::Ok, log),
            Some(json!({"a": {"b": [1, 2, {"c": null}], "d": "s"}, "e": 1.5}))
        );
    }

    #[test]
    fn long_arrays_become_their_length() {
        let long: Vec<u32> = (0..65).collect();
        let kept: Vec<u32> = (0..64).collect();
        let nested: Vec<Value> = vec![json!({"x": long.clone()}); 2];
        let text = serde_json::to_string_pretty(&json!({
            "long": long, "kept": kept, "nested": nested
        }))
        .unwrap();
        let v = step_output(Status::Ok, &text).unwrap();
        assert_eq!(v["long"], 65);
        assert_eq!(v["kept"].as_array().unwrap().len(), 64);
        assert_eq!(v["nested"][1]["x"], 65);
    }

    #[test]
    fn a_failed_step_keeps_its_cost_and_has_no_output() {
        let log = "{\n\"a\": 1\n}\n";
        for s in [Status::Error, Status::Timeout, Status::Crash] {
            assert_eq!(step_output(s, log), None, "{s:?}");
        }
        assert_eq!(step_output(Status::Ok, "no json here"), None);
    }

    #[test]
    fn the_old_summary_keys_are_still_there() {
        let log = "{\n\"start\": {\"setup_wns_ps\": -300.0},\n\"end\": {\"setup_wns_ps\": -250.0, \"violating\": 30},\n\"rounds\": [{\"hold_endpoints\": 7}]\n}\n";
        let v = step_output(Status::Ok, log).unwrap();
        assert_eq!(v["end"]["setup_wns_ps"], -250.0);
        assert_eq!(v["end"]["violating"], 30);
        assert_eq!(v["start"]["setup_wns_ps"], -300.0);
        assert_eq!(v["rounds"][0]["hold_endpoints"], 7);
    }
}
