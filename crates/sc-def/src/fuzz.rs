//! Fuzz entry points and seed snippets for the DEF reader.
//!
//! The entry point runs the reader and asserts that every diagnostic span is in bounds. The reader
//! never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest runs in this
//! module both call it.

use craft_api::diag::{Diagnostic, Location};

/// Small valid DEF snippets that cover every supported construct.
pub const SEEDS_DEF: &[&str] = &[
    // Routing: vias, the gcell grid, special and regular wiring.
    r"
VERSION 5.8 ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
GCELLGRID X 0 DO 4 STEP 1000 ;
GCELLGRID Y 0 DO 4 STEP 1000 ;
VIAS 2 ;
 - v1 + RECT m1 ( 0 0 ) ( 1 1 ) + RECT c1 + MASK 1 ( 0 0 ) ( 1 1 ) + RECT m2 ( 0 0 ) ( 1 1 ) ;
 - v2 + VIARULE r + CUTSIZE 1 1 + LAYERS m1 c1 m2 + CUTSPACING 1 1 + ENCLOSURE 0 0 0 0
   + ROWCOL 1 2 + ORIGIN 0 0 + OFFSET 0 0 0 0 + PATTERN 1_C ;
END VIAS
NONDEFAULTRULES 1 ;
 - ndr + LAYER m1 WIDTH 20 SPACING 40 + LAYER m2 WIDTH 20 ;
END NONDEFAULTRULES
SPECIALNETS 1 ;
 - vdd + ROUTED m1 10 + SHAPE RING ( 0 0 ) ( 10 0 ) v1 NEW m2 10 ( 10 0 5 ) ( 10 10 )
   + FIXED + SHAPE PADRING + RECT m1 ( 0 0 ) ( 1 1 )
   + COVER + SHAPE BLOCKRING + MASK 121 + VIA v1 N ( 0 0 ) ( 5 5 )
   + ROUTED m1 0 + SHAPE STRIPE ( 0 0 ) v1 DO 2 BY 2 STEP 5 5
   + ROUTED + SHAPE FOLLOWPIN + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE IOWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE COREWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE BLOCKWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE BLOCKAGEWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE FILLWIRE + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE FILLWIREOPC + RECT m1 ( 0 0 ) ( 1 1 )
   + ROUTED + SHAPE DRCFILL + RECT m1 ( 0 0 ) ( 1 1 ) ;
END SPECIALNETS
NETS 1 ;
 - n + ROUTED m1 ( 0 0 ) MASK 1 ( 10 0 ) MASK 012 v1 ( 10 10 ) NEW m1 ( 5 5 ) RECT ( 0 0 1 1 ) VIRTUAL ( 5 9 )
   + FIXED m1 ( 0 0 ) ( 0 1 ) + COVER m1 ( 0 0 ) ( 0 1 ) + NOSHIELD m1 ( 0 0 ) ( 0 1 )
   + NONDEFAULTRULE ndr + ROUTED m1 TAPER ( 0 0 ) ( 0 1 ) NEW m1 TAPERRULE ndr ( 0 0 ) ( 0 1 ) ;
END NETS
END DESIGN
",
    // A wire width of regular wiring (DEF 6.0).
    r"
VERSION 6.0 ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
NETS 1 ;
 - n + ROUTED m1 ( 0 0 ) WIDTH 5 ( 10 0 ) ;
END NETS
END DESIGN
",
    r#"
VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 20000 10000 ) ;
HISTORY a note ;
BEGINEXT "tag"
 free text
ENDEXT
ROW row0 unit 0 0 N DO 10 BY 1 STEP 460 0 ;
ROW row1 unit 0 2720 FS DO 10 BY 1 ;
TRACKS X 230 DO 40 STEP 460 LAYER met1 met2 ;
TRACKS Y 170 DO 30 STEP 340 MASK 1 SAMEMASK LAYER met1 ;
COMPONENTS 6 ;
 - u6 BUF + PLACED ( 0 0 ) S ;
 - u5 BUF + PLACED ( 0 0 ) FW ;
 - u1 BUF + PLACED ( 1000 2000 ) N ;
 - u2 BUF + FIXED ( 3000 2000 ) FS ;
 - u3 BUF + COVER ( 0 0 ) E ;
 - u4 BUF + UNPLACED ;
END COMPONENTS
PINS 5 ;
 - a[0] + NET n1 + DIRECTION INPUT + USE SIGNAL
   + LAYER met2 ( 0 0 ) ( 100 100 ) + PLACED ( 500 0 ) W ;
 - y + NET n2 + DIRECTION OUTPUT + USE CLOCK
   + PORT + LAYER met2 ( 0 0 ) ( 100 100 ) + FIXED ( 900 0 ) FN ;
 - t + NET n3 + DIRECTION FEEDTHRU + USE ANALOG + COVER ( 0 0 ) FE ;
 - vdd + NET vdd + SPECIAL + DIRECTION INOUT + USE POWER + FIXED ( 0 0 ) N ;
 - vss + NET vss + SPECIAL + DIRECTION INOUT + USE GROUND + FIXED ( 0 0 ) N ;
END PINS
NETS 5 ;
 - n1 ( PIN a[0] ) ( u1 A ) + USE SIGNAL ;
 - n2 ( u1 Y ) ( u2 A ) ( u3 A ) + USE RESET
   + ROUTED met1 ( 0 0 ) ( 100 0 ) NEW met2 ( 100 0 ) ( 100 100 ) ;
 - n3 ( u2 Y ) + USE SCAN ;
 - n4 ( u3 Y ) + USE TIEOFF ;
 - n5 ( u4 Y ) + SOURCE NETLIST + PROPERTY p 1 ;
END NETS
GROUPS 1 ;
 - g0 u1 u2* ;
END GROUPS
END DESIGN
"#,
    r#"
VERSION 6.0 ;
BUSBITCHARS "<>" ;
DESIGN other ;
UNITS DISTANCE MICRONS 2000 ;
PROPERTYDEFINITIONS
 COMPONENT p STRING ;
END PROPERTYDEFINITIONS
PINS 1 ;
 - p<1> + NET n + LAYER met2 ( 1000 1000 ) ( 1030 1135 ) + FIXED ;
END PINS
SPECIALNETS 1 ;
 - VDD ( * VDD ) + USE POWER + ROUTED met1 200 ( 0 0 ) ( 1000 0 ) ;
END SPECIALNETS
BLOCKAGES 4 ;
 - LAYER met1 RECT ( 0 0 ) ( 10 10 ) ;
 - PLACEMENT + SOFT 40 RECT ( 0 0 ) ( 10 10 ) RECT ( 20 20 ) ( 30 30 ) ;
 - PLACEMENT + PARTIAL 60 RECT ( 0 0 ) ( 5 5 ) ;
 - PLACEMENT RECT ( 1 1 ) ( 2 2 ) ;
END BLOCKAGES
REGIONS 2 ;
 - r1 ( 0 0 ) ( 100 100 ) + TYPE FENCE ;
 - r2 ( 0 0 ) ( 100 100 ) ( 200 200 ) ( 300 300 ) + TYPE GUIDE ;
END REGIONS
GROUPS 2 ;
 - g1 + COMPONENTS u1 u2 + REGION r1 ;
 - g2 + COMPONENTS u3 u4 + REGION r2 ;
END GROUPS
END DESIGN
"#,
    include_str!("../../sc-io/testdata/def/sky130_60.def"),
    include_str!("../../sc-io/testdata/def/orfs_pins.def"),
    include_str!("../../sc-io/testdata/def/scanchains_58.def"),
];

/// Asserts that every location of every diagnostic is a span inside `0..=len`.
fn check(diags: &[Diagnostic], len: usize) {
    for d in diags {
        for loc in &d.locations {
            let Location::Span { start, end, .. } = loc else {
                panic!("diagnostic {} has a non-span location", d.code().as_str());
            };
            assert!(
                start <= end && craft_api::diag::text_index(*end) <= len,
                "diagnostic {} span {start}..{end} is out of bounds for length {len}",
                d.code().as_str()
            );
        }
    }
}

/// Reads `data` as DEF and checks every diagnostic span.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn def(data: &[u8]) {
    match crate::read(data, "fuzz.def") {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

#[cfg(test)]
mod tests {
    use craft_format::coverage::{Construct, Support};
    use proptest::prelude::*;

    use super::*;

    const INSERTS_DEF: &[&str] = &[
        ";",
        "(",
        ")",
        "+",
        "-",
        "\"",
        "#\n",
        "\n",
        "END",
        "COMPONENTS",
        "PINS",
        "NETS",
        "PLACED",
        "FIXED",
        "DESIGN",
        "VERSION",
        "UNITS",
        "ROW",
        "TRACKS",
        "BLOCKAGES",
        "REGIONS",
        "GROUPS",
        "LAYER",
        "RECT",
        "PORT",
        "SPECIAL",
        "SPECIALNETS",
        "VIAS",
        "GCELLGRID",
        "ROUTED",
        "NEW",
        "SHAPE",
        "VIA",
        "VIRTUAL",
        "WIDTH",
        "NONDEFAULTRULES",
        "NONDEFAULTRULE",
        "TAPER",
        "TAPERRULE",
        "SCANCHAINS",
        "PARTITION",
        "MAXBITS",
        "COMMONSCANPINS",
        "START",
        "FLOATING",
        "ORDERED",
        "STOP",
        "BITS",
    ];

    /// A seed index and up to 8 edits.
    fn mutated(
        seeds: &'static [&'static str],
        inserts: &'static [&'static str],
    ) -> impl Strategy<Value = Vec<u8>> {
        let seeds: Vec<Vec<u8>> = seeds.iter().map(|s| s.as_bytes().to_vec()).collect();
        let edit = (0..5_u8, any::<usize>(), any::<usize>(), any::<u8>());
        (0..seeds.len(), prop::collection::vec(edit, 0..=8)).prop_map(move |(i, edits)| {
            let mut b = seeds[i].clone();
            for (kind, a, c, byte) in edits {
                let pos = if b.is_empty() { 0 } else { a % b.len() };
                match kind {
                    0 if !b.is_empty() => b[pos] ^= byte | 1,
                    1 if !b.is_empty() => {
                        let end = (pos + c % 64).min(b.len());
                        b.drain(pos..end);
                    }
                    2 => b.truncate(pos),
                    _ => {
                        let s = inserts[c % inserts.len()].as_bytes();
                        b.splice(pos..pos, s.iter().copied());
                    }
                }
            }
            b
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]

        #[test]
        fn def_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            def(&d);
        }

        #[test]
        fn def_mutated_seeds(d in mutated(SEEDS_DEF, INSERTS_DEF)) {
            def(&d);
        }
    }

    #[test]
    fn def_seeds_parse_clean() {
        for s in SEEDS_DEF {
            let (_, diags) = crate::read(s.as_bytes(), "s.def").unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::DEF0004
                    && d.code() != crate::codes::DEF0008
                    && d.code() != crate::codes::DEF0009),
                "{diags:?}"
            );
        }
    }

    /// Checks that some DEF seed has every Supported keyword row as a whole token. A row
    /// whose name starts with a lowercase letter or a `(` names a grammar slot, not a keyword, and is
    /// skipped.
    fn assert_def_covered(table: &[Construct], seeds: &[&str]) {
        let tokens: std::collections::HashSet<&str> = seeds
            .iter()
            .flat_map(|s| s.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '&')))
            .collect();
        for c in table.iter().filter(|c| {
            c.support == Support::Supported
                && !c.name.starts_with(|n: char| n.is_lowercase() || n == '(')
        }) {
            assert!(
                tokens.contains(c.name),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        assert_def_covered(crate::CONSTRUCTS, SEEDS_DEF);
    }
}
