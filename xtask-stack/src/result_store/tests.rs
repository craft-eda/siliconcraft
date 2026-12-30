use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use super::store::{Address, Dest, Store, object_name, push, read_back};
use super::{Body, Entry, Loader, list, with_issues};

const TARGET: &str = "sc-pnr-sky130";
const STEM: &str = "20261101T000000Z-sc-pnr-sky130";

/// A small result file with an issue map and two designs.
fn sample(issues: &str) -> String {
    format!(
        "{{\n  \"siliconcraft_commit\": \"abc\",\n  \"siliconcraft_dirty\": false,\n  \"machine\": {{\"host_id\": \"h1\"}},\n  \"rows\": [{{\"status\": \"ok\"}}, {{\"status\": \"timeout\"}}],\n  \"issues\": {issues}\n}}\n"
    )
}

struct Fx {
    tmp: tempfile::TempDir,
}

impl Fx {
    fn new() -> Fx {
        Fx {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn p(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }
    fn dest(&self) -> Dest {
        Dest::Dir(self.p("store"))
    }
    fn store(&self) -> Store {
        Store {
            address: Address::Dir(self.p("store")),
            cache: self.p("cache"),
        }
    }
    /// Writes the file `<target>/<stem>.json` and returns its entry.
    fn file(&self, text: &str) -> (PathBuf, Entry) {
        let dir = self.p("runs").join(TARGET);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(format!("{STEM}.json"));
        std::fs::write(&f, text).unwrap();
        (f, Entry::of(TARGET, STEM, text).unwrap())
    }
    /// A pushed file: its entry.
    fn pushed(&self, text: &str) -> Entry {
        let (f, e) = self.file(text);
        push(&f, &self.dest()).unwrap();
        e
    }
}

fn zst(text: &str) -> Vec<u8> {
    zstd::encode_all(text.as_bytes(), 3).unwrap()
}

fn msg<T: std::fmt::Debug>(r: anyhow::Result<T>) -> String {
    format!("{:#}", r.unwrap_err())
}

#[test]
fn an_entry_has_the_fields_of_the_file_and_reads_back() {
    let e = Entry::of(TARGET, STEM, &sample("{\"a/x\": 5}")).unwrap();
    assert_eq!(e.target, TARGET);
    assert_eq!(e.date, "2026-11-01T00:00:00Z");
    assert_eq!(e.commit.as_deref(), Some("abc"));
    assert_eq!(e.dirty, Some(false));
    assert_eq!(e.host.as_deref(), Some("h1"));
    assert_eq!((e.passed, e.failed), (Some(1), Some(1)));
    assert_eq!(e.issues, Some(BTreeMap::from([("a/x".to_owned(), 5)])));
    assert_eq!(e.size, sample("{\"a/x\": 5}").len() as u64);
    assert_eq!(Entry::parse(&e.text().unwrap()).unwrap(), e);
}

#[test]
fn an_entry_with_an_unknown_field_or_a_bad_checksum_is_refused() {
    let e = Entry::of(TARGET, STEM, &sample("{}")).unwrap();
    let good = e.text().unwrap();
    let m = msg(Entry::parse(&format!("extra = 1\n{good}")));
    assert!(m.contains("extra"), "{m}");
    let m = msg(Entry::parse(&good.replace(&e.sha256, "ABC")));
    assert!(m.contains("64 lower-case hex"), "{m}");
}

#[test]
fn push_then_fetch_gives_the_text() {
    let fx = Fx::new();
    let text = sample("{}");
    let e = fx.pushed(&text);
    assert_eq!(fx.store().object(&e).unwrap(), text);
    assert!(fx.store().cached(&e.sha256).is_file());
}

#[test]
fn a_second_push_of_the_same_text_writes_nothing() {
    let fx = Fx::new();
    let (f, _) = fx.file(&sample("{}"));
    let first = push(&f, &fx.dest()).unwrap();
    assert!(first.sent);
    let object = fx.p("store/results").join(object_name(&first.sha256));
    // A marker in the object shows that the second push does not rewrite it.
    let before = std::fs::metadata(&object).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let second = push(&f, &fx.dest()).unwrap();
    assert!(!second.sent);
    assert_eq!(second.sha256, first.sha256);
    assert_eq!(
        std::fs::metadata(&object).unwrap().modified().unwrap(),
        before
    );
    assert_eq!(std::fs::read_dir(fx.p("store/results")).unwrap().count(), 1);
}

#[test]
fn a_wrong_checksum_in_the_download_is_refused_and_leaves_no_cache_file() {
    let fx = Fx::new();
    let e = Entry::of(TARGET, STEM, &sample("{}")).unwrap();
    // The object of the name holds another text.
    std::fs::create_dir_all(fx.p("store/results")).unwrap();
    let other = sample("{\"b/y\": 9}");
    std::fs::write(
        fx.p("store/results").join(object_name(&e.sha256)),
        zst(&other),
    )
    .unwrap();
    let mut e2 = e.clone();
    e2.size = other.len() as u64;
    let m = msg(fx.store().object(&e2));
    assert!(m.contains("SHA-256"), "{m}");
    assert!(m.contains("not the file the entry names"), "{m}");
    assert!(!fx.store().cached(&e.sha256).exists());
    assert_eq!(
        std::fs::read_dir(fx.p("cache")).unwrap().count(),
        0,
        "a temporary file is left"
    );
}

#[test]
fn a_wrong_size_is_refused_whatever_the_size_says() {
    let fx = Fx::new();
    let text = sample("{}");
    let mut e = fx.pushed(&text);
    // Larger than the text: the entry says more than the object has.
    e.size = u64::MAX;
    let m = msg(fx.store().object(&e));
    assert!(m.contains("the entry says"), "{m}");
    // Smaller: the read stops one byte after the size.
    e.size = 3;
    let m = msg(fx.store().object(&e));
    assert!(m.contains("or more"), "{m}");
}

#[test]
fn a_wrong_checksum_in_the_cache_is_fetched_again_or_refused_without_the_store() {
    let fx = Fx::new();
    let text = sample("{\"a/x\": 5}");
    let e = fx.pushed(&text);
    let store = fx.store();
    store.object(&e).unwrap();
    let cached = store.cached(&e.sha256);
    // A cache file that is a good zstd file of another text.
    std::fs::write(&cached, zst(&sample("{\"b/y\": 9}"))).unwrap();
    assert_eq!(store.object(&e).unwrap(), text);
    assert_eq!(
        Loader::with_store(store.clone()).text(&run_of(&e)).unwrap(),
        sample("{\"a/x\": 5}")
    );
    // The same damage with no store to fetch from.
    std::fs::write(&cached, zst(&sample("{\"b/y\": 9}"))).unwrap();
    let lost = Store {
        address: Address::Dir(fx.p("gone")),
        cache: fx.p("cache"),
    };
    let m = msg(lost.object(&e));
    assert!(m.contains("is not in the store"), "{m}");
    assert!(!cached.exists(), "the damaged cache file is removed");
}

fn run_of(e: &Entry) -> super::Run {
    super::Run {
        stem: STEM.to_owned(),
        path: PathBuf::from(format!("bench/results/{TARGET}/{STEM}.toml")),
        body: Body::Entry(e.clone()),
    }
}

#[test]
fn a_missing_object_names_the_store_and_the_command() {
    let fx = Fx::new();
    let e = Entry::of(TARGET, STEM, &sample("{}")).unwrap();
    let m = msg(Loader::with_store(fx.store()).text(&run_of(&e)));
    assert!(m.contains(STEM), "{m}");
    assert!(m.contains(&object_name(&e.sha256)), "{m}");
    assert!(m.contains("cargo xtask bench results push"), "{m}");
}

#[test]
fn a_cache_hit_needs_no_store() {
    let fx = Fx::new();
    let text = sample("{}");
    let e = fx.pushed(&text);
    fx.store().object(&e).unwrap();
    let offline = Store {
        address: Address::Url("https://127.0.0.1:9".to_owned()),
        cache: fx.p("cache"),
    };
    assert_eq!(offline.object(&e).unwrap(), text);
}

#[test]
fn no_address_is_an_error_that_says_where_to_set_it() {
    let fx = Fx::new();
    std::fs::create_dir_all(fx.p("root/bench")).unwrap();
    std::fs::write(fx.p("root").join(super::CONFIG), "address = \"\"\n").unwrap();
    let m = msg(Store::from_parts(&fx.p("root"), None, fx.p("cache")));
    assert!(m.contains("no address"), "{m}");
    assert!(m.contains("SC_RESULT_STORE"), "{m}");
    assert!(m.contains("bench/result-store.toml"), "{m}");
    // A blank variable counts as unset; a set one wins over the file.
    assert!(Store::from_parts(&fx.p("root"), Some("  ".into()), fx.p("cache")).is_err());
    let s = Store::from_parts(&fx.p("root"), Some("/some/dir".into()), fx.p("cache")).unwrap();
    assert_eq!(s.address, Address::Dir(PathBuf::from("/some/dir")));
    // The run that needed it is named by the loader.
    let e = Entry::of(TARGET, STEM, &sample("{}")).unwrap();
    let m = msg(Loader::new(&fx.p("root")).text(&run_of(&e)));
    assert!(m.contains(STEM) && m.contains("no address"), "{m}");
}

#[test]
fn an_address_is_https_or_a_folder() {
    assert_eq!(
        Address::parse("https://x.example/base/").unwrap(),
        Address::Url("https://x.example/base".to_owned())
    );
    assert!(msg(Address::parse("http://x.example")).contains("plain http"));
    assert!(Address::parse("").is_err());
    assert_eq!(
        Address::parse("rel/dir").unwrap(),
        Address::Dir(PathBuf::from("rel/dir"))
    );
}

#[test]
fn no_network_is_an_error_that_names_the_object() {
    let fx = Fx::new();
    let e = Entry::of(TARGET, STEM, &sample("{}")).unwrap();
    // Nothing listens on the discard port of the loopback address.
    let store = Store {
        address: Address::Url("https://127.0.0.1:9".to_owned()),
        cache: fx.p("cache"),
    };
    let m = msg(store.object(&e));
    assert!(m.contains("cannot reach"), "{m}");
    assert!(m.contains(&object_name(&e.sha256)), "{m}");
}

/// A server on the loopback address that answers `GET /results/<name>` from `objects` and 404
/// for the rest.
#[allow(
    clippy::disallowed_methods,
    reason = "a test server on its own thread, outside the platform"
)]
fn serve(objects: BTreeMap<String, Vec<u8>>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = req.split_whitespace().nth(1).unwrap_or("").to_owned();
            let name = path.trim_start_matches("/results/");
            match objects.get(name) {
                Some(b) => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b.len()
                    );
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(b);
                }
                None => {
                    let _ = s.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn an_object_is_fetched_over_http_and_a_404_is_a_missing_object() {
    let fx = Fx::new();
    let text = sample("{}");
    let e = Entry::of(TARGET, STEM, &text).unwrap();
    let absent = Entry::of(TARGET, STEM, &sample("{\"z/z\": 1}")).unwrap();
    let base = serve(BTreeMap::from([(object_name(&e.sha256), zst(&text))]));
    let store = Store {
        address: Address::parse(&base).unwrap(),
        cache: fx.p("cache"),
    };
    assert_eq!(store.object(&e).unwrap(), text);
    let m = msg(store.object(&absent));
    assert!(m.contains("is not in the store"), "{m}");
    assert!(!store.cached(&absent.sha256).exists());
    // A server that sends the wrong bytes under the right name.
    let liar = serve(BTreeMap::from([(
        object_name(&absent.sha256),
        zst(&sample("{}")),
    )]));
    let store = Store {
        address: Address::parse(&liar).unwrap(),
        cache: fx.p("cache2"),
    };
    let m = msg(store.object(&absent));
    assert!(m.contains("SHA-256") || m.contains("the entry says"), "{m}");
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "the test is concurrent fetches by two builds, outside the platform"
)]
fn two_fetches_at_once_both_get_the_text_and_leave_no_temporary_file() {
    let fx = Fx::new();
    let text = sample("{}");
    let e = fx.pushed(&text);
    let store = fx.store();
    let got: Vec<String> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8)
            .map(|_| s.spawn(|| store.object(&e).unwrap()))
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(got.iter().all(|t| *t == text));
    let names: Vec<String> = std::fs::read_dir(fx.p("cache"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, [object_name(&e.sha256)]);
}

#[test]
fn files_and_entries_side_by_side_are_listed_in_name_order() {
    let fx = Fx::new();
    let dir = fx.p("d");
    std::fs::create_dir_all(&dir).unwrap();
    let a = "20261101T000000Z-t";
    let b = "20261102T000000Z-t";
    std::fs::write(dir.join(format!("{a}.json")), sample("{}")).unwrap();
    let e = Entry::of("d", b, &sample("{\"c/z\": 2}")).unwrap();
    std::fs::write(dir.join(format!("{b}.toml")), e.text().unwrap()).unwrap();
    std::fs::write(dir.join("notes.txt"), "x").unwrap();
    let runs = list(&dir).unwrap();
    let names: Vec<String> = runs.iter().map(super::Run::name).collect();
    assert_eq!(names, [format!("{a}.json"), format!("{b}.json")]);
    assert!(runs[0].entry().is_none());
    assert_eq!(runs[1].entry(), Some(&e));
    // A missing folder has no runs.
    assert!(list(&fx.p("none")).unwrap().is_empty());
}

#[test]
fn the_same_run_in_both_forms_is_an_error_naming_both() {
    let fx = Fx::new();
    let dir = fx.p("d");
    std::fs::create_dir_all(&dir).unwrap();
    let text = sample("{}");
    std::fs::write(dir.join(format!("{STEM}.json")), &text).unwrap();
    let e = Entry::of("d", STEM, &text).unwrap();
    std::fs::write(dir.join(format!("{STEM}.toml")), e.text().unwrap()).unwrap();
    let m = msg(list(&dir));
    assert!(m.contains("both forms"), "{m}");
    assert!(
        m.contains(&format!("{STEM}.json")) && m.contains(&format!("{STEM}.toml")),
        "{m}"
    );
}

#[test]
fn an_entry_that_does_not_read_names_its_file() {
    let fx = Fx::new();
    let dir = fx.p("d");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bad.toml"), "target = 1\n").unwrap();
    let m = msg(list(&dir));
    assert!(m.contains("bad.toml"), "{m}");
}

#[test]
fn the_issues_of_the_entry_are_the_ones_in_force() {
    let fx = Fx::new();
    let text = sample("{\"a/x\": 5}");
    let mut e = fx.pushed(&text);
    let loader = Loader::with_store(fx.store());
    // Equal maps: the text of the file, byte for byte.
    assert_eq!(loader.text(&run_of(&e)).unwrap(), text);
    // An edited entry: its map is in the text, the rest is the file's.
    e.issues = Some(BTreeMap::from([
        ("a/x".to_owned(), 7),
        ("b/y".to_owned(), 8),
    ]));
    let got = loader.text(&run_of(&e)).unwrap();
    let v: serde_json::Value = serde_json::from_str(&got).unwrap();
    assert_eq!(v["issues"], serde_json::json!({"a/x": 7, "b/y": 8}));
    assert_eq!(v["siliconcraft_commit"], "abc");
    // An entry with no map leaves the file's map.
    e.issues = None;
    assert_eq!(loader.text(&run_of(&e)).unwrap(), text);
    // A file with no `issues` gets the map of the entry.
    let m = with_issues("{\"x\": 1}", &BTreeMap::from([("k".to_owned(), 1)])).unwrap();
    assert!(m.contains("\"issues\""), "{m}");
}

#[test]
fn push_files_writes_the_entry_beside_the_file_and_can_remove_the_file() {
    let fx = Fx::new();
    let (f, e) = fx.file(&sample("{}"));
    super::command::push_files(std::slice::from_ref(&f), &fx.dest(), true, &read_back).unwrap();
    assert!(!f.exists());
    let entry_path = f.with_extension("toml");
    assert_eq!(
        Entry::parse(&std::fs::read_to_string(&entry_path).unwrap()).unwrap(),
        e
    );
    // The entry reads as the run, and the loader gives the file back.
    let runs = list(f.parent().unwrap()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        Loader::with_store(fx.store()).text(&runs[0]).unwrap(),
        sample("{}")
    );
}

#[test]
fn an_entry_that_names_another_file_is_not_overwritten_by_push() {
    let fx = Fx::new();
    let (f, _) = fx.file(&sample("{}"));
    super::command::push_files(std::slice::from_ref(&f), &fx.dest(), false, &read_back).unwrap();
    // The file changes; the entry beside it is the old one (both forms: push must refuse).
    std::fs::write(&f, sample("{\"q/q\": 1}")).unwrap();
    let m = msg(super::command::push_files(
        std::slice::from_ref(&f),
        &fx.dest(),
        false,
        &read_back,
    ));
    assert!(m.contains("names another file"), "{m}");
}

#[test]
fn the_rclone_arguments_leave_an_object_that_exists_and_hold_no_secret() {
    let args = super::store::rclone_args(Path::new("/t/x.json.zst"), "bk", "x.json.zst");
    assert_eq!(args[0], "copyto");
    assert_eq!(args[1], "/t/x.json.zst");
    assert_eq!(args[2], ":s3:bk/results/x.json.zst");
    assert!(args.contains(&"--ignore-existing".to_owned()));
    // The read back is the same object, the other way, with no flag that skips it.
    let back = super::store::readback_args("bk", "x.json.zst", Path::new("/t/y"));
    assert_eq!(back, ["copyto", ":s3:bk/results/x.json.zst", "/t/y"]);
}

/// A store that returns other bytes than were pushed.
fn lying_store(_: &Dest, _: &str, dst: &Path) -> anyhow::Result<()> {
    std::fs::write(dst, zst("{\"other\": true}\n")).map_err(Into::into)
}

#[test]
fn a_push_that_reads_back_other_bytes_keeps_the_file_and_writes_no_entry() {
    let fx = Fx::new();
    let (f, _) = fx.file(&sample("{}"));
    let m = msg(super::command::push_files(
        std::slice::from_ref(&f),
        &fx.dest(),
        true,
        &lying_store,
    ));
    assert!(
        m.contains("read back from the store is not the file"),
        "{m}"
    );
    assert!(
        m.contains("the SHA-256 of the text is") || m.contains("bytes"),
        "{m}"
    );
    assert!(f.exists(), "the file must stay");
    assert!(
        !f.with_extension("toml").exists(),
        "no entry for an unproved object"
    );
}

#[test]
fn a_push_that_cannot_read_back_keeps_the_file() {
    let fx = Fx::new();
    let (f, _) = fx.file(&sample("{}"));
    let missing =
        |_: &Dest, _: &str, _: &Path| -> anyhow::Result<()> { anyhow::bail!("no object") };
    let m = msg(super::command::push_files(
        std::slice::from_ref(&f),
        &fx.dest(),
        true,
        &missing,
    ));
    assert!(m.contains("no object"), "{m}");
    assert!(f.exists());
}

#[test]
fn a_failed_file_does_not_stop_the_push_of_the_others() {
    let fx = Fx::new();
    let (bad, _) = fx.file(&sample("{}"));
    let other = bad.with_file_name("20261102T000000Z-sc-pnr-sky130.json");
    std::fs::write(&other, sample("{\"b/b\": 1}")).unwrap();
    // Only the object of the first file reads back wrong.
    let bad_sha = crate::object_io::sha256_file(&bad).unwrap();
    let read = move |d: &Dest, name: &str, dst: &Path| -> anyhow::Result<()> {
        if name.starts_with(&bad_sha) {
            lying_store(d, name, dst)
        } else {
            read_back(d, name, dst)
        }
    };
    let m = msg(super::command::push_files(
        &[bad.clone(), other.clone()],
        &fx.dest(),
        true,
        &read,
    ));
    assert!(m.contains("1 of 2 files failed"), "{m}");
    assert!(bad.exists() && !other.exists());
    assert!(other.with_extension("toml").exists());
}

#[test]
fn one_bad_entry_does_not_hide_the_other_runs_of_the_folder() {
    let fx = Fx::new();
    let e = fx.pushed(&sample("{\"a/x\": 5}"));
    let dir = fx.p("runs").join(TARGET);
    std::fs::write(dir.join(format!("{STEM}.toml")), e.text().unwrap()).unwrap();
    std::fs::write(
        dir.join("20261105T000000Z-sc-pnr-sky130.toml"),
        "not an entry",
    )
    .unwrap();
    std::fs::remove_file(dir.join(format!("{STEM}.json"))).unwrap();
    assert!(list(&dir).is_err(), "the strict listing still refuses");
    let mut notes = Vec::new();
    let runs = super::runs_in_noting(&dir, |m| notes.push(m.to_owned()));
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].stem, STEM);
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].contains("20261105T000000Z-sc-pnr-sky130.toml"),
        "{notes:?}"
    );
}

/// The recorded runs of the repository, as entries in a temporary copy with the store in a
/// folder, build the same `benchmarks.json` as the files do.
#[test]
fn the_recorded_runs_as_entries_build_the_same_benchmarks_json() {
    use crate::benchmarks::{RESULTS_ROOT, generate, generate_from};
    fn copy(from: &Path, to: &Path) -> u64 {
        std::fs::create_dir_all(to).unwrap();
        let mut bytes = 0;
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            let t = to.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                bytes += copy(&e.path(), &t);
            } else {
                bytes += std::fs::copy(e.path(), t).unwrap();
            }
        }
        bytes
    }
    fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        v.sort();
        for p in v {
            if p.is_dir() {
                files(&p, ext, out);
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p);
            }
        }
    }
    let root = crate::workspace_root();
    let want = generate(&root).unwrap();
    for every in [1usize, 2] {
        let fx = Fx::new();
        let results = fx.p("results");
        let before = copy(&root.join(RESULTS_ROOT), &results);
        // A run that is recorded as an entry is a file of the copy first, as the store of this
        // test is empty.
        let mut recorded = Vec::new();
        files(&results, "toml", &mut recorded);
        for t in recorded {
            let text = super::read_any(&t).unwrap();
            std::fs::write(t.with_extension("json"), text).unwrap();
            std::fs::remove_file(&t).unwrap();
        }
        let mut all = Vec::new();
        files(&results, "json", &mut all);
        assert!(all.len() >= 21, "{}", all.len());
        let moved: Vec<PathBuf> = all.into_iter().step_by(every).collect();
        super::command::push_files(&moved, &fx.dest(), true, &read_back).unwrap();
        let loader = Loader::with_store(fx.store());
        let got = generate_from(&root, &results, &loader).unwrap();
        assert!(got == want, "benchmarks.json differs (every {every})");
        let mut left = Vec::new();
        files(&results, "json", &mut left);
        let mut entries = 0;
        let mut entry_bytes = 0;
        for m in &moved {
            let t = m.with_extension("toml");
            entries += 1;
            entry_bytes += std::fs::metadata(&t).unwrap().len();
        }
        eprintln!(
            "every {every}: {} files moved, {before} bytes before, {entry_bytes} bytes of {entries} entries, {} files left",
            moved.len(),
            left.len()
        );
    }
}

#[test]
fn new_finds_only_the_untracked_result_files() {
    let fx = Fx::new();
    let root = fx.p("repo");
    let dir = root.join("bench/results/corpus").join(TARGET);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(&root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "{args:?}");
    };
    git(&["init", "-q"]);
    let old = dir.join("20261101T000000Z-sc-pnr-sky130.json");
    std::fs::write(&old, "{}").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "x"]);
    let new = dir.join("20261102T000000Z-sc-pnr-sky130.json");
    std::fs::write(&new, "{}").unwrap();
    // An entry and a summary are no result files.
    std::fs::write(dir.join("20261102T000000Z-sc-pnr-sky130.toml"), "x").unwrap();
    std::fs::write(root.join("bench/results/notes.md"), "x").unwrap();
    assert_eq!(super::command::untracked_results(&root).unwrap(), [new]);
}
