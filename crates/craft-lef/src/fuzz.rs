//! Fuzz entry points and seed snippets for the LEF reader.
//!
//! The entry point runs the reader and asserts that every diagnostic span is in bounds. The reader
//! never panics otherwise. The `fuzz/` crate (cargo-fuzz) and the bounded proptest runs in this
//! module both call it.

use craft_api::diag::{Diagnostic, Location};

/// Small valid LEF snippets that cover every supported construct.
pub const SEEDS_LEF: &[&str] = &[
    // The rules of LEF58 properties, MINSIZE, MINIMUMCUT, antenna and non-default rules.
    r#"
VERSION 5.8 ;
LAYER nw
  TYPE MASTERSLICE ;
  PROPERTY LEF58_TYPE "TYPE NWELL ;" ;
END nw
LAYER m1
  TYPE ROUTING ;
  THICKNESS 0.36 ;
  MINSIZE 0.1 0.2 0.15 0.15 ;
  MINIMUMCUT 2 WIDTH 0.5 WITHIN 0.2 FROMABOVE LENGTH 1 WITHIN 2 ;
  MINIMUMCUT 2 WIDTH 0.6 FROMBELOW ;
  ANTENNAMODEL OXIDE2 ;
  ANTENNAAREARATIO 100 ;
  ANTENNADIFFAREARATIO PWL ( ( 0 1 ) ( 1 2 ) ) ;
  ANTENNACUMAREARATIO 200 ;
  ANTENNACUMDIFFAREARATIO 300 ;
  ANTENNAAREAFACTOR 2 DIFFUSEONLY ;
  ANTENNASIDEAREARATIO 10 ;
  ANTENNADIFFSIDEAREARATIO PWL ((0 1) (2 3)) ;
  ANTENNACUMSIDEAREARATIO 20 ;
  ANTENNACUMDIFFSIDEAREARATIO 30 ;
  ANTENNASIDEAREAFACTOR 1.5 ;
  ANTENNACUMROUTINGPLUSCUT ;
  ANTENNAGATEPLUSDIFF 2 ;
  ANTENNAAREAMINUSDIFF 0.5 ;
  ANTENNAAREADIFFREDUCEPWL ( ( 0 1 ) ( 1 0.5 ) ) ;
  PROPERTY LEF58_SPACING "SPACING 0.1 ENDOFLINE 0.2 EXACTWIDTH WRONGDIRSPACING 0.3
    OPPOSITEWIDTH 0.4 WITHIN 0.5 0.6 SAMEMASK ENDPRLSPACING 0.1 PRL 0.2 ENDTOEND 0.3 0.4 0.5
    EXTENSION 0.1 0.2 OTHERENDWIDTH 0.3 MINLENGTH 0.4 TWOSIDES PARALLELEDGE SUBTRACTEOLWIDTH 0.1
    WITHIN 0.2 PRL 0.3 MINLENGTH 0.4 TWOEDGES SAMEMETAL NONEOLCORNERONLY PARALLELSAMEMASK
    ENCLOSECUT BELOW 0.1 CUTSPACING 0.2 ALLCUTS ;
    SPACING 0.1 ENDOFLINE 0.2 WITHIN 0.3 MAXLENGTH 0.4 ENCLOSECUT ABOVE 0.1 CUTSPACING 0.2 ;" ;
  PROPERTY LEF58_EOLKEEPOUT "EOLKEEPOUT 0.1 EXTENSION 0.1 0.2 0.3 EXCEPTWITHIN 0 0.1 CORNERONLY ;
    EOLKEEPOUT 0.1 0.2 WRONGWAYONLY EXTENSION 0.1 0.2 0.3 CORNERONLY EXCEPTFROM BACKEDGE
      EXTRAFORWARDKEEPOUT 0.1 0.2 OTHEREOL 0.1 0.2 MASK 1 TWOSIDES SAMEMASK
      EXCEPTSAMESIDEMETAL 0 0.1 0.2 EXCEPTLINEENDSPACING 0.1 EOLWITHINCUT 0.1 FROMABOVE
      EXCEPTEOLSPACING 0.1 EXCEPTSAMEMETAL ;
    EOLKEEPOUT 0.1 EXTENSION 0 0 0 CLASS c OTHERENDEOL CORNERONLY EXCEPTFROM BACKEDGE
      FORWARDGAP 0.1 EXACTALIGNED 0.1 ;
    EOLKEEPOUT 0.1 EXTENSION 0 0 0 CORNERONLY EXCEPTFROM BACKEDGE EXACTALIGNED 0.1
      EXCEPTNOOPPSIDEMETAL 0 0.1 0.2 EOLWITHINCUT 0.1 FROMBELOW ;
    EOLKEEPOUT 0.1 RIGHTWAYONLY EXTENSION 0 0 0 CORNERONLY EXCEPTFROM FRONTEDGE DIFFMASK
      EXCEPTLINEENDGAP ;" ;
  PROPERTY LEF58_LINEENDGAP "LINEENDGAP 0.1 WIDTH 0.2 MASK 1 ;" ;
  PROPERTY LEF58_CORNERSPACING "CORNERSPACING CONVEXCORNER SAMEMASK CORNERONLY 0.1 EXCEPTEOL 0.2
    EXCEPTJOGLENGTH 0.3 EDGELENGTH 0.4 INCLUDELSHAPE EXCEPTSAMENET WIDTH 0 SPACING 0.1
    WIDTH 0.2 SPACING 0.2 0.3 ;
    CORNERSPACING CONVEXCORNER CORNERTOCORNER WIDTH 0 SPACING 0.1 ;
    CORNERSPACING CONCAVECORNER MINLENGTH 0.1 EXCEPTNOTCH 0.2 EXCEPTSAMEMETAL WIDTH 0 SPACING 0.1 ;" ;
  PROPERTY LEF58_WIDTHTABLE "WIDTHTABLE 0.1 0.2 WRONGDIRECTION ORTHOGONAL ;" ;
  PROPERTY LEF58_SPACINGTABLE "SPACINGTABLE PARALLELRUNLENGTH DIAGONAL WRONGDIRECTION SAMEMASK
    EXCEPTEOL 0.1 -0.1 0.2 WIDTH 0 0.1 0.2 WIDTH 0.3 EXCEPTWITHIN 0.1 0.2 0.2 0.3 ;
    SPACINGTABLE TWOWIDTHS MASK 1 EXCEPTEOL 0.1 FILLCONCAVECORNER 0.1 WIDTH 0 0.1 0.2
    WIDTH 0.2 PRL -0.1 0.2 0.3 ; SPACINGTABLE INFLUENCE WIDTH 1 WITHIN 2 SPACING 3 ;" ;
  PROPERTY LEF_CDN_SPACINGTABLE "SPACINGTABLE DIRECTIONALSPANLENGTH WRONGDIRECTION SAMEMASK
    EXCEPTJOGLENGTH 0.1 EDGELENGTH INCLUDELSHAPE EXCEPTEOL 0.1 EXACTSPANLENGTHSPACING 0.1 TO
    0.2 PRL 0.1 0.2 0.3 PRL -0.1 0.2 SPANLENGTH 0 EXACTSPACING 0.1 NOEXCEPTEOL 0.2 0.3
    SPANLENGTH 0.2 SPACINGTOMINSPAN 0.1 EXACTSELFSPACING 0.2 EOLSPACING 0.3 0.3 0.4 ;" ;
  PROPERTY LEF58_PITCH "PITCH 0.1 0.2 FIRSTLASTPITCH 0.3 ;" ;
  PROPERTY LEF58_RIGHTWAYONGRIDONLY "RIGHTWAYONGRIDONLY CHECKMASK ;" ;
  PROPERTY LEF58_RECTONLY "RECTONLY EXCEPTNONCOREPINS ;" ;
  PROPERTY LEF58_MINWIDTH "MINWIDTH 0.1 WRONGDIRECTION ; MINWIDTH 0.05 ;" ;
  PROPERTY LEF58_AREA "AREA 0.1 MASK 1 EXCEPTMINWIDTH 0.1 ;
    AREA 0.2 EXCEPTEDGELENGTH 0.1 0.2 EXCEPTMINSIZE 0.1 0.2 0.3 0.4 EXCEPTSTEP 0.1 0.2 ;
    AREA 0.3 EXCEPTEDGELENGTH 0.1 ; AREA 0.4 RECTWIDTH 0.1 ; AREA 0.5 EXCEPTRECTANGLE ;
    AREA 0.6 LAYER t OVERLAP 1 ;" ;
  PROPERTY LEF58_ENCLOSUREWITHEOL "ENCLOSUREWITHEOL 0.2 MASK 1 CUTWITHIN 0.1
    EXCEPTNOCUTINOTHERMETALLENGTH 0.1 0.2 CUTCLASS a FROMABOVE ENCLOSURE 0.05
    EXCEPTLINEENDSPACING 0.1 ;
    ENCLOSUREWITHEOL 0.2 FROMBELOW ENCLOSURESPACING 0.1 0.05 ENCLOSURESPACING 0.2 0.06 ;" ;
END m1
LAYER v0
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS "CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 ;" ;
END v0
LAYER v1
  TYPE CUT ;
  PROPERTY LEF58_CUTCLASS "CUTCLASS a WIDTH 0.1 ; CUTCLASS b WIDTH 0.1 LENGTH 0.2 CUTS 2 ;" ;
  PROPERTY LEF58_SPACINGTABLE "SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 ;
    SPACINGTABLE DEFAULT 0.1 SAMENET LAYER v0 NOSTACK NONZEROENCLOSURE CENTERTOCENTER a TO b
      CENTERANDEDGE NOPRL b TO a PRL 0.1 HORIZONTAL MAXXY a TO b 0.2
      CUTCLASS a SIDE a END b
      a 0.1 - - 0.2 0.3 0.4
      b - - 0.5 0.6 - - ;
    SPACINGTABLE SAMEMETAL CUTCLASS a b a 0.1 0.1 - - ;
    SPACINGTABLE SAMEVIA PRL 0.1 VERTICAL CUTCLASS a a - - ;
    SPACINGTABLE SAMENET LAYER v0 NOSTACK EXCEPTENCLOSURE 0.1 ABOVE PRL USEDEFAULT MAXXY
      a TO b 0.2 HORIZONTAL CUTCLASS a a 0.1 0.2 ;
    SPACINGTABLE LAYER v0 NONZEROENCLOSURE CUTCLASS a a 0 0.2 ;
    SPACINGTABLE LAYER v0 EXCEPTENCLOSURE 0 BELOW CUTCLASS a a 0 0.2 ;" ;
  PROPERTY LEF58_SPACING "SPACING 0.2 ADJACENTCUTS 3 WITHIN 0.3 EXCEPTSAMEPGNET ENCLOSURE BELOW
      0.05 ANYCUT EXCEPTSAMEMETAL METALMASK 1 METALWIDTH 0.4 CUTCLASS a TO ALL PRL 0 VERTICAL ;
    SPACING 0.2 CENTERTOCENTER ADJACENTCUTS 2 WITHIN 0.3 0.4 ; SPACING 0.1 PARALLELWITHIN 0.02 ;" ;
  PROPERTY LEF58_ENCLOSURE "ENCLOSURE CUTCLASS a ABOVE EOL 0.1 MINLENGTH 0.2 EOLONLY
      SHORTEDGEONEOL 0.1 0.2 ;
    ENCLOSURE BELOW END 0.1 SIDE 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 PRL ;
    ENCLOSURE 0.1 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 NOSHAREDEDGE ;
    ENCLOSURE BELOW 0 0.03 HOLLOW HORIZONTAL 0.02 ;" ;
  PROPERTY LEF_CDN_TYPE "TYPE HIGHR ;" ;
END v1
LAYER m2
  TYPE ROUTING ;
  PROPERTY LEF_CDN_WIDTHTABLE "WIDTHTABLE 0.1 ;" LEF_CDN_RECTONLY "RECTONLY ;" LEF_CDN_AREA "AREA 0.1 ;" LEF_CDN_ENCLOSUREWITHEOL "ENCLOSUREWITHEOL 0.2 ENCLOSURESPACING 0.1 0.05 ;" ;
END m2
NONDEFAULTRULE wide
  HARDSPACING ;
  LAYER m1
    WIDTH 0.2 ;
    SPACING 0.3 ;
    WIREEXTENSION 0.1 ;
  END m1
  USEVIA fixed ;
  USEVIARULE gen ;
  MINCUTS v1 2 ;
END wide
"#,
    // Vias, via rules and every layer rule form.
    r"
VERSION 5.8 ;
LAYER m1
  TYPE ROUTING ;
  SPACING 0.1 ;
  SPACING 0.2 RANGE 0.3 0.4 INFLUENCE 0.5 RANGE 0.6 0.7 ;
  SPACING 0.2 RANGE 0.3 0.4 USELENGTHTHRESHOLD ;
  SPACING 0.2 LENGTHTHRESHOLD 0.9 RANGE 0.1 0.2 ;
  SPACING 0.3 ENDOFLINE 0.2 WITHIN 0.1 PARALLELEDGE 0.4 WITHIN 0.5 TWOEDGES ;
  SPACING 0.1 SAMENET PGONLY ;
  SPACING 0.1 NOTCHLENGTH 0.4 ;
  SPACING 0.1 ENDOFNOTCHWIDTH 0.1 NOTCHSPACING 0.2 NOTCHLENGTH 0.3 ;
  SPACINGTABLE PARALLELRUNLENGTH 0 1
    WIDTH 0 0.1 0.2
    WIDTH 1 0.3 0.4 ;
  SPACINGTABLE INFLUENCE WIDTH 1 WITHIN 2 SPACING 3 ;
  SPACINGTABLE TWOWIDTHS WIDTH 0 0.1 0.2 WIDTH 1 PRL 2 0.3 0.4 ;
  AREA 0.08 ;
  MINWIDTH 0.1 ;
  MAXWIDTH 9 ;
  MINSTEP 0.05 OUTSIDECORNER LENGTHSUM 0.2 ;
  MINSTEP 0.05 MAXEDGES 2 ;
  MINENCLOSEDAREA 0.14 WIDTH 0.5 ;
  MAXIMUMDENSITY 70 ;
  MINIMUMDENSITY 20 ;
  DENSITYCHECKWINDOW 700 600 ;
  DENSITYCHECKSTEP 70 ;
END m1
LAYER v1
  TYPE CUT ;
  SPACING 0.2 CENTERTOCENTER SAMENET ADJACENTCUTS 3 WITHIN 0.3 EXCEPTSAMEPGNET ;
  SPACING 0.2 LAYER m1 STACK ;
  SPACING 0.2 PARALLELOVERLAP ;
  SPACING 0.2 AREA 0.01 ;
  ENCLOSURE BELOW 0.1 0.2 WIDTH 0.3 EXCEPTEXTRACUT 0.4 ;
  ENCLOSURE 0.1 0.2 LENGTH 0.5 ;
  RESISTANCE 4.5 ;
  SPACINGTABLE ORTHOGONAL WITHIN 0.1 SPACING 0.2 ;
END v1
LAYER m2
  TYPE ROUTING ;
END m2
VIA fixed DEFAULT
  RESISTANCE 2 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
  LAYER m1 ;
    POLYGON 0 0 1 0 1 1 ;
  LAYER m2 ;
    RECT -0.2 -0.2 0.2 0.2 ;
END fixed
VIARULE gen GENERATE DEFAULT
  LAYER m1 ;
    ENCLOSURE 0.1 0.2 ;
    WIDTH 0.1 TO 9 ;
  LAYER m2 ;
    ENCLOSURE 0.3 0.4 ;
  LAYER v1 ;
    RECT -0.1 -0.1 0.1 0.1 ;
    SPACING 0.4 BY 0.5 ;
    RESISTANCE 3 ;
END gen
VIA made
  VIARULE gen ;
  CUTSIZE 0.2 0.2 ;
  LAYERS m1 v1 m2 ;
  CUTSPACING 0.3 0.3 ;
  ENCLOSURE 0.1 0.2 0.3 0.4 ;
  ROWCOL 2 3 ;
  ORIGIN 1 2 ;
  OFFSET 0 0 1 1 ;
  PATTERN 2_F ;
END made
VIARULE list
  LAYER m1 ;
    DIRECTION HORIZONTAL ;
    WIDTH 0.5 TO 1 ;
  LAYER m2 ;
    DIRECTION VERTICAL ;
  VIA fixed ;
END list
END LIBRARY
",
    r#"
VERSION 5.7 ;
BUSBITCHARS "[]";
DIVIDERCHAR "/" ;
UNITS
  TIME NANOSECONDS 1 ;
  CAPACITANCE PICOFARADS 1 ;
  RESISTANCE OHMS 1 ;
  DATABASE MICRONS 1000 ;
END UNITS
MANUFACTURINGGRID 0.005 ;
SITE unit
  CLASS CORE ;
  SYMMETRY Y ;
  SIZE 0.46 BY 2.72 ;
END unit
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  PITCH 0.46 0.34 ;
  OFFSET 0.17 ;
  WIDTH 0.14 ;
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  EDGECAPACITANCE 40.567E-6 ;
END met1
LAYER via
  TYPE CUT ;
  RESISTANCE 4.5 ;
END via
END LIBRARY
"#,
    r#"
VERSION 5.7 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
MACRO buf
  CLASS CORE ;
  FOREIGN buf_cell 0.1 0.2 FS ;
  ORIGIN 0.1 -0.2 ;
  SIZE 1.38 BY 2.72 ;
  SYMMETRY X Y R90 ;
  SITE unit ;
  PROPERTY sc_abstract modelx ;
  PIN A
    DIRECTION INPUT ;
    USE SIGNAL ;
    ANTENNADIFFAREA 0.4 LAYER met1 ;
    ANTENNAPARTIALMETALAREA 1 ;
    ANTENNAPARTIALMETALSIDEAREA 2 ;
    ANTENNAPARTIALCUTAREA 3 ;
    ANTENNAMODEL OXIDE1 ;
    ANTENNAGATEAREA 0.2 ;
    ANTENNAMAXAREACAR 5 LAYER met1 ;
    ANTENNAMAXSIDEAREACAR 6 LAYER met1 ;
    ANTENNAMAXCUTCAR 7 LAYER met1 ;
    PORT
      LAYER met1 ;
        RECT 0.32 1.075 0.65 1.315 ;
    END
  END A
  PIN Y
    DIRECTION OUTPUT TRISTATE ;
    USE SIGNAL ;
    PROPERTY LEF58_MUSTJOINALLPORTS "MUSTJOINALLPORTS ;" LEF_CDN_MUSTJOINALLPORTS "MUSTJOINALLPORTS ;" LEF58_VIAINPINONLY "VIAINPINONLY ;" LEF_CDN_VIAINPINONLY "VIAINPINONLY ;" ;
    PORT
      LAYER met1 ;
        RECT 0.72 0.255 1.05 0.885 ;
    END
  END Y
  OBS
    LAYER met1 ;
      RECT 0 0 0.1 0.1 ;
  END
END buf
END LIBRARY
"#,
    include_str!("../../sc-io/testdata/lef/lef60.lef"),
    // The mask statements.
    r#"
VERSION 5.8 ;
FIXEDMASK ;
PROPERTYDEFINITIONS
  LIBRARY LEF58_LAYERMASKSHIFT STRING "LAYERMASKSHIFT m1 MACROCLASS CORE ENDCAP ;" ;
  LIBRARY LEF_CDN_LAYERMASKSHIFT STRING "LAYERMASKSHIFT m1 ;" ;
END PROPERTYDEFINITIONS
LAYER m1
  TYPE ROUTING ;
  MASK 2 ;
END m1
MACRO m
  FIXEDMASK ;
  PROPERTY LEF58_LAYERMASKSHIFT "LAYERMASKSHIFT m1 ;" ;
END m
END LIBRARY
"#,
    r#"
VERSION 6.0 ;
MACRO m
  PIN a
    PORT
      LAYER met1 EXCEPTPGNET SPACING 0.2 ;
        RECT 0 0 1 1 ;
      LAYER met1 DESIGNRULEWIDTH 0.3 NOROUTE ;
        RECT 0 0 1 1 ;
      VIA PROPERTY k "v" MASK 1 0.5 0.5 via1 ;
      LAYER met1 ;
        RECT MASK 1 0 0 1 1 ;
        POLYGON MASK 2 0 0 1 0 1 1 ;
    END
  END a
  OBS
    VIA PROPERTY k 2 0.5 0.5 via1 ;
    LAYER met1 SPACING 0.05 ;
      RECT MASK 3 0 0 1 1 ;
      POLYGON MASK 1 0 0 1 0 1 1 ;
  END
  OBSSPACING FULLDRC LAYER met1 ;
  OBSSPACING 0.2 LAYER met2 ;
END m
END LIBRARY
"#,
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

/// Reads `data` as LEF and checks every diagnostic span.
///
/// # Panics
///
/// Only when a diagnostic span is out of bounds.
pub fn lef(data: &[u8]) {
    match crate::read(data, "fuzz.lef") {
        Ok((_, diags)) | Err(diags) => check(&diags, data.len()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::coverage::{Construct, Support};

    const INSERTS_LEF: &[&str] = &[
        "{",
        "}",
        "(",
        ")",
        ";",
        ":",
        "\"",
        "/*",
        "\\\n",
        "END",
        "\n",
        "PROPERTY",
        "SPACING",
        "MASK",
        "VERSION 5.8 ;\n",
    ];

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
        fn lef_random_bytes(d in prop::collection::vec(any::<u8>(), 0..4096)) {
            lef(&d);
        }

        #[test]
        fn lef_mutated_seeds(d in mutated(SEEDS_LEF, INSERTS_LEF)) {
            lef(&d);
        }
    }

    #[test]
    fn seeds_parse_clean() {
        for s in SEEDS_LEF {
            let (_, diags) = crate::read(s.as_bytes(), "s.lef").unwrap();
            assert!(
                diags.iter().all(|d| d.code() != crate::codes::LEF0004
                    && d.code() != crate::codes::LEF0007
                    && d.code() != crate::codes::LEF0008),
                "{diags:?}"
            );
        }
    }

    fn assert_covered(table: &[Construct], seeds: &[&str]) {
        for c in table.iter().filter(|c| c.support == Support::Supported) {
            assert!(
                seeds.iter().any(|s| s.contains(c.name)),
                "no seed uses {} {}",
                c.context,
                c.name
            );
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        assert_covered(crate::constructs::CONSTRUCTS, SEEDS_LEF);
    }
}
