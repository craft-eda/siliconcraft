//! GDSII stream records (Calma GDSII Stream Format, release 6.0): the record header, the data
//! types and the 8-byte real. Only the record types this crate writes or scans are named.

/// Record types (the first byte after the length).
pub mod ty {
    /// `HEADER`, the stream version.
    pub const HEADER: u8 = 0x00;
    /// `BGNLIB`, the library times.
    pub const BGNLIB: u8 = 0x01;
    /// `LIBNAME`.
    pub const LIBNAME: u8 = 0x02;
    /// `UNITS`.
    pub const UNITS: u8 = 0x03;
    /// `ENDLIB`.
    pub const ENDLIB: u8 = 0x04;
    /// `BGNSTR`, the structure times.
    pub const BGNSTR: u8 = 0x05;
    /// `STRNAME`.
    pub const STRNAME: u8 = 0x06;
    /// `ENDSTR`.
    pub const ENDSTR: u8 = 0x07;
    /// `BOUNDARY`.
    pub const BOUNDARY: u8 = 0x08;
    /// `PATH`.
    pub const PATH: u8 = 0x09;
    /// `SREF`.
    pub const SREF: u8 = 0x0A;
    /// `AREF`.
    pub const AREF: u8 = 0x0B;
    /// `TEXT`.
    pub const TEXT: u8 = 0x0C;
    /// `LAYER`.
    pub const LAYER: u8 = 0x0D;
    /// `DATATYPE`.
    pub const DATATYPE: u8 = 0x0E;
    /// `XY`.
    pub const XY: u8 = 0x10;
    /// `ENDEL`.
    pub const ENDEL: u8 = 0x11;
    /// `SNAME`.
    pub const SNAME: u8 = 0x12;
    /// `TEXTTYPE`.
    pub const TEXTTYPE: u8 = 0x16;
    /// `STRING`.
    pub const STRING: u8 = 0x19;
    /// `STRANS`.
    pub const STRANS: u8 = 0x1A;
    /// `ANGLE`.
    pub const ANGLE: u8 = 0x1C;
}

/// Data types (the second byte after the length).
pub mod dt {
    /// No data.
    pub const NONE: u8 = 0;
    /// Bit array.
    pub const BITS: u8 = 1;
    /// Two-byte signed integer.
    pub const I16: u8 = 2;
    /// Four-byte signed integer.
    pub const I32: u8 = 3;
    /// Eight-byte real.
    pub const REAL8: u8 = 5;
    /// ASCII string.
    pub const ASCII: u8 = 6;
}

/// The stream version written: 6, the release of the format reference.
pub const VERSION: i16 = 600;

/// The longest record, header included.
pub const MAX_RECORD: usize = 65_534;

/// Appends a record whose payload is `payload` (even, at most [`MAX_RECORD`] minus 4 bytes).
pub fn put(out: &mut Vec<u8>, ty: u8, dt: u8, payload: &[u8]) {
    debug_assert!(payload.len().is_multiple_of(2) && payload.len() + 4 <= MAX_RECORD);
    #[allow(clippy::cast_possible_truncation, reason = "bounded by MAX_RECORD")]
    let len = (payload.len() + 4) as u16;
    out.extend_from_slice(&len.to_be_bytes());
    out.push(ty);
    out.push(dt);
    out.extend_from_slice(payload);
}

/// A record with no data.
pub fn put_none(out: &mut Vec<u8>, ty: u8) {
    put(out, ty, dt::NONE, &[]);
}

/// A record of one two-byte integer.
pub fn put_i16(out: &mut Vec<u8>, ty: u8, v: i16) {
    put(out, ty, dt::I16, &v.to_be_bytes());
}

/// A record of one bit array of two bytes (`STRANS`).
pub fn put_bits(out: &mut Vec<u8>, ty: u8, v: u16) {
    put(out, ty, dt::BITS, &v.to_be_bytes());
}

/// A record of one 8-byte real.
pub fn put_real(out: &mut Vec<u8>, ty: u8, v: f64) {
    put(out, ty, dt::REAL8, &real8(v));
}

/// An ASCII string record, padded with one NUL byte to an even length. The string is at most
/// [`MAX_NAME`] bytes (the caller checks).
pub fn put_str(out: &mut Vec<u8>, ty: u8, s: &str) {
    let b = s.as_bytes();
    debug_assert!(b.len() <= MAX_NAME);
    #[allow(clippy::cast_possible_truncation, reason = "bounded by MAX_NAME")]
    let len = (b.len() + (b.len() & 1) + 4) as u16;
    out.extend_from_slice(&len.to_be_bytes());
    out.push(ty);
    out.push(dt::ASCII);
    out.extend_from_slice(b);
    if b.len() & 1 == 1 {
        out.push(0);
    }
}

/// The longest structure name or label this writer writes, in bytes. Stream readers accept
/// 512 bytes in a name (the format reference allows 32 in the oldest releases).
pub const MAX_NAME: usize = 512;

/// An `XY` record of the points `pts` (at most five, or 8000 for a long boundary).
pub fn put_xy(out: &mut Vec<u8>, pts: &[(i32, i32)]) {
    debug_assert!(4 + pts.len() * 8 <= MAX_RECORD);
    #[allow(clippy::cast_possible_truncation, reason = "a few points per record")]
    let len = (4 + pts.len() * 8) as u16;
    out.extend_from_slice(&len.to_be_bytes());
    out.push(ty::XY);
    out.push(dt::I32);
    for &(x, y) in pts {
        out.extend_from_slice(&x.to_be_bytes());
        out.extend_from_slice(&y.to_be_bytes());
    }
}

/// The GDSII 8-byte real of `v`: sign, excess-64 base-16 exponent, 56-bit mantissa in
/// `[1/16, 1)`. Zero and non-finite values are all zero bytes.
#[must_use]
pub fn real8(v: f64) -> [u8; 8] {
    if v == 0.0 || !v.is_finite() {
        return [0; 8];
    }
    let neg = v < 0.0;
    let mut m = v.abs();
    let mut e: i32 = 64;
    while m >= 1.0 {
        m /= 16.0;
        e += 1;
    }
    while m < 1.0 / 16.0 {
        m *= 16.0;
        e -= 1;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "m is in [1/16, 1)"
    )]
    let mut mant = (m * 72_057_594_037_927_936.0).round() as u64;
    if mant >= 1 << 56 {
        mant >>= 4;
        e += 1;
    }
    let mut out = mant.to_be_bytes();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=127"
    )]
    {
        out[0] = (e.clamp(0, 127) as u8) | if neg { 0x80 } else { 0 };
    }
    out
}

/// The value of a GDSII 8-byte real.
#[must_use]
pub fn from_real8(b: [u8; 8]) -> f64 {
    let neg = b[0] & 0x80 != 0;
    let e = i32::from(b[0] & 0x7f) - 64;
    let mut m = [0u8; 8];
    m[1..].copy_from_slice(&b[1..]);
    #[allow(clippy::cast_precision_loss, reason = "56 bits into a double")]
    let mant = u64::from_be_bytes(m) as f64 / 72_057_594_037_927_936.0;
    let v = mant * 16f64.powi(e);
    if neg { -v } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real8_of_exact_values_has_the_known_bytes() {
        assert_eq!(real8(1.0), [0x41, 0x10, 0, 0, 0, 0, 0, 0]);
        assert_eq!(real8(-0.5), [0xC0, 0x80, 0, 0, 0, 0, 0, 0]);
        assert_eq!(real8(0.0), [0; 8]);
        // 1e-3 starts 3E 41 89 37 4B C6 A7 in every stream file.
        assert_eq!(
            real8(0.001)[..7],
            [0x3E, 0x41, 0x89, 0x37, 0x4B, 0xC6, 0xA7]
        );
        assert_eq!(real8(1e-9)[..7], [0x39, 0x44, 0xB8, 0x2F, 0xA0, 0x9B, 0x5A]);
    }

    #[test]
    fn real8_round_trips() {
        for v in [0.001, 1e-9, 0.00025, 2.5e-10, 1.0, 123.456, -7.5e5] {
            let back = from_real8(real8(v));
            assert!((back - v).abs() <= v.abs() * 1e-15, "{v} {back}");
        }
    }

    #[test]
    fn strings_are_padded_to_an_even_length() {
        let mut o = Vec::new();
        put_str(&mut o, ty::STRNAME, "abc");
        assert_eq!(o, [0, 8, 6, 6, b'a', b'b', b'c', 0]);
    }
}
