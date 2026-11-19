//! The fuzz entry of the SAIF reader.

use crate::read;

/// Reads `data`. When it reads, walks every entry and checks the names: the normalised form of
/// the file form of each entry is the normalised form the walk gives, and the counts of the
/// statistics match the walk.
///
/// # Panics
///
/// Panics when a name check fails.
pub fn saif(data: &[u8]) {
    let Ok((saif, _)) = read(data, "fuzz.saif") else {
        return;
    };
    let divider = saif.header.divider;
    let mut entries = 0u64;
    saif.walk_entries(|e| {
        entries += 1;
        assert_eq!(
            crate::names::normalised(e.file_name, divider),
            e.normalised,
            "the normalised form of {}",
            e.file_name
        );
        assert!(e.file_name.ends_with(e.local));
    });
    let stats = saif.stats();
    assert_eq!(stats.nets + stats.ports, entries);
}
