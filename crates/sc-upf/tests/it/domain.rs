//! The domain commands and the logic commands (Task 4): element lists, `-update`, precedence
//! (5.7.2, 5.7.9), atomic domains (6.20), composite domains (6.16), logic ports and nets.

use craft_core::hier_name::{Form, HierPath};
use sc_upf::CommandKind;
use sc_upf::model::{Direction, Domain, DomainCmd, PortRef, domains};

use crate::{View, codes, run_in};

fn p(text: &str) -> HierPath {
    HierPath::parse(Form::Flat, text).unwrap()
}

fn design() -> View {
    View::new(
        "top",
        &[("u1", "mod_a"), ("u1/sub", "mod_b"), ("u2", "mod_a")],
        &[("", "ff0"), ("u1", "ff1"), ("u1/sub", "ff2")],
    )
    .port("", "clk", Some(Direction::In))
    .port("u1", "d", Some(Direction::In))
    .net("", "w")
}

fn read(text: &str) -> crate::Run {
    run_in(text, &[], design())
}

/// The message of the one error the read fails with, after checking its code.
fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d
        .iter()
        .find(|d| d.severity() == craft_api::diag::Severity::Error)
        .unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

fn cmds(run: &crate::Run) -> Vec<DomainCmd> {
    run.ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::CreateDomain(d) => Some(d.clone()),
            _ => None,
        })
        .collect()
}

fn collapsed(text: &str) -> Vec<Domain> {
    domains(&read(text).ok().0.clone())
}

#[test]
fn an_empty_element_list_is_not_an_absent_one() {
    let run = read("create_power_domain A -elements {}\n");
    let c = cmds(&run);
    assert_eq!(c[0].elements, Some(vec![]));
    assert_eq!(codes(run.ok().1), [] as [&str; 0]);
    // 6.20: `-elements` shall be used at least once; the absent list is an error, which the
    // empty list is not.
    let m = fails(
        "create_power_domain A -elements {}\ncreate_power_domain B\n",
        "UPF0074",
    );
    assert!(m.contains("`/B`") && m.contains("6.20"), "{m}");
    // A later update that gives the list makes the domain whole.
    let d = collapsed("create_power_domain B\ncreate_power_domain B -update -elements {u1}\n");
    assert_eq!(d[0].elements, Some(vec![p("u1")]));
    // An update with `-elements {}` makes the list present and empty.
    let d = collapsed("create_power_domain B\ncreate_power_domain B -update -elements {}\n");
    assert_eq!(d[0].elements, Some(vec![]));
    // The same for the exclude list.
    let d = collapsed("create_power_domain A -elements {.} -exclude_elements {}\n");
    assert_eq!(d[0].exclude, Some(vec![]));
    assert_eq!(d[0].elements, Some(vec![HierPath::root()]));
}

#[test]
fn a_rooted_name_in_a_scoped_load_is_relative_to_its_instance() {
    let files = [(
        "/upf/u.upf",
        "create_power_domain PD -elements {/sub /ff1 .}\n",
    )];
    let run = run_in("load_upf u.upf -scope u1\n", &files, design());
    let c = cmds(&run);
    assert_eq!(c[0].name, p("u1/PD"));
    assert_eq!(c[0].elements, Some(vec![p("u1/sub"), p("u1/ff1"), p("u1")]));
    // `/u1` inside the loaded file is `u1/u1`, which the design does not have.
    let files = [("/upf/u.upf", "create_power_domain PD -elements {/u1}\n")];
    let run = run_in("load_upf u.upf -scope u1\n", &files, design());
    let d = run.errs();
    assert_eq!(codes(d), ["UPF0044"]);
    assert!(
        d[0].message.contains("`/u1`") && d[0].message.contains("`/u1/u1`"),
        "{}",
        d[0].message
    );
    // The same name outside the scoped load is the instance u1.
    let c = cmds(&read("create_power_domain PD -elements {/u1}\n"));
    assert_eq!(c[0].elements, Some(vec![p("u1")]));
}

#[test]
fn elements_are_checked_and_kept_as_roots() {
    let c = cmds(&read(
        "set_scope u1\ncreate_power_domain PD -elements {sub ff1} -exclude_elements {sub/ff2} -atomic\n",
    ));
    assert_eq!(c[0].name, p("u1/PD"));
    assert_eq!(c[0].elements, Some(vec![p("u1/sub"), p("u1/ff1")]));
    assert_eq!(c[0].exclude, Some(vec![p("u1/sub/ff2")]));
    assert!(c[0].atomic && !c[0].update);
    let m = fails("create_power_domain PD -elements {u1 nosuch}\n", "UPF0044");
    assert!(
        m.contains("`nosuch`") && m.contains("not an instance of the design"),
        "{m}"
    );
    let m = fails("create_power_domain PD -elements {u1/ff2}\n", "UPF0044");
    assert!(m.contains("`/u1/ff2`"), "{m}");
    let m = fails("create_power_domain PD -elements {a//b}\n", "UPF0020");
    assert!(m.contains("`a//b`"), "{m}");
    let m = fails(
        "create_power_domain PD -exclude_elements {nosuch}\n",
        "UPF0044",
    );
    assert!(m.contains("`nosuch`"), "{m}");
    let m = fails("create_power_domain a/b -elements {}\n", "UPF0027");
    assert!(m.contains("`a/b`"), "{m}");
}

#[test]
fn update_follows_5_10_and_lists_add_up() {
    let d = collapsed(
        "create_power_domain PD -elements {u1} -available_supplies {} -boundary_supplies {}\n\
         create_power_domain PD -update -elements {u2 u1} -exclude_elements {u1/sub} -atomic\n",
    );
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].elements, Some(vec![p("u1"), p("u2")]));
    assert_eq!(d[0].exclude, Some(vec![p("u1/sub")]));
    assert_eq!(d[0].available, Some(vec![]));
    assert!(d[0].atomic);
    let m = fails("create_power_domain PD -update -elements {u1}\n", "UPF0029");
    assert!(m.contains("`/PD`"), "{m}");
    let m = fails(
        "create_power_domain PD -elements {}\ncreate_power_domain PD -elements {u1}\n",
        "UPF0030",
    );
    assert!(m.contains("needs `-update`"), "{m}");
    let m = fails(
        "create_power_domain PD -elements {}\ncreate_power_domain PD -update -available_supplies {}\n",
        "UPF0049",
    );
    assert!(
        m.contains("`-available_supplies`") && m.contains("`/PD`"),
        "{m}"
    );
    let m = fails("create_power_domain PD -boundary_supplies {}\n", "UPF0049");
    assert!(m.contains("`-boundary_supplies`"), "{m}");
    let m = fails(
        "create_power_domain PD -elements {} -available_supplies {}\ncreate_power_domain PD -update -boundary_supplies {}\n",
        "UPF0049",
    );
    assert!(m.contains("-boundary_supplies"), "{m}");
}

#[test]
fn elements_and_subdomains_exclude_each_other() {
    let m = fails(
        "create_power_domain A -elements {}\ncreate_power_domain C -elements {u1} -subdomains {A}\n",
        "UPF0034",
    );
    assert!(m.contains("`-elements` and `-subdomains`"), "{m}");
    // Across commands: a composite domain takes no elements, a power domain no subdomains.
    let m = fails(
        "create_power_domain A -elements {}\ncreate_composite_domain C -subdomains {A}\ncreate_power_domain C -update -elements {u1}\n",
        "UPF0034",
    );
    assert!(m.contains("composite"), "{m}");
    let m = fails(
        "create_power_domain A -elements {}\ncreate_power_domain B -elements {}\ncreate_power_domain A -update -subdomains {B}\n",
        "UPF0034",
    );
    assert!(m.contains("takes no `-subdomains`"), "{m}");
}

#[test]
fn composite_domains_hold_domains_made_earlier() {
    let c = cmds(&read(
        "create_power_domain A -elements {u1}\nset_scope u1\ncreate_power_domain B -elements {sub}\nset_scope /\n\
         create_composite_domain C -subdomains {A u1/B} -supply {primary}\n\
         create_power_domain D -subdomains {C}\n",
    ));
    assert!(c[2].composite && !c[3].composite);
    assert_eq!(c[2].subdomains, Some(vec![p("A"), p("u1/B")]));
    assert_eq!(c[2].supplies[0].handle, "primary");
    let d = collapsed(
        "create_power_domain A -elements {u1}\ncreate_composite_domain C -subdomains {A}\ncreate_power_domain D -subdomains {C}\n",
    );
    assert!(!d[0].composite && d[1].composite && d[2].composite);
    // A composite domain is no domain without elements.
    let r = read("create_power_domain A -elements {}\ncreate_composite_domain C -subdomains {A}\n");
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
    let m = fails("create_composite_domain C -subdomains {A}\n", "UPF0044");
    assert!(m.contains("`/A`"), "{m}");
    let m = fails(
        "create_power_domain A -elements {}\ncreate_composite_domain C -subdomains {A} -supply {extra}\n",
        "UPF0033",
    );
    assert!(m.contains("primary") && m.contains("`extra`"), "{m}");
}

#[test]
fn supply_options_are_read() {
    let c = cmds(&read(
        "create_supply_net n\ncreate_supply_set S -function {power n}\n\
         create_power_domain PD -elements {.} -supply {primary S} -supply {extra} -define_func_type {power {primary_power backup_power}}\n",
    ));
    assert_eq!(c[0].supplies.len(), 2);
    assert_eq!(c[0].supplies[0].handle, "primary");
    assert_eq!(c[0].supplies[0].set.as_ref().unwrap().path, p("S"));
    assert_eq!(c[0].supplies[1].set, None);
    assert_eq!(
        c[0].func_types[0].pg_types,
        ["primary_power", "backup_power"]
    );
    let m = fails(
        "create_power_domain PD -elements {.} -supply {primary S}\n",
        "UPF0032",
    );
    assert!(m.contains("`/S`") || m.contains('S'), "{m}");
    let m = fails(
        "create_power_domain PD -elements {.} -define_func_type {bogus x}\n",
        "UPF0033",
    );
    assert!(m.contains("bogus"), "{m}");
}

#[test]
fn a_model_element_is_refused() {
    for opt in ["-model", "-models", "-lib"] {
        let m = fails(&format!("create_power_domain PD {opt} mod_a\n"), "UPF0045");
        assert!(
            m.contains("`create_power_domain`") && m.contains(&format!("`{opt}`")),
            "{m}"
        );
    }
    let m = fails("create_power_domain PD -elements {.} -model m\n", "UPF0045");
    assert!(m.contains("-elements"), "{m}");
    // The other commands that take no model option refuse it the same way, naming themselves.
    let m = fails("find_objects . -pattern a -models m\n", "UPF0045");
    assert!(m.contains("`find_objects`"), "{m}");
}

#[test]
fn two_domains_for_one_instance_have_no_unique_answer() {
    let m = fails(
        "create_power_domain A -elements {u1}\ncreate_power_domain B -elements {u2 u1}\n",
        "UPF0046",
    );
    assert!(
        m.contains("`/u1`") && m.contains("`/A`") && m.contains("`/B`") && m.contains("5.7.9"),
        "{m}"
    );
    // The error is at the line of the later domain.
    assert!(m.starts_with("line 2 "), "{m}");
    // 5.7.9: `-exclude_elements` is ignored for precedence, so an exclude of the instance in
    // one domain, or in an update, does not remove the conflict. The same two domains differ
    // only in the exclude (a plain pair of domains over different roots has none).
    for text in [
        "create_power_domain A -elements {u1}\ncreate_power_domain B -elements {u2 u1} -exclude_elements {u1}\n",
        "create_power_domain A -elements {u1}\ncreate_power_domain B -elements {u2 u1}\ncreate_power_domain B -update -exclude_elements {u1}\n",
        "create_power_domain A -elements {u1} -exclude_elements {u1}\ncreate_power_domain B -elements {u1}\n",
    ] {
        let m = fails(text, "UPF0046");
        assert!(m.contains("`/u1`") && m.contains("5.7.9"), "{m}");
    }
    let r = read("create_power_domain A -elements {u1}\ncreate_power_domain B -elements {u2}\n");
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
    // An instance below another domain's root is the explicit one, with no conflict (5.7.2).
    let r = read(
        "create_power_domain A -elements {.}\ncreate_power_domain B -elements {u1}\ncreate_power_domain C -elements {u1/sub}\n",
    );
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
    // The same domain naming an instance twice is no conflict.
    let r = read(
        "create_power_domain A -elements {u1 u1}\ncreate_power_domain A -update -elements {u1}\n",
    );
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
    // Composite domains have no extent.
    let r =
        read("create_power_domain A -elements {u1}\ncreate_composite_domain C -subdomains {A}\n");
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
}

#[test]
fn an_atomic_domain_keeps_its_extent() {
    let m = fails(
        "create_power_domain A -elements {u1} -atomic\ncreate_power_domain B -elements {u1/sub}\n",
        "UPF0047",
    );
    assert!(
        m.contains("`/u1/sub`") && m.contains("`/B`") && m.contains("atomic domain `/A`"),
        "{m}"
    );
    // The same instance in an atomic and a plain domain is the atomic one (5.7.2).
    read("create_power_domain B -elements {u1}\ncreate_power_domain A -elements {u1} -atomic\n")
        .ok();
    // Two atomic domains over one instance are reported once.
    let run = read(
        "create_power_domain A -elements {u1} -atomic\ncreate_power_domain B -elements {u1} -atomic\n",
    );
    assert_eq!(codes(run.errs()), ["UPF0047"]);
    // The atomic domain excludes the subtree it gives up.
    let r = read(
        "create_power_domain A -elements {u1} -exclude_elements {u1/sub} -atomic\ncreate_power_domain B -elements {u1/sub}\n",
    );
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
    // An instance outside the atomic subtree is fine.
    let r = read(
        "create_power_domain A -elements {u1} -atomic\ncreate_power_domain B -elements {u2}\n",
    );
    assert_eq!(codes(r.ok().1), [] as [&str; 0]);
}

#[test]
fn domain_handles_and_the_primary_set_follow_the_domains() {
    // A supply command that names a domain needs the domain.
    let m = fails("create_supply_net n -domain NOPE\n", "UPF0044");
    assert!(
        m.contains("`/NOPE`") && m.contains("create_supply_net"),
        "{m}"
    );
    let m = fails("create_supply_port p -domain NOPE\n", "UPF0044");
    assert!(m.contains("create_supply_port"), "{m}");
    let m = fails(
        "create_supply_net n\nconnect_supply_net n -domain NOPE\n",
        "UPF0044",
    );
    assert!(m.contains("connect_supply_net"), "{m}");
    let m = fails(
        "create_supply_net n\nset_domain_supply_net NOPE -primary_power_net n -primary_ground_net n\n",
        "UPF0044",
    );
    assert!(m.contains("set_domain_supply_net"), "{m}");
    // A handle of a domain is `primary` or one `-supply` defined.
    let r = read(
        "create_supply_set S\ncreate_power_domain PD -elements {} -supply {mine}\nassociate_supply_set S -handle PD.mine\nassociate_supply_set S -handle PD.primary\n",
    );
    r.ok();
    let m = fails(
        "create_supply_set S\ncreate_power_domain PD -elements {}\nassociate_supply_set S -handle PD.other\n",
        "UPF0032",
    );
    assert!(m.contains("`/PD.other`") && m.contains("`-supply`"), "{m}");
    // 6.43: the primary set that has a function already.
    let m = fails(
        "create_supply_net a\ncreate_supply_net b\ncreate_supply_set S -function {power a} -function {ground b}\n\
         create_power_domain PD -elements {} -supply {primary S}\nset_domain_supply_net PD -primary_power_net a -primary_ground_net b\n",
        "UPF0041",
    );
    assert!(m.contains("`/PD`") && m.contains("6.43"), "{m}");
    let m = fails(
        "create_supply_net a\ncreate_supply_net b\ncreate_power_domain PD -elements {}\nset_domain_supply_net PD -primary_power_net a -primary_ground_net b\n\
         create_supply_set S -function {power a}\nassociate_supply_set S -handle PD.primary\n",
        "UPF0041",
    );
    assert!(m.contains("`/PD.primary`"), "{m}");
    // A set without power or ground, and a set association before the nets, are fine.
    let r = read(
        "create_supply_net a\ncreate_supply_set S -function {nwell a}\ncreate_power_domain PD -elements {} -supply {primary S}\ncreate_supply_net b\nset_domain_supply_net PD -primary_power_net a -primary_ground_net b\n",
    );
    r.ok();
}

#[test]
fn a_port_made_with_a_domain_is_in_the_scope_of_the_domain() {
    let run = read(
        "set_scope u1\ncreate_power_domain PD -elements {.}\nset_scope /\n\
         create_supply_port P -domain u1/PD -direction out\n\
         set r [find_objects u1 -pattern P -object_type supply_port]\n\
         if {$r ne {u1/P}} { error \"got: $r\" }\n\
         set r [find_objects . -pattern P -object_type supply_port]\n\
         if {$r ne {}} { error \"got: $r\" }\n",
    );
    run.ok();
}

#[test]
fn logic_ports_and_nets_are_made_in_the_current_scope() {
    let run = read(
        "create_logic_port p1\ncreate_logic_port p2 -direction out\ncreate_logic_net n1\ncreate_logic_net n1\ncreate_logic_net w\n\
         set_scope u1\ncreate_logic_port d -direction in\n",
    );
    let (m, _) = run.ok();
    let k: Vec<&CommandKind> = m.commands.iter().map(|c| &c.kind).collect();
    let CommandKind::CreateLogicPort(a) = k[0] else {
        panic!()
    };
    assert_eq!((a.name.as_str(), a.direction), ("p1", None));
    let CommandKind::CreateLogicPort(b) = k[1] else {
        panic!()
    };
    assert_eq!(b.direction, Some(Direction::Out));
    assert!(matches!(k[2], CommandKind::CreateLogicNet { name } if name == "n1"));
    assert_eq!(m.commands[6].scope, p("u1"));
    let m = fails(
        "create_logic_port p -direction out\ncreate_logic_port p\n",
        "UPF0054",
    );
    assert!(
        m.contains("`p`") && m.contains("`out`") && m.contains("`in`"),
        "{m}"
    );
    // A port of the design with another direction.
    let m = fails("create_logic_port clk -direction out\n", "UPF0054");
    assert!(m.contains("`clk`"), "{m}");
    read("create_logic_port clk\n").ok();
    let m = fails("create_logic_port p -direction up\n", "UPF0033");
    assert!(m.contains("`up`"), "{m}");
    let m = fails("create_logic_net a/b\n", "UPF0027");
    assert!(m.contains("`a/b`"), "{m}");
}

#[test]
fn connect_logic_net_follows_6_13() {
    let run = read(
        "create_logic_net n\ncreate_logic_port p -direction out\nconnect_logic_net n -ports {p clk u1/d u1/ff1/A u1/sub/ff2/Q} -reconnect\n",
    );
    let (m, _) = run.ok();
    let CommandKind::ConnectLogicNet(c) = &m.commands[2].kind else {
        panic!()
    };
    assert_eq!(c.net, p("n"));
    assert!(c.reconnect);
    assert_eq!(
        c.ports[0],
        PortRef {
            instance: HierPath::root(),
            pin: "p".into(),
            of_scope: true
        }
    );
    assert_eq!(c.ports[2].instance, p("u1"));
    assert_eq!(c.ports[2].pin, "d");
    let m = fails("connect_logic_net n -ports {clk}\n", "UPF0044");
    assert!(m.contains("`n`") && m.contains("6.13 a"), "{m}");
    read("connect_logic_net w -ports {clk}\n").ok();
    let m = fails(
        "create_logic_net n\nconnect_logic_net n -ports {nosuch}\n",
        "UPF0044",
    );
    assert!(m.contains("`nosuch`"), "{m}");
    let m = fails(
        "create_logic_net n\nconnect_logic_net n -ports {u1/nosuch}\n",
        "UPF0044",
    );
    assert!(m.contains("`u1/nosuch`"), "{m}");
    let m = fails(
        "create_logic_net n\nconnect_logic_net n -ports {nosuch/d}\n",
        "UPF0044",
    );
    assert!(m.contains("`nosuch/d`"), "{m}");
    let m = fails("create_logic_net n\nconnect_logic_net n\n", "UPF0035");
    assert!(m.contains("`-ports`"), "{m}");
    let m = fails(
        "create_logic_net n\ncreate_logic_net m\nconnect_logic_net n -ports {clk}\nconnect_logic_net m -ports {clk}\n",
        "UPF0055",
    );
    assert!(
        m.contains("`clk`") && m.contains("`/n`") && m.contains("`m`"),
        "{m}"
    );
    // The same net twice is fine; a scope below sees its own scope's name.
    read(
        "create_logic_net n\nconnect_logic_net n -ports {clk}\nconnect_logic_net n -ports {clk}\n",
    )
    .ok();
    let m = fails(
        "create_logic_net n\nset_scope u1\nconnect_logic_net n -ports {../clk}\n",
        "UPF0044",
    );
    assert!(m.contains("`n`") || m.contains("`../clk`"), "{m}");
}

#[test]
fn the_domain_is_what_a_wrong_command_reports_with_its_line() {
    let run = read("upf_version 3.1\ncreate_power_domain PD -elements {nosuch}\n");
    let d = run.errs();
    assert!(
        d[0].message.starts_with("line 2 of /upf/main.upf"),
        "{}",
        d[0].message
    );
}
