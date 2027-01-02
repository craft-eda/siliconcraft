//! A DEF text of more than 4 GiB: byte offsets do not fit 32 bits.
#![cfg(target_pointer_width = "64")]

use craft_api::diag::Location;

/// Where the content after the filler starts.
const FAR: usize = 1 << 32;

/// The filler is a comment of zero bytes, which the operating system gives without using memory
/// for them, so the test needs no more than a small one.
#[test]
fn a_text_past_4_gib_is_read_with_its_offsets() {
    let head = b"VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\n#";
    let tail = b"\nSPECIALNETS 1 ;\n - vdd + ROUTED m1 100 + SHAPE STRIPE ( 0 0 ) ( 500 0 ) NEW m2 200 ( 0 0 ) ( 0 700 ) + ODDITY 1 ;\nEND SPECIALNETS\nEND DESIGN\n";
    let mut src = vec![0_u8; FAR + tail.len()];
    src[..head.len()].copy_from_slice(head);
    src[FAR..].copy_from_slice(tail);
    let (def, notes) = sc_def::read(&src, "large.def").unwrap();
    assert_eq!(def.bytes, src.len() as u64);
    let net = &def.special_wiring[0];
    assert_eq!(&src[net.name.span.range()], b"vdd");
    assert!(net.name.span.start > u64::from(u32::MAX));
    assert_eq!(net.wiring.len(), 2);
    let at = notes
        .iter()
        .find(|d| d.code().as_str() == "DEF0004")
        .and_then(|d| d.locations.first());
    let Some(Location::Span { start, end, .. }) = at else {
        panic!("no unknown construct: {notes:?}")
    };
    let at = usize::try_from(*start).unwrap()..usize::try_from(*end).unwrap();
    assert_eq!(&src[at], b"ODDITY 1");
}
