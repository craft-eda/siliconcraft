//! Declared command file paths shared by persistent and terminal execution.

use serde_json::Value;
use std::path::Path;

/// Makes declared field paths absolute, preserving the terminal shell rules.
pub fn absolutize<'a>(params: &mut Value, paths: impl Iterator<Item = &'a &'a str>) {
    for path in paths {
        let segments: Vec<_> = path.split('.').collect();
        walk(params, &segments, &mut |s| {
            if let Some(full) = absolute(s) {
                *s = full;
            }
        });
    }
}

fn walk(value: &mut Value, segments: &[&str], f: &mut dyn FnMut(&mut String)) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    let (name, each) = first
        .strip_suffix("[]")
        .map_or((*first, false), |n| (n, true));
    let Some(child) = value.get_mut(name) else {
        return;
    };
    if !rest.is_empty() {
        match child {
            Value::Array(items) if each => {
                for item in items {
                    walk(item, rest, f);
                }
            }
            other => walk(other, rest, f),
        }
        return;
    }
    match child {
        Value::String(s) => f(s),
        Value::Array(items) => {
            for item in items {
                if let Value::String(s) = item {
                    f(s);
                }
            }
        }
        _ => {}
    }
}

fn absolute(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let path = Path::new(s);
    let full = std::fs::canonicalize(path).ok().or_else(|| {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path.file_name()?;
        std::fs::canonicalize(dir).ok().map(|d| d.join(name))
    });
    full.or_else(|| std::path::absolute(path).ok())?
        .to_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn walk_reaches_nested_and_list_paths() {
        let mut value = serde_json::json!({"path": "a", "none": null, "design": {"sdc": "b"}, "libs": [{"path": "c"}, {"path": "d"}], "files": ["e", "f"]});
        let mut seen = Vec::new();
        for path in [
            "path",
            "none",
            "design.sdc",
            "libs[].path",
            "files",
            "missing.x",
        ] {
            let segments: Vec<&str> = path.split('.').collect();
            walk(&mut value, &segments, &mut |s| seen.push(s.clone()));
        }
        assert_eq!(seen, ["a", "b", "c", "d", "e", "f"]);
    }
}
