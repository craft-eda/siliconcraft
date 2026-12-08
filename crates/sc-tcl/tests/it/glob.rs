//! `glob`: sorted, bounded, only under the folder of the script and the library folders, and
//! recorded in `script.json`.

use sc_app::session::CancelHandle;

use crate::{registry, run_tcl};

/// The code of the error of `body` as the script prints it: `SC <code>` or `ok`.
const CODE: &str = "proc code {body} {\n\
    if {[catch {uplevel 1 $body} m o]} {\n\
        return [lrange [dict get $o -errorcode] 0 1]\n\
    }\n\
    return ok\n\
}\n";

fn touch(p: &std::path::Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"").unwrap();
}

#[test]
fn glob_lists_sorted_paths_by_kind_and_records_them() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().canonicalize().unwrap();
    for f in [
        "a/y.lef",
        "a/x.lef",
        "a/.hidden.lef",
        "a/sub/z.lef",
        "a/b.txt",
    ] {
        touch(&d.join(f));
    }
    let ds = d.display();
    let r = run_tcl(
        registry(&CancelHandle::default()),
        &d,
        "r",
        &format!(
            "\
print [glob -directory {ds} a/*.lef]
print [glob {ds}/a/*.lef {ds}/a/x.lef]
print [glob -types d {ds}/a/*]
print [glob -types f -directory {ds} a/*]
print [glob -types {{f d}} -directory {ds} -- a/*]
print [glob -directory {ds} a/*/z.lef a/?.txt]
print [glob -directory {ds} a/.h*]
print <[glob -nocomplain -directory {ds} a/none*]>
"
        ),
    );
    assert_eq!(r.report.error, None);
    let p = |f: &str| format!("{ds}/{f}");
    assert_eq!(
        r.printed(),
        [
            format!("{} {}", p("a/x.lef"), p("a/y.lef")),
            format!("{} {}", p("a/x.lef"), p("a/y.lef")),
            p("a/sub"),
            format!("{} {} {}", p("a/b.txt"), p("a/x.lef"), p("a/y.lef")),
            format!(
                "{} {} {} {}",
                p("a/b.txt"),
                p("a/sub"),
                p("a/x.lef"),
                p("a/y.lef")
            ),
            format!("{} {}", p("a/b.txt"), p("a/sub/z.lef")),
            p("a/.hidden.lef"),
            "<>".to_owned(),
        ]
    );
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("r/script.json")).unwrap()).unwrap();
    let globs = rec["globs"].as_array().unwrap();
    assert_eq!(globs.len(), 8, "{rec}");
    assert_eq!(globs[0]["patterns"], serde_json::json!(["a/*.lef"]));
    assert_eq!(globs[0]["directory"], serde_json::json!(ds.to_string()));
    assert_eq!(
        globs[0]["paths"],
        serde_json::json!([p("a/x.lef"), p("a/y.lef")])
    );
    assert_eq!(globs[7]["paths"], serde_json::json!([]));
}

#[test]
fn glob_refuses_other_folders_options_and_forms() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().canonicalize().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let o = outside.path().canonicalize().unwrap();
    touch(&o.join("far.lef"));
    touch(&d.join("a/x.lef"));
    std::os::unix::fs::symlink(&o, d.join("away")).unwrap();
    std::os::unix::fs::symlink(o.join("far.lef"), d.join("a/far.lef")).unwrap();
    let (ds, os) = (d.display(), o.display());
    let r = run_tcl(
        registry(&CancelHandle::default()),
        &d,
        "r",
        &format!(
            "{CODE}\
print [code {{glob {os}/*}}]
print [code {{glob {os}/far.lef}}]
print [code {{glob {ds}/away/*}}]
print [code {{glob {ds}/a/*}}]
print [code {{glob *}}]
print [code {{glob -tails {ds}/a/*}}]
print [code {{glob -types l {ds}/a/*}}]
print [code {{glob {{{ds}/a/[xy].lef}}}}]
print [code {{glob {{{ds}/a/{{x,y}}.lef}}}}]
print [code {{glob {ds}/a/none*}}]
print [code {{glob -directory {ds}}}]
"
        ),
    );
    assert_eq!(r.report.error, None);
    assert_eq!(
        r.printed(),
        [
            "SC APP1329",
            "SC APP1329",
            "SC APP1329",
            // The link in the folder resolves outside.
            "SC APP1329",
            // A relative pattern is relative to the current folder, which is not the script's.
            "SC APP1329",
            "SC APP1330",
            "SC APP1330",
            "SC APP1330",
            "SC APP1330",
            "SC APP1332",
            // A wrong number of words is a plain Tcl error.
            "NONE",
        ]
    );
}

#[test]
fn glob_has_a_bound_on_its_paths() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().canonicalize().unwrap();
    let many = d.join("many");
    std::fs::create_dir(&many).unwrap();
    for i in 0..=sc_app::script::GLOB_MAX_PATHS {
        std::fs::write(many.join(format!("f{i}")), b"").unwrap();
    }
    let r = run_tcl(
        registry(&CancelHandle::default()),
        &d,
        "r",
        &format!("glob {}/many/*\n", d.display()),
    );
    let e = r.report.error.unwrap();
    assert_eq!(e.code(), "APP1331");
    assert!(
        e.diagnostic().message.contains("10000"),
        "{}",
        e.diagnostic().message
    );
}
