//! The fuzz entry of the SPEF reader.

use crate::{read, write_spef_string};

/// Reads `data`; when it reads, writes the result and reads that back, which must give the
/// same header and nets (the writer writes the bus delimiter `[ ]` whatever the file had). A model the writer refuses (a name it cannot write) ends the check, as does a
/// file the reader rejects. `SpefNet::escaped` says how the file spelled the closing delimiter
/// of its header; the writer spells every name with `[ ]`, so the flag is compared only for a
/// file whose delimiter is `[ ]`.
///
/// # Panics
///
/// Panics when the model read back differs from the model written, or the written text does
/// not read.
pub fn spef(data: &[u8]) {
    let Ok((spef, _)) = read(data, "fuzz.spef") else {
        return;
    };
    let Ok(text) = write_spef_string(&spef.header, &spef.nets) else {
        return;
    };
    let same_bus = spef.bus_delimiter == Some(('[', ']'));
    let flags = |mut nets: Vec<crate::SpefNet>| {
        if !same_bus {
            for n in &mut nets {
                n.escaped = false;
            }
        }
        nets
    };
    match read(text.as_bytes(), "written.spef") {
        Ok((again, _)) => assert_eq!(
            (again.header, flags(again.nets)),
            (spef.header, flags(spef.nets)),
            "the written text reads as another model"
        ),
        Err(d) => panic!("the written text does not read: {d:?}\n{text}"),
    }
}
