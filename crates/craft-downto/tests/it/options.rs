//! The options: the language standard, the relaxed rules and the regions that are skipped; and
//! the refusal of ports of mode `linkage`.

use craft_downto::{
    Failure, Library, Mode, Options, Refused, Severity, Source, VhdlStd, elaborate, word,
};

use crate::word::print;

fn work(text: &str) -> Source<'_> {
    Source {
        library: "work",
        path: "top.vhd",
        text,
    }
}

const SKIP: Options<'_> = Options {
    std: VhdlStd::Vhdl2008,
    relaxed: true,
    translate_off: true,
    generics: &[],
    library: Library {
        libs: None,
        black_boxes: &[],
    },
};

/// Checks that `result` is a refusal for the constructs `want`, each with the text at its place.
#[track_caller]
fn refused<T: std::fmt::Debug>(
    text: &str,
    result: Result<T, impl Into<Refused>>,
    want: &[(&str, &str)],
) {
    let result = result.map_err(|e| e.into().failure);
    let Err(Failure::Unsupported(all)) = result else {
        panic!("{result:#?}");
    };
    let got: Vec<_> = all
        .iter()
        .map(|u| {
            assert_eq!(&*u.path, "top.vhd");
            (&*u.construct, &text[u.range.clone()])
        })
        .collect();
    assert_eq!(got, want);
}

#[test]
fn only_the_standard_of_2008_is_read() {
    let sources = [work(
        "entity top is end; architecture a of top is begin end;",
    )];
    assert_eq!(Options::default().std, VhdlStd::Vhdl2008);
    assert!(elaborate(&sources, "work", "top", Options::default()).is_ok());
    assert!(word(&sources, "work", "top", Options::default()).is_ok());
    for (std, year) in [(VhdlStd::Vhdl1993, 1993), (VhdlStd::Vhdl2019, 2019)] {
        let options = Options {
            std,
            ..Options::default()
        };
        let failure = Failure::Request(format!(
            "the VHDL frontend does not read IEEE Std 1076-{year}, only IEEE Std 1076-2008 \
             (`vhdl-2008`)"
        ));
        let top = elaborate(&sources, "work", "top", options);
        assert_eq!(top, Err(failure.clone()));
        let design = word(&sources, "work", "top", options);
        assert_eq!(design.err(), Some(failure.into()));
    }
}

/// A body without the word `pure` of its declaration (IEEE 1076-2008 4.10) is one of the
/// deviations that `downto` lists.
#[test]
fn a_deviation_from_the_standard_is_an_error_only_without_the_relaxed_rules() {
    let sources = [work(
        "package p is pure function f return bit; end package;
         package body p is function f return bit is begin return '1'; end function; end package body;
         entity top is port (q : out bit); end;
         architecture a of top is begin q <= '1'; end;",
    )];
    let top = elaborate(&sources, "work", "top", Options::default()).unwrap();
    assert_eq!(top.findings, []);
    let strict = Options {
        relaxed: false,
        ..Options::default()
    };
    let result = elaborate(&sources, "work", "top", strict);
    let Err(Failure::Sources(findings)) = result else {
        panic!("{result:#?}");
    };
    let got: Vec<_> = findings
        .iter()
        .map(|f| (f.diagnostic.code, f.diagnostic.severity))
        .collect();
    assert_eq!(got, [("DT0905", Severity::Error)]);
}

/// A process waits for the index of `mem(i).f`, which the text of IEEE 1076-2008 10.2 leaves out.
/// That is a deviation without a warning, and the strict mode has one error for the signal.
#[test]
fn an_index_that_a_process_has_to_wait_for_is_one_error_in_the_strict_mode() {
    let sources = [work(
        "entity top is port (i : in natural range 0 to 3; d : in bit_vector(3 downto 0);
           q, r : out bit); end;
         architecture a of top is type pair is record e, f : bit; end record;
           type pairs is array (0 to 3) of pair; signal mem : pairs; begin
           g : for k in 0 to 3 generate mem(k) <= (e => '0', f => d(k)); end generate;
           q <= mem(i).f and mem(i).e;
           process (all) begin r <= mem(i).f; end process;
         end;",
    )];
    let found = word(&sources, "work", "top", Options::default()).unwrap();
    assert_eq!(found.findings, []);
    let strict = Options {
        relaxed: false,
        ..Options::default()
    };
    let result = word(&sources, "work", "top", strict).map_err(|refused| refused.failure);
    let Err(Failure::Sources(findings)) = result else {
        panic!("{result:#?}");
    };
    let got: Vec<_> = (findings.iter().map(|f| &f.diagnostic))
        .map(|d| (d.code, d.severity, &sources[0].text[d.span.range.clone()]))
        .collect();
    let want = ("DT0921", Severity::Error, "i");
    assert_eq!(got, [want, want]);
}

/// A design with `region` before a statement with an error when `end` is a name that is not there.
fn with_region(region: &str, end: &str) -> String {
    format!(
        "entity top is port (q, r : out bit); end;
         architecture a of top is begin
           r <= '1';{region}
           q <= {end};
         end;"
    )
}

const REGION: &str = "  -- synthesis translate_off
           assert \u{e9} report 'no VHDL \"; r <= absent;
           -- synthesis translate_on";

#[test]
fn a_region_is_skipped_and_a_diagnostic_after_it_keeps_its_place() {
    // The same lines, without the region.
    let plain = with_region("\n\n", "missing");
    let text = with_region(REGION, "missing");
    let place = |text: &str| {
        let result = elaborate(&[work(text)], "work", "top", SKIP);
        let Err(Failure::Sources(findings)) = result else {
            panic!("{result:#?}");
        };
        assert_eq!(findings.len(), 1, "{findings:#?}");
        let range = findings[0].diagnostic.span.range.clone();
        assert_eq!(&text[range.clone()], "missing");
        let line = text[..range.start].matches('\n').count();
        let column = range.start - text[..range.start].rfind('\n').unwrap();
        (line, column)
    };
    assert_eq!(place(&text), place(&plain));
}

#[test]
fn the_word_ir_has_nothing_of_a_region() {
    let run = |text: &str| print(&word(&[work(text)], "work", "top", SKIP).unwrap().ir);
    let lowered = run(&with_region(REGION, "'0'"));
    // Spaces in the place of the region give the same Word IR, places included.
    let blank: String = REGION
        .bytes()
        .map(|b| if b == b'\n' { '\n' } else { ' ' })
        .collect();
    assert_eq!(lowered, run(&with_region(&blank, "'0'")));
}

#[test]
fn the_text_of_a_region_is_read_when_the_option_is_off() {
    let text = with_region(REGION, "'0'");
    let result = elaborate(&[work(&text)], "work", "top", Options::default());
    assert!(matches!(result, Err(Failure::Sources(_))), "{result:#?}");
    let good = "\n-- pragma translate_off\nassert false;\n-- pragma translate_on";
    let text = with_region(good, "'0'");
    refused(
        &text,
        word(&[work(&text)], "work", "top", Options::default()),
        &[(
            "translate_off directive: not in downto",
            "-- pragma translate_off",
        )],
    );
}

#[test]
fn a_directive_without_its_other_half_is_refused_in_every_source() {
    let text = with_region(" -- pragma translate_off", "'0'");
    let other = "package p is end; -- pragma translate_on";
    let result = elaborate(&[work(other), work(&text)], "work", "top", SKIP);
    let Err(Failure::Unsupported(all)) = result else {
        panic!("{result:#?}");
    };
    let got: Vec<_> = all.iter().map(|u| (&*u.construct, u.range.start)).collect();
    assert_eq!(
        got,
        [
            (
                "translate_on directive without a translate_off before it",
                other.find("--").unwrap()
            ),
            (
                "translate_off directive without a translate_on after it",
                text.find("--").unwrap()
            ),
        ]
    );
    let result = word(&[work(&text)], "work", "top", SKIP);
    refused(
        &text,
        result,
        &[(
            "translate_off directive without a translate_on after it",
            "-- pragma translate_off",
        )],
    );
}

#[test]
fn a_directive_in_a_string_is_text_and_one_in_a_block_comment_is_refused() {
    let text = "entity top is port (q : out bit); end; architecture a of top is
                  constant s : string(1 to 23) := \"-- pragma translate_off\";
                begin q <= '1'; end;";
    let run = |text: &str| word(&[work(text)], "work", "top", SKIP);
    assert!(run(text).is_ok());
    let block = "/* pragma translate_off */";
    let text = format!("{block} {text}");
    refused(
        &text,
        run(&text),
        &[("translate_off directive: not in downto", block)],
    );
}

#[test]
fn a_linkage_port_of_the_top_unit_is_refused_at_the_port() {
    let text = "entity top is port (a : in bit; b : linkage bit; c, d : linkage bit); end;
                architecture rtl of top is begin end;";
    let want = [
        ("port of mode linkage", "b"),
        ("port of mode linkage", "c"),
        ("port of mode linkage", "d"),
    ];
    let options = Options::default();
    refused(
        text,
        elaborate(&[work(text)], "work", "top", options),
        &want,
    );
    refused(text, word(&[work(text)], "work", "top", options), &want);
}

#[test]
fn a_linkage_port_below_the_top_unit_is_refused_at_the_port() {
    let text = "entity leaf is port (x1 : linkage bit); end;
                architecture rtl of leaf is begin end;
                entity top is port (a, b, c, d : inout bit); end;
                architecture rtl of top is
                  component cell is port (x2 : linkage bit); end component;
                begin
                  u : entity work.leaf port map (x1 => a);
                  v : cell port map (x2 => b);
                  w : cell port map (x2 => c);
                  k : block is port (x3 : linkage bit); port map (x3 => d); begin end block;
                end;";
    let what = "port of mode linkage";
    let options = Options::default();
    refused(
        text,
        word(&[work(text)], "work", "top", options),
        &[(what, "x1"), (what, "x2"), (what, "x3")],
    );
    // `elaborate` gives only the ports of the top unit.
    let top = elaborate(&[work(text)], "work", "top", options).unwrap();
    assert_eq!(top.ports[0].mode, Mode::Inout);
}
