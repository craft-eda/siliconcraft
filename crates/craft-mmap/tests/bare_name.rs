//! A bare file name writes in the current directory. This test changes the current
//! directory, so it has its own test binary.

use std::io::Write;
use std::path::Path;

use craft_mmap::OwnedWriter;

#[test]
fn bare_file_name_writes_in_current_dir() {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_current_dir(dir.path()).unwrap();
    let mut w = OwnedWriter::create(Path::new("ck")).unwrap();
    w.write_all(b"bytes").unwrap();
    let owned = w.finish().unwrap();
    assert_eq!(owned.path(), Path::new("ck"));
    assert_eq!(std::fs::read(dir.path().join("ck")).unwrap(), b"bytes");
    let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(names.len(), 1);
}
