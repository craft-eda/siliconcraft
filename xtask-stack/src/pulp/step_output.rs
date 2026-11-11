//! The printed output of a flow step (`sc run --print-output`) as the corpus rows keep it.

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
    Some(shorten(value))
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
