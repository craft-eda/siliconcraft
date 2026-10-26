//! Field paths into command params, for the `inputs`, `outputs` and `plain_strings` of a
//! command.
//!
//! A field path is the name of a top-level param (`path`) or dot-separated field names
//! (`design.sdc`). A field that holds a list of objects is written with `[]` (`libs[].path`),
//! which stands for every element. The last field is never written with `[]`; it is a
//! `string`, an optional `string` or an array of `string`. A param that holds a string
//! below a map, a tuple, a list of lists, an enum with fields or a recursive type is refused
//! (`nested_strings`), not skipped.

use serde_json::{Map, Value};

/// How deep the schema walk goes. A deeper type is refused.
const MAX_DEPTH: usize = 8;

/// One field of a field path.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) struct Seg<'a> {
    pub(crate) name: &'a str,
    /// True for `name[]`: the field is a list of objects, and the path goes into each one.
    pub(crate) each: bool,
}

/// The fields of `spec`, or `None` if it is empty, has an empty field name, or ends in `[]`.
pub(crate) fn parse(spec: &str) -> Option<Vec<Seg<'_>>> {
    let segs: Vec<Seg<'_>> = spec
        .split('.')
        .map(|s| {
            let (name, each) = s.strip_suffix("[]").map_or((s, false), |n| (n, true));
            (!name.is_empty() && !name.contains(['[', ']'])).then_some(Seg { name, each })
        })
        .collect::<Option<_>>()?;
    (!segs.last()?.each).then_some(segs)
}

/// True if the schema `type` is `t` or a list of types that has `t`.
fn has_type(node: &Value, t: &str) -> bool {
    match &node["type"] {
        Value::String(s) => s == t,
        Value::Array(a) => a.iter().any(|x| x == t),
        _ => false,
    }
}

/// True if a schema property is a `string`, an optional `string` or an array of `string`.
pub(crate) fn is_path(prop: &Value) -> bool {
    has_type(prop, "string") || (has_type(prop, "array") && has_type(&prop["items"], "string"))
}

/// A param shape the field paths cannot describe.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unsupported {
    /// The field path of the param, empty for the top level.
    pub(crate) field: String,
    pub(crate) why: &'static str,
}

/// The one real arm of an `anyOf`, `oneOf` or `allOf` next to `null` (an optional field).
fn single_arm(node: &Value) -> Option<&Value> {
    ["anyOf", "oneOf", "allOf"].iter().find_map(|k| {
        let arms = node[*k].as_array()?;
        let mut real = arms.iter().filter(|a| a["type"] != "null");
        match (real.next(), real.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    })
}

/// Follows `$ref` and `single_arm` to the schema that describes the fields. `refs` holds the
/// refs followed on the way down; following one twice is a cycle.
fn resolve_tracked<'a>(
    root: &'a Value,
    mut node: &'a Value,
    refs: &mut Vec<String>,
) -> Result<&'a Value, &'static str> {
    for _ in 0..MAX_DEPTH {
        if let Some(r) = node["$ref"].as_str() {
            let Some(target) = r.strip_prefix('#').and_then(|p| root.pointer(p)) else {
                return Err("a reference that is not local");
            };
            if refs.iter().any(|x| x == r) {
                return Err("a recursive type");
            }
            refs.push(r.to_owned());
            node = target;
        } else if let Some(one) = single_arm(node) {
            node = one;
        } else {
            return Ok(node);
        }
    }
    Err("types nested too deeply")
}

/// Resolution along a field path that is being checked; the path bounds it.
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    resolve_tracked(root, node, &mut Vec::new()).unwrap_or(node)
}

/// True if `spec` is a field path to a string, an optional string or an array of strings
/// in the params `schema`.
pub(crate) fn is_file_param(schema: &Value, spec: &str) -> bool {
    let Some(segs) = parse(spec) else {
        return false;
    };
    let mut node = resolve(schema, schema);
    for (i, seg) in segs.iter().enumerate() {
        let prop = &node["properties"][seg.name];
        if i + 1 == segs.len() {
            return is_path(prop);
        }
        let mut next = resolve(schema, prop);
        if seg.each {
            if !has_type(next, "array") {
                return false;
            }
            next = resolve(schema, &next["items"]);
        }
        node = next;
    }
    false
}

/// True if a string can be reached below `node`. Cycles and deep schemas count as yes.
fn holds_string(root: &Value, node: &Value, depth: usize) -> bool {
    if depth >= MAX_DEPTH * 2 || has_type(node, "string") {
        return true;
    }
    let deeper = |n: &Value| holds_string(root, n, depth + 1);
    if let Some(r) = node["$ref"].as_str() {
        return r
            .strip_prefix('#')
            .and_then(|p| root.pointer(p))
            .is_none_or(deeper);
    }
    let list = |k: &str| node[k].as_array().is_some_and(|a| a.iter().any(deeper));
    node["properties"]
        .as_object()
        .is_some_and(|p| p.values().any(deeper))
        || list("anyOf")
        || list("oneOf")
        || list("allOf")
        || list("prefixItems")
        || (node["items"].is_object() && deeper(&node["items"]))
        || (node["additionalProperties"].is_object() && deeper(&node["additionalProperties"]))
        || node["additionalProperties"] == true
}

/// True if every arm of an `anyOf` or `oneOf` is one constant: an enum without fields.
fn is_unit_enum(node: &Value) -> bool {
    ["anyOf", "oneOf"].iter().any(|k| {
        node[*k]
            .as_array()
            .is_some_and(|a| !a.is_empty() && a.iter().all(|x| x.get("const").is_some()))
    })
}

/// The field paths of the nested string params of `schema`: every string, optional string
/// or array of strings below a top-level object or list of objects, in schema order.
///
/// # Errors
/// A param below which a string is reachable but that is none of those: a map, a tuple, a
/// list of lists, an enum with fields, a recursive type or one nested too deeply.
pub(crate) fn nested_strings(schema: &Value) -> Result<Vec<String>, Unsupported> {
    let mut out = Vec::new();
    let mut refs = Vec::new();
    let root = resolve_tracked(schema, schema, &mut refs).map_err(|why| Unsupported {
        field: String::new(),
        why,
    })?;
    walk_schema(schema, root, "", &mut refs, &mut out)?;
    Ok(out)
}

fn walk_schema(
    root: &Value,
    node: &Value,
    prefix: &str,
    refs: &mut Vec<String>,
    out: &mut Vec<String>,
) -> Result<(), Unsupported> {
    let here = prefix.trim_end_matches('.').to_owned();
    let bad = |field: String, why| Err(Unsupported { field, why });
    if prefix.matches('.').count() >= MAX_DEPTH {
        return bad(here, "types nested too deeply");
    }
    let map = &node["additionalProperties"];
    if (map.is_object() && holds_string(root, map, 0)) || *map == true {
        return bad(here, "a map, or a flattened map");
    }
    let Some(props) = node["properties"].as_object() else {
        return Ok(());
    };
    for (name, prop) in props {
        let field = format!("{prefix}{name}");
        if is_path(prop) {
            if !prefix.is_empty() {
                out.push(field);
            }
            continue;
        }
        let depth = refs.len();
        let inner = resolve_tracked(root, prop, refs).map_err(|why| Unsupported {
            field: field.clone(),
            why,
        })?;
        if inner["properties"].is_object() {
            walk_schema(root, inner, &format!("{field}."), refs, out)?;
        } else if is_path(inner) {
            // A string behind a `$ref`, for example a name in a wrapper type: it is
            // classified like any other string. At the top level `APP0017` leaves it out.
            if !prefix.is_empty() {
                out.push(field);
            }
        } else if has_type(inner, "array") && inner.get("prefixItems").is_none() {
            let item = resolve_tracked(root, &inner["items"], refs).map_err(|why| Unsupported {
                field: field.clone(),
                why,
            })?;
            if item["properties"].is_object() {
                walk_schema(root, item, &format!("{field}[]."), refs, out)?;
            } else if holds_string(root, item, 0) && !is_unit_enum(item) {
                return bad(field, "a list of lists, or of a type that is not an object");
            }
        } else if holds_string(root, inner, 0) && !is_unit_enum(inner) {
            let why = if inner.get("prefixItems").is_some() {
                "a tuple"
            } else if inner["additionalProperties"].is_object() {
                "a map"
            } else {
                "an enum with fields, or another shape that holds strings"
            };
            return bad(field, why);
        }
        refs.truncate(depth);
    }
    Ok(())
}

/// The strings at the field path `spec` in `params`, in params order, and whether the
/// declared param is a list (a `[]` in the path, or a list at the end). `None` if the path
/// leads to no string or list in these params.
pub(crate) fn values<'a>(
    params: Option<&'a Map<String, Value>>,
    spec: &str,
) -> Option<(Vec<&'a str>, bool)> {
    let segs = parse(spec)?;
    let (first, rest) = segs.split_first()?;
    let child = params?.get(first.name)?;
    let mut walk = Walk::default();
    walk.step(child, first.each, rest);
    walk.found.then_some((walk.paths, walk.list))
}

#[derive(Default)]
struct Walk<'a> {
    paths: Vec<&'a str>,
    list: bool,
    found: bool,
}

impl<'a> Walk<'a> {
    /// `v` is the value of a field that is written `name[]` if `each` is set; `rest` is the
    /// path below it.
    fn step(&mut self, v: &'a Value, each: bool, rest: &[Seg<'_>]) {
        if each {
            self.list = true;
            let Some(items) = v.as_array() else {
                return;
            };
            self.found = true;
            for item in items {
                self.into(item, rest);
            }
        } else {
            self.into(v, rest);
        }
    }

    fn into(&mut self, v: &'a Value, rest: &[Seg<'_>]) {
        let Some((seg, below)) = rest.split_first() else {
            match v {
                Value::String(s) => {
                    self.found = true;
                    self.paths.push(s);
                }
                Value::Array(a) => {
                    self.found = true;
                    self.list = true;
                    self.paths.extend(a.iter().filter_map(Value::as_str));
                }
                _ => {}
            }
            return;
        };
        if let Some(child) = v.get(seg.name) {
            self.step(child, seg.each, below);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parse_forms() {
        assert_eq!(
            parse("libs[].path"),
            Some(vec![
                Seg {
                    name: "libs",
                    each: true
                },
                Seg {
                    name: "path",
                    each: false
                }
            ])
        );
        assert_eq!(parse("a").map(|s| s.len()), Some(1));
        for bad in [
            "", ".a", "a.", "a..b", "a[]", "a.b[]", "[].a", "a[0].b", "a[.b",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn values_walk() {
        let p = json!({
            "top": "t.lib",
            "list": ["a", "b"],
            "design": { "sdc": "d.sdc" },
            "libs": [ { "path": "x.lib" }, { "path": "y.lib" }, { "other": 1 } ]
        });
        let m = p.as_object();
        assert_eq!(values(m, "top"), Some((vec!["t.lib"], false)));
        assert_eq!(values(m, "list"), Some((vec!["a", "b"], true)));
        assert_eq!(values(m, "design.sdc"), Some((vec!["d.sdc"], false)));
        assert_eq!(
            values(m, "libs[].path"),
            Some((vec!["x.lib", "y.lib"], true))
        );
        assert_eq!(values(m, "design.nope"), None);
        assert_eq!(values(m, "nope[].path"), None);
        assert_eq!(values(m, "design[].sdc"), None);
        let empty = json!({ "libs": [] });
        assert_eq!(
            values(empty.as_object(), "libs[].path"),
            Some((vec![], true))
        );
        // An optional list that is null or absent has no entry.
        let null = json!({ "libs": null });
        assert_eq!(values(null.as_object(), "libs[].path"), None);
    }
}
