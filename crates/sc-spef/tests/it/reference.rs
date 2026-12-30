use sc_spef::read;

/// The SPEF of the `OpenRCX` extraction of the routed Ibex in `bench/reference/ibex-routed`.
#[test]
fn reads_openrcx_reference() {
    let path = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"),
    )
    .join("../../bench/reference/ibex-routed/routed-openrcx.spef.zst");
    let stored = std::fs::File::open(path).expect("the reference file is in the repository");
    let mut text = Vec::new();
    zstd::stream::copy_decode(std::io::BufReader::new(stored), &mut text)
        .expect("the reference file is zstd data");
    let d_nets = text
        .split(|&b| b == b'\n')
        .filter(|l| l.starts_with(b"*D_NET"))
        .count();
    let (spef, _notes) = match read(&text, "routed-openrcx.spef") {
        Ok(r) => r,
        Err(errors) => panic!("{} errors, first: {:?}", errors.len(), errors.first()),
    };
    assert!(d_nets > 10_000, "the file has {d_nets} nets");
    assert_eq!(spef.nets.len(), d_nets);
    // Read in parts on many threads, the nets are the same, and the text of the nets is let go
    // after each of the three times it is read.
    let released = std::sync::atomic::AtomicUsize::new(0);
    let (parts, _) = sc_spef::read_each(
        &text,
        "routed-openrcx.spef",
        |_| |n| n,
        |r| {
            released.fetch_add(r.len(), std::sync::atomic::Ordering::Relaxed);
        },
    )
    .unwrap_or_else(|e| panic!("{} errors", e.len()));
    assert_eq!(parts.header, spef.header);
    assert_eq!(parts.nets, spef.nets);
    let first = text.windows(7).position(|w| w == b"*D_NET ").unwrap();
    assert_eq!(released.into_inner(), 3 * (text.len() - first));
}
