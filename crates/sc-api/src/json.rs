//! Canonical JSON: object keys in sorted order.
//!
//! `serde_json` keeps insertion order when its `preserve_order` feature is on, and the
//! workspace turns it on. Any JSON that is hashed or compared as bytes must go through
//! [`sorted`] first, so the bytes do not depend on the order keys were inserted.

use serde_json::Value;

/// A copy of `value` with the keys of every object in sorted order.
#[must_use]
pub fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), sorted(&m[k])))
                    .collect(),
            )
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// The canonical bytes of `value`: compact JSON with sorted keys.
///
/// # Panics
///
/// Never in practice: a [`Value`] always serialises.
#[must_use]
pub fn canonical_bytes(value: &Value) -> Vec<u8> {
    // A Value has string keys and finite numbers, so this cannot fail.
    serde_json::to_vec(&sorted(value)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn key_order_does_not_change_the_bytes() {
        let mut a = serde_json::Map::new();
        a.insert("b".into(), json!({"y": 1, "x": [ {"q": 1, "p": 2} ]}));
        a.insert("a".into(), json!(null));
        let mut b = serde_json::Map::new();
        b.insert("a".into(), json!(null));
        b.insert("b".into(), json!({"x": [ {"p": 2, "q": 1} ], "y": 1}));
        let (a, b) = (Value::Object(a), Value::Object(b));
        assert_ne!(
            serde_json::to_vec(&a).unwrap(),
            serde_json::to_vec(&b).unwrap()
        );
        assert_eq!(canonical_bytes(&a), canonical_bytes(&b));
        assert_eq!(
            String::from_utf8(canonical_bytes(&a)).unwrap(),
            r#"{"a":null,"b":{"x":[{"p":2,"q":1}],"y":1}}"#
        );
    }
}
