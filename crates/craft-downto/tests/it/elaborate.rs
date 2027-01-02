//! The top unit and its ports, and the two kinds of failure.

use craft_downto::{Failure, Mode, Options, Severity, Source, elaborate};

const COUNTER: &str = "\
library ieee;
use ieee.std_logic_1164.all;
use ieee.numeric_std.all;

entity Counter is
  port (
    Clk   : in    std_ulogic;
    Count : out   unsigned(7 downto 0);
    Pad   : inout std_logic
  );
end entity;

architecture rtl of Counter is
  signal value : unsigned(7 downto 0) := (others => '0');
begin
  process (Clk) begin
    if rising_edge(Clk) then
      value <= value + 1;
    end if;
  end process;
  Count <= value;
  Pad <= 'Z';
end architecture;
";

fn work<'a>(path: &'a str, text: &'a str) -> Source<'a> {
    Source {
        library: "work",
        path,
        text,
    }
}

#[test]
fn the_top_unit_has_its_ports_in_order_with_their_modes() {
    let top = elaborate(
        &[work("counter.vhd", COUNTER)],
        "work",
        "counter",
        Options::default(),
    )
    .unwrap();
    assert_eq!(
        (&*top.library, &*top.entity, &*top.architecture),
        ("work", "counter", "rtl")
    );
    let ports: Vec<_> = top.ports.iter().map(|p| (&*p.name, p.mode)).collect();
    assert_eq!(
        ports,
        [
            ("clk", Mode::In),
            ("count", Mode::Out),
            ("pad", Mode::Inout)
        ]
    );
    assert_eq!(top.findings, []);
}

#[test]
fn the_top_unit_is_found_in_its_library_among_several_files() {
    let package = Source {
        library: "lib",
        path: "widths.vhd",
        text: "package widths is constant w : positive := 4; end package;",
    };
    let top = work(
        "top.vhd",
        "library lib;
         entity top is port (d : in bit_vector(lib.widths.w - 1 downto 0)); end entity;
         architecture a of top is begin end architecture;",
    );
    let top = elaborate(&[top, package], "work", "top", Options::default()).unwrap();
    assert_eq!(top.entity, "top");
    assert_eq!(top.ports.len(), 1);
    assert_eq!((&*top.ports[0].name, top.ports[0].mode), ("d", Mode::In));
}

#[test]
fn an_error_in_the_sources_is_reported_at_its_place() {
    let text = "entity top is port (q : out bit); end entity;
                architecture a of top is begin q <= missing; end architecture;";
    let package = work("other.vhd", "package other is end package;");
    let failure = elaborate(
        &[package, work("top.vhd", text)],
        "work",
        "top",
        Options::default(),
    )
    .unwrap_err();
    let Failure::Sources(findings) = failure else {
        panic!("{failure:?}");
    };
    let errors: Vec<_> = findings
        .iter()
        .filter(|f| f.diagnostic.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{findings:?}");
    assert_eq!(&*errors[0].path, "top.vhd");
    assert_eq!(errors[0].diagnostic.span.source.0, 1);
    assert_eq!(&text[errors[0].diagnostic.span.range.clone()], "missing");
    assert!(errors[0].diagnostic.message.contains("missing"));
}

#[test]
fn a_top_entity_that_is_not_there_is_a_wrong_request() {
    let failure = elaborate(
        &[work("counter.vhd", COUNTER)],
        "work",
        "timer",
        Options::default(),
    )
    .unwrap_err();
    let Failure::Request(message) = failure else {
        panic!("{failure:?}");
    };
    assert!(message.contains("timer"), "{message}");
}

/// Without a library the top is that of the only one that has an entity or a configuration of its
/// name.
#[test]
fn a_top_without_a_library_is_the_one_of_its_name() {
    let of = |library, text| Source {
        library,
        path: library,
        text,
    };
    let both = "entity both is end; architecture a of both is begin end;";
    let one = format!("package t is end; {both}");
    let two = format!("entity t is end; architecture a of t is begin end; {both}");
    let sources = [
        of("one", &one),
        of("two", &two),
        of("ONE", "package p is end;"),
    ];
    let top = |library: Option<&str>, name: &str| {
        let found = elaborate(&sources, library, name, Options::default());
        found
            .map(|top| top.library)
            .map_err(|failure| match failure {
                Failure::Request(why) => why,
                other => panic!("{other:?}"),
            })
    };
    assert_eq!(top(None, "T").as_deref(), Ok("two"));
    assert_eq!(top(Some("one"), "both").as_deref(), Ok("one"));
    for (library, name, why) in [
        (
            None,
            "both",
            "the top both is in several libraries: one, two; name it as `library.entity`",
        ),
        (
            None,
            "p",
            "no entity or configuration p in the libraries one, two",
        ),
        (
            Some("one"),
            "t",
            "one.t is neither an entity nor a configuration",
        ),
    ] {
        assert_eq!(top(library, name).unwrap_err(), why);
    }
}

/// The place of a top without an architecture is the name in its declaration, and the finding has
/// the code of `downto`.
#[test]
fn a_top_without_an_architecture_is_an_error_at_its_name() {
    let text = "library ieee; use ieee.std_logic_1164.all; -- entity
         entity \\T\\ is end entity;";
    let sources = [work("p.vhd", "package p is end;"), work("t.vhd", text)];
    let found = elaborate(&sources, None, "\\T\\", Options::default());
    let Err(Failure::Sources(all)) = found else {
        panic!("{found:?}");
    };
    let [finding] = &*all else {
        panic!("{all:?}");
    };
    let d = &finding.diagnostic;
    assert_eq!((&*finding.path, d.code), ("t.vhd", "DT0430"));
    assert_eq!(&text[d.span.range.clone()], "\\T\\");
    assert_eq!(
        d.message,
        "entity work.\\T\\ has no architecture body (LRM 7.3.3, 14.5.4)"
    );
}
