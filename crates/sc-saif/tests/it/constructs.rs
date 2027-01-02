//! One small file for every row of the construct table: a supported row reads and shows its
//! effect on the model, an error row is rejected with its code. The list is checked against
//! `CONSTRUCTS`, so a new row needs a case.

use std::collections::BTreeSet;

use craft_api::coverage::Support;
use sc_saif::{
    Attr, Body, CONSTRUCTS, CondDirective, Content, Edge, Expr, Kind, Module, PortDirective, Saif,
    TimeUnit, Timescale, Toggle,
};

use crate::{backward, errs, library, ok, rtl, top};

enum Expect {
    Ok(fn(&Saif) -> bool),
    /// Reads, with a note of this code, and shows its effect on the model.
    Note(&'static str, fn(&Saif) -> bool),
    Err(&'static str),
}

fn lib_module(s: &Saif) -> &Module {
    let Content::Library(l) = &s.content else {
        panic!("not a library file")
    };
    &l[0].modules[0]
}

fn cond_directive(s: &Saif) -> &CondDirective {
    match &lib_module(s).ports[0].directives[0] {
        PortDirective::Cond(c) => c,
        PortDirective::Path(_) => panic!("not a cond directive"),
    }
}

fn cases() -> Vec<(&'static str, &'static str, String, Expect)> {
    vec![
        (
            "file",
            "SAIFILE",
            backward(""),
            Expect::Ok(|s| s.kind == Kind::Backward),
        ),
        (
            "header",
            "SAIFVERSION",
            backward(""),
            Expect::Ok(|s| s.header.version == "2.0"),
        ),
        (
            "header",
            "DIRECTION",
            backward(""),
            Expect::Ok(|s| s.header.direction == "backward"),
        ),
        (
            "header",
            "DESIGN",
            backward(""),
            Expect::Ok(|s| s.header.design.as_deref() == Some("alu")),
        ),
        (
            "header",
            "DATE",
            backward(""),
            Expect::Ok(|s| s.header.date.as_deref() == Some("Fri Jan 18 10:30:00 PDT 2002")),
        ),
        (
            "header",
            "VENDOR",
            backward(""),
            Expect::Ok(|s| s.header.vendor.as_deref() == Some("SAIF'R'US Corp.")),
        ),
        (
            "header",
            "PROGRAM_NAME",
            backward(""),
            Expect::Ok(|s| s.header.program_name.as_deref() == Some("saifgenerator")),
        ),
        (
            "header",
            "PROGRAM_VERSION",
            backward(""),
            Expect::Ok(|s| s.header.program_version.as_deref() == Some("1.0")),
        ),
        (
            "header",
            "DIVIDER",
            backward(""),
            Expect::Ok(|s| s.header.divider == '/'),
        ),
        (
            "header",
            "TIMESCALE",
            backward(""),
            Expect::Ok(|s| {
                s.header.timescale
                    == Some(Timescale {
                        factor: 1,
                        unit: TimeUnit::Ns,
                    })
            }),
        ),
        (
            "header",
            "DURATION",
            backward(""),
            Expect::Ok(|s| s.header.duration == Some(5000.0)),
        ),
        (
            "forward header",
            "TIMESCALE",
            rtl("").replace("(DIVIDER /)", "(TIMESCALE 1 ns)"),
            Expect::Err("SAF0109"),
        ),
        (
            "forward header",
            "DURATION",
            library("").replace("(DIVIDER /)", "(DURATION 4)"),
            Expect::Err("SAF0109"),
        ),
        (
            "TIMESCALE",
            "s",
            backward("").replace("1 ns", "1 s"),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::S)),
        ),
        (
            "TIMESCALE",
            "ms",
            backward("").replace("1 ns", "1 ms"),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::Ms)),
        ),
        (
            "TIMESCALE",
            "us",
            backward("").replace("1 ns", "1 us"),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::Us)),
        ),
        (
            "TIMESCALE",
            "ns",
            backward(""),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::Ns)),
        ),
        (
            "TIMESCALE",
            "ps",
            backward("").replace("1 ns", "1 ps"),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::Ps)),
        ),
        (
            "TIMESCALE",
            "fs",
            backward("").replace("1 ns", "1 fs"),
            Expect::Ok(|s| s.header.timescale.is_some_and(|t| t.unit == TimeUnit::Fs)),
        ),
        (
            "TIMESCALE",
            "factor and unit in one word",
            backward("").replace("1 ns", "10ps"),
            Expect::Note("SAF0122", |s| {
                s.header
                    .timescale
                    .is_some_and(|t| (t.factor, t.unit) == (10, TimeUnit::Ps))
            }),
        ),
        (
            "backward info",
            "INSTANCE",
            backward("(INSTANCE t)"),
            Expect::Ok(|s| s.stats().instances == 1),
        ),
        (
            "backward info",
            "VIRTUAL_INSTANCE",
            backward("(VIRTUAL_INSTANCE \"s\" v (PORT (q (T0 1))))"),
            Expect::Ok(|s| s.stats().virtual_instances == 1),
        ),
        (
            "backward info",
            "LIBRARY",
            backward("(LIBRARY \"l\")"),
            Expect::Err("SAF0124"),
        ),
        (
            "library info",
            "LIBRARY",
            library("(LIBRARY \"l\")"),
            Expect::Ok(|s| s.stats().libraries == 1),
        ),
        (
            "library info",
            "INSTANCE",
            library("(INSTANCE t)"),
            Expect::Err("SAF0124"),
        ),
        (
            "library info",
            "VIRTUAL_INSTANCE",
            library("(VIRTUAL_INSTANCE \"s\" v)"),
            Expect::Err("SAF0124"),
        ),
        (
            "RTL info",
            "INSTANCE",
            rtl("(INSTANCE t)"),
            Expect::Ok(|s| s.stats().rtl_instances == 1),
        ),
        (
            "RTL info",
            "LIBRARY",
            rtl("(LIBRARY \"l\")"),
            Expect::Note("SAF0132", |s| {
                s.kind == Kind::LibraryForward && s.stats().libraries == 1
            }),
        ),
        (
            "RTL info",
            "VIRTUAL_INSTANCE",
            rtl("(VIRTUAL_INSTANCE \"s\" v)"),
            Expect::Err("SAF0124"),
        ),
        (
            "backward instance",
            "NET",
            backward("(INSTANCE t (NET (n (T0 1))))"),
            Expect::Ok(|s| s.stats().nets == 1),
        ),
        (
            "backward instance",
            "PORT",
            backward("(INSTANCE t (PORT (p (T0 1))))"),
            Expect::Ok(|s| s.stats().ports == 1),
        ),
        (
            "backward instance",
            "LEAKAGE",
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1))))"),
            Expect::Ok(|s| s.stats().leakage_specs == 1),
        ),
        (
            "backward instance",
            "INSTANCE",
            backward("(INSTANCE t (INSTANCE c))"),
            Expect::Ok(|s| top(s).children.len() == 1),
        ),
        (
            "backward instance",
            "VIRTUAL_INSTANCE",
            backward("(INSTANCE t (VIRTUAL_INSTANCE \"s\" v (PORT (q (T0 1)))))"),
            Expect::Ok(|s| top(s).children[0].virtual_type.is_some()),
        ),
        (
            "virtual instance",
            "PORT",
            backward("(VIRTUAL_INSTANCE \"s\" v (PORT (q (T0 1))))"),
            Expect::Ok(|s| top(s).ports.len() == 1),
        ),
        (
            "virtual instance",
            "NET",
            backward("(VIRTUAL_INSTANCE \"s\" v (NET (n (T0 1))))"),
            Expect::Err("SAF0109"),
        ),
        (
            "virtual instance",
            "LEAKAGE",
            backward("(VIRTUAL_INSTANCE \"s\" v (LEAKAGE (COND A (T1 1))))"),
            Expect::Err("SAF0109"),
        ),
        (
            "virtual instance",
            "INSTANCE",
            backward("(VIRTUAL_INSTANCE \"s\" v (INSTANCE c))"),
            Expect::Err("SAF0109"),
        ),
        (
            "virtual instance",
            "VIRTUAL_INSTANCE",
            backward("(VIRTUAL_INSTANCE \"s\" v (VIRTUAL_INSTANCE \"s\" w))"),
            Expect::Err("SAF0109"),
        ),
        (
            "NET",
            "T0",
            backward("(INSTANCE t (NET (n (T0 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[0] == 1 && top(s).nets[0].activity.get(Attr::T0) == Some(5.0)
            }),
        ),
        (
            "NET",
            "T1",
            backward("(INSTANCE t (NET (n (T1 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[1] == 1 && top(s).nets[0].activity.get(Attr::T1) == Some(5.0)
            }),
        ),
        (
            "NET",
            "TX",
            backward("(INSTANCE t (NET (n (TX 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[2] == 1 && top(s).nets[0].activity.get(Attr::Tx) == Some(5.0)
            }),
        ),
        (
            "NET",
            "TZ",
            backward("(INSTANCE t (NET (n (TZ 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[3] == 1 && top(s).nets[0].activity.get(Attr::Tz) == Some(5.0)
            }),
        ),
        (
            "NET",
            "TB",
            backward("(INSTANCE t (NET (n (TB 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[4] == 1 && top(s).nets[0].activity.get(Attr::Tb) == Some(5.0)
            }),
        ),
        (
            "NET",
            "TC",
            backward("(INSTANCE t (NET (n (TC 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[5] == 1 && top(s).nets[0].activity.get(Attr::Tc) == Some(5.0)
            }),
        ),
        (
            "NET",
            "TG",
            backward("(INSTANCE t (NET (n (TG 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[6] == 1 && top(s).nets[0].activity.get(Attr::Tg) == Some(5.0)
            }),
        ),
        (
            "NET",
            "IG",
            backward("(INSTANCE t (NET (n (IG 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[7] == 1 && top(s).nets[0].activity.get(Attr::Ig) == Some(5.0)
            }),
        ),
        (
            "NET",
            "IK",
            backward("(INSTANCE t (NET (n (IK 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[8] == 1 && top(s).nets[0].activity.get(Attr::Ik) == Some(5.0)
            }),
        ),
        (
            "NET",
            "COND",
            backward("(INSTANCE t (NET (n (COND A (TC 1)))))"),
            Expect::Err("SAF0109"),
        ),
        (
            "NET",
            "IOPATH",
            backward("(INSTANCE t (NET (n (IOPATH A (TC 1)))))"),
            Expect::Err("SAF0109"),
        ),
        (
            "PORT",
            "T0",
            backward("(INSTANCE t (PORT (p (T0 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[0] == 1 && top(s).ports[0].activity.get(Attr::T0) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "T1",
            backward("(INSTANCE t (PORT (p (T1 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[1] == 1 && top(s).ports[0].activity.get(Attr::T1) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "TX",
            backward("(INSTANCE t (PORT (p (TX 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[2] == 1 && top(s).ports[0].activity.get(Attr::Tx) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "TZ",
            backward("(INSTANCE t (PORT (p (TZ 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[3] == 1 && top(s).ports[0].activity.get(Attr::Tz) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "TB",
            backward("(INSTANCE t (PORT (p (TB 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[4] == 1 && top(s).ports[0].activity.get(Attr::Tb) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "TC",
            backward("(INSTANCE t (PORT (p (TC 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[5] == 1 && top(s).ports[0].activity.get(Attr::Tc) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "TG",
            backward("(INSTANCE t (PORT (p (TG 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[6] == 1 && top(s).ports[0].activity.get(Attr::Tg) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "IG",
            backward("(INSTANCE t (PORT (p (IG 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[7] == 1 && top(s).ports[0].activity.get(Attr::Ig) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "IK",
            backward("(INSTANCE t (PORT (p (IK 5))))"),
            Expect::Ok(|s| {
                s.stats().attrs[8] == 1 && top(s).ports[0].activity.get(Attr::Ik) == Some(5.0)
            }),
        ),
        (
            "PORT",
            "COND",
            backward("(INSTANCE t (PORT (p (COND A (TC 1)))))"),
            Expect::Ok(|s| s.stats().cond_toggle_groups == 1),
        ),
        (
            "PORT",
            "IOPATH",
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 1)))))"),
            Expect::Ok(|s| s.stats().path_groups == 1),
        ),
        (
            "COND",
            "COND_DEFAULT",
            backward("(INSTANCE t (PORT (p (COND A (TC 1) COND_DEFAULT (TC 2)))))"),
            Expect::Ok(|s| top(s).ports[0].cond[0].defaults.len() == 1),
        ),
        (
            "COND",
            "RISE",
            backward("(INSTANCE t (PORT (p (COND A (RISE) (TC 1)))))"),
            Expect::Ok(|s| top(s).ports[0].cond[0].items[0].edge == Some(Edge::Rise)),
        ),
        (
            "COND",
            "FALL",
            backward("(INSTANCE t (PORT (p (COND A (FALL) (TC 1)))))"),
            Expect::Ok(|s| top(s).ports[0].cond[0].items[0].edge == Some(Edge::Fall)),
        ),
        (
            "COND",
            "IOPATH",
            backward("(INSTANCE t (PORT (p (COND A (IOPATH B (TC 1))))))"),
            Expect::Ok(|s| top(s).ports[0].cond[0].has_paths()),
        ),
        (
            "COND",
            "IOPATH pins in their own parentheses",
            backward(
                "(INSTANCE t (PORT (p (COND A (RISE) (IOPATH B) (TC 2) COND_DEFAULT (TC 0)))))",
            ),
            Expect::Note("SAF0123", |s| {
                matches!(
                    &top(s).ports[0].cond[0].items[0].body,
                    Body::Path(p) if p.items.len() == 1
                        && p.items[0].ports == ["B".into()]
                        && p.items[0].toggle
                            == Toggle {
                                attr: Attr::Tc,
                                value: 2.0,
                            }
                )
            }),
        ),
        (
            "COND",
            "TC",
            backward("(INSTANCE t (PORT (p (COND A (TC 3)))))"),
            Expect::Ok(|s| {
                top(s).ports[0].cond[0].items[0].body
                    == Body::Simple(Toggle {
                        attr: Attr::Tc,
                        value: 3.0,
                    })
            }),
        ),
        (
            "COND",
            "TG",
            backward("(INSTANCE t (PORT (p (COND A (TG 3)))))"),
            Expect::Ok(|s| {
                top(s).ports[0].cond[0].items[0].body
                    == Body::Simple(Toggle {
                        attr: Attr::Tg,
                        value: 3.0,
                    })
            }),
        ),
        (
            "COND",
            "IG",
            backward("(INSTANCE t (PORT (p (COND A (IG 3)))))"),
            Expect::Ok(|s| {
                top(s).ports[0].cond[0].items[0].body
                    == Body::Simple(Toggle {
                        attr: Attr::Ig,
                        value: 3.0,
                    })
            }),
        ),
        (
            "COND",
            "IK",
            backward("(INSTANCE t (PORT (p (COND A (IK 3)))))"),
            Expect::Ok(|s| {
                top(s).ports[0].cond[0].items[0].body
                    == Body::Simple(Toggle {
                        attr: Attr::Ik,
                        value: 3.0,
                    })
            }),
        ),
        (
            "IOPATH",
            "IOPATH_DEFAULT",
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 1) IOPATH_DEFAULT (TC 2)))))"),
            Expect::Ok(|s| top(s).ports[0].paths[0].default.is_some()),
        ),
        (
            "IOPATH",
            "TC",
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 3)))))"),
            Expect::Ok(|s| top(s).ports[0].paths[0].items[0].toggle.attr == Attr::Tc),
        ),
        (
            "IOPATH",
            "TG",
            backward("(INSTANCE t (PORT (p (IOPATH A (TG 3)))))"),
            Expect::Ok(|s| top(s).ports[0].paths[0].items[0].toggle.attr == Attr::Tg),
        ),
        (
            "IOPATH",
            "IG",
            backward("(INSTANCE t (PORT (p (IOPATH A (IG 3)))))"),
            Expect::Ok(|s| top(s).ports[0].paths[0].items[0].toggle.attr == Attr::Ig),
        ),
        (
            "IOPATH",
            "IK",
            backward("(INSTANCE t (PORT (p (IOPATH A (IK 3)))))"),
            Expect::Ok(|s| top(s).ports[0].paths[0].items[0].toggle.attr == Attr::Ik),
        ),
        (
            "cond_expr",
            "!",
            backward("(INSTANCE t (LEAKAGE (COND !A (T1 1))))"),
            Expect::Ok(|s| matches!(top(s).leakage[0].items[0].cond, Expr::Not(_))),
        ),
        (
            "cond_expr",
            "*",
            backward("(INSTANCE t (LEAKAGE (COND A * B (T1 1))))"),
            Expect::Ok(|s| matches!(top(s).leakage[0].items[0].cond, Expr::And(..))),
        ),
        (
            "cond_expr",
            "^",
            backward("(INSTANCE t (LEAKAGE (COND A ^ B (T1 1))))"),
            Expect::Ok(|s| matches!(top(s).leakage[0].items[0].cond, Expr::Xor(..))),
        ),
        (
            "cond_expr",
            "|",
            backward("(INSTANCE t (LEAKAGE (COND A | B (T1 1))))"),
            Expect::Ok(|s| matches!(top(s).leakage[0].items[0].cond, Expr::Or(..))),
        ),
        (
            "cond_expr",
            "parentheses",
            backward("(INSTANCE t (LEAKAGE (COND (A | B) * C (T1 1))))"),
            Expect::Ok(|s| matches!(top(s).leakage[0].items[0].cond, Expr::And(..))),
        ),
        (
            "cond_expr",
            "port name",
            backward("(INSTANCE t (LEAKAGE (COND a\\.b (T1 1))))"),
            Expect::Ok(|s| top(s).leakage[0].items[0].cond == Expr::Port("a\\.b".into())),
        ),
        (
            "LEAKAGE",
            "COND",
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1) (T0 2))))"),
            Expect::Ok(|s| top(s).leakage[0].items.len() == 1),
        ),
        (
            "LEAKAGE",
            "COND_DEFAULT",
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1) COND_DEFAULT (T0 2))))"),
            Expect::Ok(|s| top(s).leakage[0].default == Some((None, Some(2.0)))),
        ),
        (
            "LEAKAGE",
            "T1",
            backward("(INSTANCE t (LEAKAGE (COND A (T1 7))))"),
            Expect::Ok(|s| top(s).leakage[0].items[0].t1 == Some(7.0)),
        ),
        (
            "LEAKAGE",
            "T0",
            backward("(INSTANCE t (LEAKAGE (COND A (T0 7))))"),
            Expect::Ok(|s| top(s).leakage[0].items[0].t0 == Some(7.0)),
        ),
        (
            "LIBRARY",
            "MODULE",
            library("(LIBRARY \"l\" (MODULE M))"),
            Expect::Ok(|s| s.stats().modules == 1),
        ),
        (
            "MODULE",
            "PORT",
            library("(LIBRARY \"l\" (MODULE M (PORT A (IOPATH B))))"),
            Expect::Ok(|s| lib_module(s).ports.len() == 1),
        ),
        (
            "MODULE",
            "LEAKAGE",
            library("(LIBRARY \"l\" (MODULE M (LEAKAGE (COND A COND_DEFAULT))))"),
            Expect::Ok(|s| lib_module(s).leakage.len() == 1),
        ),
        (
            "PORT declaration",
            "single port name form",
            library("(LIBRARY \"l\" (MODULE M (PORT A (IOPATH B))))"),
            Expect::Ok(|s| &*lib_module(s).ports[0].name == "A"),
        ),
        (
            "PORT declaration",
            "list of ports form",
            library("(LIBRARY \"l\" (MODULE M (PORT (A (IOPATH B)) (B (IOPATH A)))))"),
            Expect::Note("SAF0130", |s| lib_module(s).ports.len() == 2),
        ),
        (
            "PORT declaration",
            "COND",
            library("(LIBRARY \"l\" (MODULE M (PORT A (COND B RISE_FALL))))"),
            Expect::Ok(|s| matches!(lib_module(s).ports[0].directives[0], PortDirective::Cond(_))),
        ),
        (
            "PORT declaration",
            "IOPATH",
            library("(LIBRARY \"l\" (MODULE M (PORT A (IOPATH B))))"),
            Expect::Ok(|s| matches!(lib_module(s).ports[0].directives[0], PortDirective::Path(_))),
        ),
        (
            "COND directive",
            "COND_DEFAULT",
            library("(LIBRARY \"l\" (MODULE M (PORT A (COND B COND_DEFAULT))))"),
            Expect::Ok(|s| cond_directive(s).default.is_some()),
        ),
        (
            "COND directive",
            "RISE_FALL",
            library("(LIBRARY \"l\" (MODULE M (PORT A (COND B RISE_FALL))))"),
            Expect::Ok(|s| cond_directive(s).items[0].rise_fall),
        ),
        (
            "COND directive",
            "IOPATH",
            library("(LIBRARY \"l\" (MODULE M (PORT A (COND B (IOPATH C IOPATH D)))))"),
            Expect::Ok(|s| {
                cond_directive(s).items[0]
                    .paths
                    .as_ref()
                    .is_some_and(|p| p.items.len() == 2)
            }),
        ),
        (
            "IOPATH directive",
            "IOPATH_DEFAULT",
            library("(LIBRARY \"l\" (MODULE M (PORT A (IOPATH B IOPATH_DEFAULT))))"),
            Expect::Ok(
                |s| matches!(&lib_module(s).ports[0].directives[0], PortDirective::Path(p) if p.default),
            ),
        ),
        (
            "LEAKAGE declaration",
            "COND",
            library("(LIBRARY \"l\" (MODULE M (LEAKAGE (COND A COND B))))"),
            Expect::Ok(|s| lib_module(s).leakage[0].conds.len() == 2),
        ),
        (
            "LEAKAGE declaration",
            "COND_DEFAULT",
            library("(LIBRARY \"l\" (MODULE M (LEAKAGE (COND A COND_DEFAULT))))"),
            Expect::Ok(|s| lib_module(s).leakage[0].default),
        ),
        (
            "RTL instance",
            "PORT",
            rtl("(INSTANCE t (PORT (a b)))"),
            Expect::Ok(|s| s.stats().port_mappings == 1),
        ),
        (
            "RTL instance",
            "NET",
            rtl("(INSTANCE t (NET (a b)))"),
            Expect::Ok(|s| s.stats().net_mappings == 1),
        ),
        (
            "RTL instance",
            "INSTANCE",
            rtl("(INSTANCE t (INSTANCE c))"),
            Expect::Ok(|s| s.stats().rtl_instances == 2),
        ),
        (
            "RTL instance",
            "PORT or NET after an instance",
            rtl("(INSTANCE a (INSTANCE b) (PORT (x y)) (NET (p q)))"),
            Expect::Note("SAF0127", |s| {
                let Content::Rtl(v) = &s.content else {
                    panic!("not an RTL file")
                };
                v[0].children.len() == 1 && v[0].ports.len() == 1 && v[0].nets.len() == 1
            }),
        ),
        (
            "lexical",
            "line comment",
            backward("// note (INSTANCE x\n(INSTANCE t)"),
            Expect::Ok(|s| s.stats().instances == 1),
        ),
        (
            "lexical",
            "block comment",
            backward("/* (INSTANCE x\n) */ (INSTANCE t)"),
            Expect::Ok(|s| s.stats().instances == 1),
        ),
        (
            "lexical",
            "number",
            backward("(INSTANCE t (NET (n (T0 .5e1))))"),
            Expect::Ok(|s| top(s).nets[0].activity.t0() == Some(5.0)),
        ),
        (
            "lexical",
            "string",
            backward("(INSTANCE \"cell name\" t)"),
            Expect::Ok(|s| top(s).cell.as_deref() == Some("cell name")),
        ),
        (
            "lexical",
            "escaped character",
            backward("(INSTANCE t (NET (a\\-b (T0 1))))"),
            Expect::Ok(|s| &*top(s).nets[0].name == "a\\-b"),
        ),
        (
            "lexical",
            "hierarchical separator",
            backward("(INSTANCE t (NET (n (T0 1))))").replace("(DIVIDER /)", "(DIVIDER .)"),
            Expect::Ok(|s| s.header.divider == '.'),
        ),
        (
            "lexical",
            "bus bit",
            backward("(INSTANCE t (NET (d\\[3\\] (T0 1))))"),
            Expect::Ok(|s| {
                sc_saif::names::bus_bit(&top(s).nets[0].name, '/')
                    .is_some_and(|b| b.index == 3 && b.escaped)
            }),
        ),
        (
            "header",
            "items in another order",
            backward("").replace(
                "(DESIGN \"alu\")\n(DATE \"Fri Jan 18 10:30:00 PDT 2002\")",
                "(DATE \"Fri Jan 18 10:30:00 PDT 2002\")\n(DESIGN \"alu\")",
            ),
            Expect::Note("SAF0126", |s| {
                s.header.design.as_deref() == Some("alu") && s.header.date.is_some()
            }),
        ),
        (
            "backward instance",
            "NET, PORT or LEAKAGE after an instance",
            backward("(INSTANCE t (INSTANCE u) (NET (n (T0 1))))"),
            Expect::Note("SAF0127", |s| {
                top(s).nets.len() == 1 && top(s).children.len() == 1
            }),
        ),
        (
            "backward instance",
            "NET, PORT or LEAKAGE without an entry",
            backward("(INSTANCE t (NET) (PORT) (LEAKAGE))"),
            Expect::Note("SAF0129", |s| {
                let t = top(s);
                t.nets.is_empty() && t.ports.is_empty() && t.leakage.is_empty()
            }),
        ),
        (
            "virtual instance",
            "no PORT or several PORT",
            backward("(VIRTUAL_INSTANCE \"s\" v (PORT (a (T0 1))) (PORT (b (T0 2))))"),
            Expect::Note("SAF0128", |s| top(s).ports.len() == 2),
        ),
        (
            "PORT declaration",
            "PORT without a name",
            library("(LIBRARY \"l\" (MODULE M (PORT)))"),
            Expect::Note("SAF0129", |s| lib_module(s).ports.is_empty()),
        ),
        (
            "lexical",
            "name that is no identifier",
            backward("(INSTANCE t (NET (1a.b-c (T0 1))))"),
            Expect::Note("SAF0131", |s| &*top(s).nets[0].name == "1a.b-c"),
        ),
    ]
}

#[test]
fn every_row_of_the_table_has_a_case_and_the_case_shows_its_class() {
    let cases = cases();
    let in_cases: BTreeSet<(&str, &str)> = cases.iter().map(|c| (c.0, c.1)).collect();
    assert_eq!(in_cases.len(), cases.len(), "a case twice");
    let in_table: BTreeSet<(&str, &str)> = CONSTRUCTS.iter().map(|c| (c.context, c.name)).collect();
    assert_eq!(in_cases, in_table, "the cases and the rows differ");
    for (ctx, name, text, expect) in &cases {
        let row = CONSTRUCTS
            .iter()
            .find(|c| c.context == *ctx && c.name == *name)
            .unwrap();
        match (expect, row.support) {
            (Expect::Ok(check), Support::Supported) => {
                let (s, _) = ok(text);
                assert!(
                    check(&s),
                    "{ctx}: {name}: the model lacks its effect\n{text}"
                );
            }
            (Expect::Note(code, check), Support::Supported) => {
                let (s, notes) = ok(text);
                assert!(
                    notes.iter().any(|n| n.code().as_str() == *code),
                    "{ctx}: {name}: no note {code}: {notes:#?}"
                );
                assert!(
                    check(&s),
                    "{ctx}: {name}: the model lacks its effect\n{text}"
                );
            }
            (Expect::Err(code), Support::Error) => {
                let d = errs(text);
                assert!(
                    d.iter()
                        .any(|d| d.code().as_str() == *code && d.message.contains(name)),
                    "{ctx}: {name}: {d:#?}"
                );
            }
            _ => panic!("{ctx}: {name}: the case and the class of the row disagree"),
        }
    }
}

#[test]
fn the_table_has_no_ignored_class_and_every_keyword_of_table_i1_has_a_row() {
    assert!(
        CONSTRUCTS
            .iter()
            .all(|c| c.support != Support::Ignored && c.support != Support::Warned)
    );
    let table_i1 = [
        "COND",
        "COND_DEFAULT",
        "DATE",
        "DESIGN",
        "DIRECTION",
        "DIVIDER",
        "DURATION",
        "FALL",
        "IG",
        "IK",
        "INSTANCE",
        "IOPATH",
        "IOPATH_DEFAULT",
        "LEAKAGE",
        "LIBRARY",
        "MODULE",
        "NET",
        "PORT",
        "PROGRAM_NAME",
        "PROGRAM_VERSION",
        "RISE",
        "RISE_FALL",
        "SAIFILE",
        "SAIFVERSION",
        "T0",
        "T1",
        "TB",
        "TC",
        "TG",
        "TIMESCALE",
        "TX",
        "TZ",
        "VENDOR",
        "VIRTUAL_INSTANCE",
        "fs",
        "ms",
        "ns",
        "ps",
        "s",
        "us",
    ];
    for k in table_i1 {
        assert!(CONSTRUCTS.iter().any(|c| c.name == k), "no row for {k}");
    }
    assert_eq!(table_i1.len(), 40, "Table I.1 has 40 keywords");
}
