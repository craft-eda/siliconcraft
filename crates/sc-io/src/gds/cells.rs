//! The cell stream files: the structures of the standard cells and macros, found by a scan of
//! the records and copied byte for byte into the output.
//!
//! The scan reads only record headers, the structure names (`STRNAME`), the structure
//! references (`SNAME`) and the `UNITS` record; a record never makes the scan allocate by a
//! length it reads (every length is checked against the bytes that are there). The files are
//! held in memory: the bound is the sum of their sizes.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;

use super::rec::{from_real8, ty};
use crate::codes::{GDS0005, GDS0006, GDS0007, GDS0010};

/// A structure of a cell file: its name, its bytes (`BGNSTR` to `ENDSTR`) and the structures
/// it places.
#[derive(Debug)]
struct Structure {
    start: usize,
    end: usize,
    refs: Vec<String>,
}

/// One scanned cell stream file.
#[derive(Debug)]
pub struct CellFile {
    name: String,
    bytes: Vec<u8>,
    /// Meters per database unit.
    meters_per_dbu: f64,
    structs: Vec<(String, Structure)>,
}

fn bad(file: &str, off: usize, what: &str) -> Diagnostic {
    Diagnostic::new(GDS0006, format!("{file}: byte {off}: {what}"))
}

fn text(payload: &[u8]) -> String {
    let end = payload.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    String::from_utf8_lossy(&payload[..end]).into_owned()
}

impl CellFile {
    /// Scans the stream `bytes` that was read from `name`.
    ///
    /// # Errors
    ///
    /// `GDS0006` for a record that is shorter than its header, odd, longer than the file, a
    /// structure that does not end, a structure before `UNITS`, or a file without `ENDLIB`.
    pub fn scan(name: &str, bytes: Vec<u8>) -> Result<CellFile, Diagnostic> {
        let mut off = 0usize;
        let mut meters = None;
        let mut structs: Vec<(String, Structure)> = Vec::new();
        let mut open: Option<(Option<String>, Structure)> = None;
        let mut ended = false;
        while off + 4 <= bytes.len() {
            let len = usize::from(u16::from_be_bytes([bytes[off], bytes[off + 1]]));
            let kind = bytes[off + 2];
            if len < 4 || len % 2 == 1 || off + len > bytes.len() {
                return Err(bad(name, off, "record length is not valid"));
            }
            let payload = &bytes[off + 4..off + len];
            match kind {
                ty::UNITS => {
                    let b: [u8; 8] = payload
                        .get(8..16)
                        .and_then(|s| s.try_into().ok())
                        .ok_or_else(|| bad(name, off, "UNITS record is shorter than 16 bytes"))?;
                    meters = Some(from_real8(b));
                }
                ty::BGNSTR => {
                    if open.is_some() {
                        return Err(bad(name, off, "BGNSTR inside a structure"));
                    }
                    if meters.is_none() {
                        return Err(bad(name, off, "a structure before the UNITS record"));
                    }
                    open = Some((
                        None,
                        Structure {
                            start: off,
                            end: 0,
                            refs: Vec::new(),
                        },
                    ));
                }
                ty::STRNAME => match &mut open {
                    Some((n @ None, _)) => *n = Some(text(payload)),
                    _ => return Err(bad(name, off, "STRNAME outside a structure or repeated")),
                },
                ty::SNAME => match &mut open {
                    Some((_, s)) => s.refs.push(text(payload)),
                    None => return Err(bad(name, off, "SNAME outside a structure")),
                },
                ty::ENDSTR => match open.take() {
                    Some((Some(n), mut s)) => {
                        s.end = off + len;
                        structs.push((n, s));
                    }
                    _ => return Err(bad(name, off, "ENDSTR without a named structure")),
                },
                ty::ENDLIB => {
                    if open.is_some() {
                        return Err(bad(name, off, "ENDLIB inside a structure"));
                    }
                    ended = true;
                    break;
                }
                _ => {}
            }
            off += len;
        }
        if !ended {
            return Err(bad(name, off.min(bytes.len()), "no ENDLIB record"));
        }
        let meters_per_dbu = meters.ok_or_else(|| bad(name, 0, "no UNITS record"))?;
        Ok(CellFile {
            name: name.to_owned(),
            bytes,
            meters_per_dbu,
            structs,
        })
    }
}

/// The scanned cell files and an index of their structures.
#[derive(Debug)]
pub struct CellLib {
    files: Vec<CellFile>,
    index: BTreeMap<String, (usize, usize)>,
}

impl CellLib {
    /// Indexes the files; the files are in the order given.
    ///
    /// # Errors
    ///
    /// `GDS0010` for a structure name that two structures have, one diagnostic per name.
    pub fn new(files: Vec<CellFile>) -> Result<CellLib, Vec<Diagnostic>> {
        let mut index = BTreeMap::new();
        let mut errs = Vec::new();
        for (fi, f) in files.iter().enumerate() {
            for (si, (n, _)) in f.structs.iter().enumerate() {
                if let Some((pf, _)) = index.insert(n.clone(), (fi, si)) {
                    errs.push(Diagnostic::new(
                        GDS0010,
                        format!("structure `{n}` is in {} and in {}", files[pf].name, f.name),
                    ));
                }
            }
        }
        if errs.is_empty() {
            Ok(CellLib { files, index })
        } else {
            Err(errs)
        }
    }

    /// True when a structure of this name is in the files.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    /// Checks that every file has `dbu_per_um` database units per micron.
    ///
    /// # Errors
    ///
    /// `GDS0007` for each file whose database unit differs by more than one part in a million.
    #[must_use]
    pub fn check_units(&self, dbu_per_um: u32) -> Vec<Diagnostic> {
        let want = 1e-6 / f64::from(dbu_per_um);
        self.files
            .iter()
            .filter(|f| (f.meters_per_dbu - want).abs() > want * 1e-6)
            .map(|f| {
                Diagnostic::new(
                    GDS0007,
                    format!(
                        "{} has a database unit of {:e} m, the design has {dbu_per_um} units per micron ({want:e} m)",
                        f.name, f.meters_per_dbu
                    ),
                )
            })
            .collect()
    }

    /// The structures that `roots` need, each after the structures it places, as handles for
    /// [`CellLib::copy_to`]. Roots are taken in the order given and each structure once.
    ///
    /// # Errors
    ///
    /// `GDS0005` for each root with no structure and each placed structure that no file has,
    /// one diagnostic per name, in the order met.
    pub fn closure(&self, roots: &[&str]) -> Result<Vec<(usize, usize)>, Vec<Diagnostic>> {
        let mut order = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut errs = Vec::new();
        let mut missing = std::collections::BTreeSet::new();
        // An explicit stack: (structure, next reference to visit). A cyclic placement
        // is cut where it closes; stream readers refuse such files, the scan does not.
        for root in roots {
            let Some(&h) = self.index.get(*root) else {
                if missing.insert((*root).to_owned()) {
                    errs.push(Diagnostic::new(
                        GDS0005,
                        format!("the cell `{root}` has no structure in the cell stream files"),
                    ));
                }
                continue;
            };
            if !seen.insert(h) {
                continue;
            }
            let mut stack = vec![(h, 0usize)];
            while let Some((cur, next)) = stack.pop() {
                let s = &self.files[cur.0].structs[cur.1];
                if let Some(r) = s.1.refs.get(next) {
                    stack.push((cur, next + 1));
                    match self.index.get(r) {
                        Some(&c) => {
                            if seen.insert(c) {
                                stack.push((c, 0));
                            }
                        }
                        None => {
                            if missing.insert(r.clone()) {
                                errs.push(Diagnostic::new(
                                    GDS0005,
                                    format!(
                                        "the structure `{}` places `{r}`, which no cell stream file has",
                                        s.0
                                    ),
                                ));
                            }
                        }
                    }
                } else {
                    order.push(cur);
                }
            }
        }
        if errs.is_empty() {
            Ok(order)
        } else {
            Err(errs)
        }
    }

    /// The name of the structure `h`.
    #[must_use]
    pub fn name_of(&self, h: (usize, usize)) -> &str {
        &self.files[h.0].structs[h.1].0
    }

    /// Appends the bytes of the structure `h` to `out` with the times of its `BGNSTR` set to
    /// zero.
    pub fn copy_to(&self, h: (usize, usize), out: &mut Vec<u8>) {
        let f = &self.files[h.0];
        let s = &f.structs[h.1].1;
        let from = out.len();
        out.extend_from_slice(&f.bytes[s.start..s.end]);
        // BGNSTR is 4 header bytes and 24 bytes of times.
        if out.len() - from >= 28 && out[from + 2] == ty::BGNSTR {
            out[from + 4..from + 28].fill(0);
        }
    }
}

/// A stream whose structures stand in for cells: one boundary of the size of each cell, on layer
/// 235 and datatype 4 (the usual cell boundary layer), for examples and tests that have no
/// layout of the cells. The times are set (not zero), as in a stream from a layout tool.
#[must_use]
pub fn stand_in(dbu_per_um: u32, cells: &[(String, i32, i32)]) -> Vec<u8> {
    use super::rec::{VERSION, dt, put, put_i16, put_none, put_str, put_xy, real8};
    let mut o = Vec::new();
    put_i16(&mut o, ty::HEADER, VERSION);
    put(&mut o, ty::BGNLIB, dt::I16, &[1; 24]);
    put_str(&mut o, ty::LIBNAME, "stand_in");
    let mut u = Vec::new();
    u.extend_from_slice(&real8(1.0 / f64::from(dbu_per_um)));
    u.extend_from_slice(&real8(1e-6 / f64::from(dbu_per_um)));
    put(&mut o, ty::UNITS, dt::REAL8, &u);
    for (name, w, h) in cells {
        put(&mut o, ty::BGNSTR, dt::I16, &[1; 24]);
        put_str(&mut o, ty::STRNAME, name);
        put_none(&mut o, ty::BOUNDARY);
        put_i16(&mut o, ty::LAYER, 235);
        put_i16(&mut o, ty::DATATYPE, 4);
        put_xy(&mut o, &[(0, 0), (*w, 0), (*w, *h), (0, *h), (0, 0)]);
        put_none(&mut o, ty::ENDEL);
        put_none(&mut o, ty::ENDSTR);
    }
    put_none(&mut o, ty::ENDLIB);
    o
}

#[cfg(test)]
mod tests {
    use super::super::rec::{dt, put, put_none, put_real, put_str};
    use super::*;

    /// A stream of the structures `(name, refs)`.
    pub(crate) fn stream(dbu_per_um: u32, structs: &[(&str, &[&str])]) -> Vec<u8> {
        let mut o = Vec::new();
        super::super::rec::put_i16(&mut o, ty::HEADER, 600);
        put(&mut o, ty::BGNLIB, dt::I16, &[0; 24]);
        put_str(&mut o, ty::LIBNAME, "L");
        let mut u = Vec::new();
        u.extend_from_slice(&super::super::rec::real8(1.0 / f64::from(dbu_per_um)));
        u.extend_from_slice(&super::super::rec::real8(1e-6 / f64::from(dbu_per_um)));
        put(&mut o, ty::UNITS, dt::REAL8, &u);
        for (n, refs) in structs {
            put(&mut o, ty::BGNSTR, dt::I16, &[1; 24]);
            put_str(&mut o, ty::STRNAME, n);
            for r in *refs {
                put_none(&mut o, ty::SREF);
                put_str(&mut o, ty::SNAME, r);
                put_none(&mut o, ty::ENDEL);
            }
            put_none(&mut o, ty::ENDSTR);
        }
        put_none(&mut o, ty::ENDLIB);
        let _ = put_real;
        o
    }

    #[test]
    fn the_closure_lists_a_placed_structure_before_its_user_and_zeroes_the_times() {
        let f = CellFile::scan(
            "a.gds",
            stream(1000, &[("top", &["leaf"]), ("leaf", &[]), ("x", &[])]),
        )
        .unwrap();
        let lib = CellLib::new(vec![f]).unwrap();
        let order = lib.closure(&["top"]).unwrap();
        assert_eq!(order.len(), 2);
        let mut out = Vec::new();
        for h in order {
            lib.copy_to(h, &mut out);
        }
        // leaf first: its BGNSTR times are zero, and its name follows.
        assert_eq!(&out[4..28], &[0u8; 24]);
        assert_eq!(&out[32..36], b"leaf");
        assert_eq!(lib.check_units(1000).len(), 0);
        let d = lib.check_units(2000);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code().as_str(), "GDS0007");
    }

    #[test]
    fn a_missing_structure_is_named_and_a_duplicate_is_refused() {
        let f = CellFile::scan("a.gds", stream(1000, &[("top", &["gone"])])).unwrap();
        let lib = CellLib::new(vec![f]).unwrap();
        let e = lib.closure(&["top", "nope"]).unwrap_err();
        assert_eq!(e.len(), 2);
        assert!(e.iter().all(|d| d.code().as_str() == "GDS0005"));
        assert!(e[0].message.contains("`gone`"), "{}", e[0].message);
        assert!(e[1].message.contains("`nope`"), "{}", e[1].message);
        let a = CellFile::scan("a.gds", stream(1000, &[("t", &[])])).unwrap();
        let b = CellFile::scan("b.gds", stream(1000, &[("t", &[])])).unwrap();
        let e = CellLib::new(vec![a, b]).unwrap_err();
        assert_eq!(e[0].code().as_str(), "GDS0010");
    }

    #[test]
    fn malformed_streams_are_errors_not_panics() {
        let good = stream(1000, &[("t", &[])]);
        for cut in [0, 3, 10, good.len() - 4, good.len() - 1] {
            let r = CellFile::scan("a.gds", good[..cut].to_vec());
            assert_eq!(r.unwrap_err().code().as_str(), "GDS0006", "cut {cut}");
        }
        let mut odd = good.clone();
        odd[1] = 5;
        assert!(CellFile::scan("a.gds", odd).is_err());
        let mut zero = good;
        zero[0] = 0;
        zero[1] = 0;
        assert!(CellFile::scan("a.gds", zero).is_err());
    }
}
