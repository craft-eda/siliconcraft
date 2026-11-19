//! A reader of the elements of a stream, for the tests of the writer: boundaries, structure
//! references and texts with their layers, points and transformations. Paths, arrays and
//! the other elements are kept as `Other`. It never panics on its input and allocates for what
//! the bytes hold.

use crate::rec::{from_real8, ty};

/// One element of a structure.
#[derive(Clone, Debug, PartialEq)]
pub enum Element {
    /// A boundary: layer, datatype and the points (the closing point included).
    Boundary {
        /// The layer.
        layer: u16,
        /// The datatype.
        datatype: u16,
        /// The points.
        xy: Vec<(i32, i32)>,
    },
    /// A reference to a structure.
    Sref {
        /// The structure name.
        name: String,
        /// The reflection about the x axis, applied before the rotation.
        reflect: bool,
        /// The counter-clockwise angle in degrees.
        angle: f64,
        /// The origin.
        at: (i32, i32),
    },
    /// A text.
    Text {
        /// The layer.
        layer: u16,
        /// The text type.
        texttype: u16,
        /// The point.
        at: (i32, i32),
        /// The string.
        string: String,
    },
    /// Any other element, by its record type.
    Other(u8),
}

/// A structure and its elements.
#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    /// The name.
    pub name: String,
    /// The elements in file order.
    pub elements: Vec<Element>,
    /// The 24 bytes of the times of `BGNSTR`.
    pub times: [u8; 24],
}

/// A parsed stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Library {
    /// The library name.
    pub name: String,
    /// Meters per database unit.
    pub meters_per_dbu: f64,
    /// The 24 bytes of the times of `BGNLIB`.
    pub times: [u8; 24],
    /// The structures in file order.
    pub structures: Vec<Structure>,
}

fn text(p: &[u8]) -> String {
    let end = p.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    String::from_utf8_lossy(&p[..end]).into_owned()
}

fn i16_at(p: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(p.get(..2)?.try_into().ok()?))
}

#[allow(clippy::chunks_exact_to_as_chunks, reason = "a plain slice walk")]
fn points(p: &[u8]) -> Vec<(i32, i32)> {
    p.chunks_exact(8)
        .map(|c| {
            (
                i32::from_be_bytes([c[0], c[1], c[2], c[3]]),
                i32::from_be_bytes([c[4], c[5], c[6], c[7]]),
            )
        })
        .collect()
}

/// The element under construction.
#[derive(Default)]
struct Build {
    kind: u8,
    layer: u16,
    datatype: u16,
    xy: Vec<(i32, i32)>,
    name: String,
    reflect: bool,
    angle: f64,
    string: String,
}

impl Build {
    fn finish(self) -> Element {
        match self.kind {
            ty::BOUNDARY => Element::Boundary {
                layer: self.layer,
                datatype: self.datatype,
                xy: self.xy,
            },
            ty::SREF => Element::Sref {
                name: self.name,
                reflect: self.reflect,
                angle: self.angle,
                at: self.xy.first().copied().unwrap_or((0, 0)),
            },
            ty::TEXT => Element::Text {
                layer: self.layer,
                texttype: self.datatype,
                at: self.xy.first().copied().unwrap_or((0, 0)),
                string: self.string,
            },
            k => Element::Other(k),
        }
    }
}

/// Parses `bytes`.
///
/// # Errors
///
/// A message for a record that does not fit the bytes or a stream without `ENDLIB`.
#[allow(clippy::too_many_lines, reason = "one match over the record types")]
pub fn parse(bytes: &[u8]) -> Result<Library, String> {
    let mut lib = Library {
        name: String::new(),
        meters_per_dbu: 0.0,
        times: [0; 24],
        structures: Vec::new(),
    };
    let mut cur: Option<Structure> = None;
    let mut el: Option<Build> = None;
    let mut off = 0usize;
    let mut ended = false;
    while off + 4 <= bytes.len() {
        let len = usize::from(u16::from_be_bytes([bytes[off], bytes[off + 1]]));
        if len < 4 || len % 2 == 1 || off + len > bytes.len() {
            return Err(format!("bad record at byte {off}"));
        }
        let kind = bytes[off + 2];
        let p = &bytes[off + 4..off + len];
        match kind {
            ty::BGNLIB => lib.times = p.try_into().unwrap_or([0; 24]),
            ty::LIBNAME => lib.name = text(p),
            ty::UNITS => {
                let b: [u8; 8] = p
                    .get(8..16)
                    .and_then(|s| s.try_into().ok())
                    .ok_or("short UNITS")?;
                lib.meters_per_dbu = from_real8(b);
            }
            ty::BGNSTR => {
                cur = Some(Structure {
                    name: String::new(),
                    elements: Vec::new(),
                    times: p.try_into().unwrap_or([0; 24]),
                });
            }
            ty::STRNAME => {
                if let Some(s) = &mut cur {
                    s.name = text(p);
                }
            }
            ty::ENDSTR => {
                lib.structures
                    .push(cur.take().ok_or("ENDSTR outside a structure")?);
            }
            ty::BOUNDARY | ty::PATH | ty::SREF | ty::AREF | ty::TEXT => {
                el = Some(Build {
                    kind,
                    ..Build::default()
                });
            }
            ty::ENDEL => {
                let b = el.take().ok_or("ENDEL outside an element")?;
                cur.as_mut()
                    .ok_or("element outside a structure")?
                    .elements
                    .push(b.finish());
            }
            ty::LAYER => {
                if let Some(b) = &mut el {
                    b.layer = i16_at(p).ok_or("short LAYER")?;
                }
            }
            ty::DATATYPE | ty::TEXTTYPE => {
                if let Some(b) = &mut el {
                    b.datatype = i16_at(p).ok_or("short DATATYPE")?;
                }
            }
            ty::XY => {
                if let Some(b) = &mut el {
                    b.xy = points(p);
                }
            }
            ty::SNAME => {
                if let Some(b) = &mut el {
                    b.name = text(p);
                }
            }
            ty::STRING => {
                if let Some(b) = &mut el {
                    b.string = text(p);
                }
            }
            ty::STRANS => {
                if let Some(b) = &mut el {
                    b.reflect = i16_at(p).ok_or("short STRANS")? & 0x8000 != 0;
                }
            }
            ty::ANGLE => {
                if let Some(b) = &mut el {
                    b.angle = from_real8(
                        p.get(..8)
                            .and_then(|s| s.try_into().ok())
                            .ok_or("short ANGLE")?,
                    );
                }
            }
            ty::ENDLIB => {
                ended = true;
                break;
            }
            _ => {}
        }
        off += len;
    }
    if !ended || cur.is_some() {
        return Err("the stream does not end with ENDLIB".to_owned());
    }
    Ok(lib)
}
