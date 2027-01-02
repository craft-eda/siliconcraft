//! `find_objects` (6.31): reads the options and runs the search of `find.rs`. The command is
//! not recorded: it is run and its result used (6.31).

use craft_core::hier_name::HierPath;
use craft_tclcore::{MoltResult, Value};

use crate::cmd::supply::bad_value;
use crate::cmd::{Opt, Spec, parse};
use crate::codes::{UPF0034, UPF0035, UPF0050, UPF0051, UPF0052, UPF0053};
use crate::find::{Leaf, Mode, Query, Types};
use crate::interp::{I, host};
use crate::load::{check_scope, name_error};
use crate::model::Direction;

const FIND_OBJECTS: Spec = Spec {
    name: "find_objects",
    usage: "find_objects scope -pattern search_pattern [-object_type <model | inst | port | supply_port | net | process>] [-direction <in | out | inout>] [-transitive [<TRUE | FALSE>]] [-regexp | -exact] [-ignore_case] [-non_leaf | -leaf_only] [-traverse_macros]",
    positional: (1, 1),
    opts: &[
        Opt::value("-pattern"),
        Opt::value("-object_type"),
        Opt::value("-direction"),
        Opt::optional_bool("-transitive"),
        Opt::flag("-regexp"),
        Opt::flag("-exact"),
        Opt::flag("-ignore_case"),
        Opt::flag("-non_leaf"),
        Opt::flag("-leaf_only"),
        Opt::flag("-traverse_macros"),
    ],
};

/// `find_objects scope -pattern p ...`: the names, relative to the current scope, of the objects
/// that match. The search is over the objects the file made so far and the design (8.3.2 a 4).
pub(super) fn find_objects(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &FIND_OBJECTS)?;
    let h = host(interp);
    let cmd = FIND_OBJECTS.name;
    let scope_text = args.positional[0].as_str().to_owned();
    let Some(pattern) = args.value("-pattern").map(|v| v.as_str().to_owned()) else {
        let msg = format!("`{cmd}` needs `-pattern` (6.31)");
        return Err(h.raise(UPF0035, &msg));
    };
    for (a, b) in [
        ("-regexp", "-exact"),
        ("-non_leaf", "-leaf_only"),
        ("-traverse_macros", "-leaf_only"),
        ("-traverse_macros", "-non_leaf"),
    ] {
        if args.has(a) && args.has(b) {
            let msg = format!("`{cmd}`: `{a}` and `{b}` exclude each other (6.31)");
            return Err(h.raise(UPF0034, &msg));
        }
    }
    let traverse = args.has("-traverse_macros");
    let transitive = args.optional_bool("-transitive");
    if traverse && transitive == Some(false) {
        let msg = format!(
            "`{cmd}`: `-traverse_macros` and `-transitive FALSE` exclude each other (6.31)"
        );
        return Err(h.raise(UPF0034, &msg));
    }
    let transitive = traverse || transitive == Some(true);
    let types = match args.value("-object_type").map(Value::as_str) {
        None => Types::DEFAULT,
        Some("model") => Types(Types::MODEL),
        Some("inst" | "instance") => Types(Types::INST),
        Some("port") => Types(Types::PORT),
        Some("supply_port") => Types(Types::SUPPLY),
        Some("net") => Types(Types::NET),
        Some("process") => Types(Types::PROCESS),
        Some(other) => {
            let msg = format!(
                "`{cmd}`: `{other}` is not an object type of `-object_type`: model, inst, port, supply_port, net or process"
            );
            return Err(bad_value(h, &msg));
        }
    };
    let direction = match args.value("-direction").map(Value::as_str) {
        None => None,
        Some(d) => {
            if args.value("-object_type").is_none() || types.0 & (Types::PORT | Types::SUPPLY) == 0
            {
                let msg = format!(
                    "`{cmd}`: `-direction` needs `-object_type port` or `-object_type supply_port` (6.31)"
                );
                return Err(h.raise(UPF0035, &msg));
            }
            match d {
                "in" => Some(Direction::In),
                "out" => Some(Direction::Out),
                "inout" => Some(Direction::Inout),
                other => {
                    let msg =
                        format!("`{cmd}`: the direction `{other}` is not `in`, `out` or `inout`");
                    return Err(bad_value(h, &msg));
                }
            }
        }
    };
    let leaf = if args.has("-non_leaf") {
        Leaf::NonLeaf
    } else if args.has("-leaf_only") {
        Leaf::LeafOnly
    } else {
        Leaf::Any
    };
    if leaf != Leaf::Any && args.value("-object_type").is_some() {
        let opt = if leaf == Leaf::NonLeaf {
            "-non_leaf"
        } else {
            "-leaf_only"
        };
        if types.0 & (Types::NET | Types::PROCESS) != 0 {
            h.note(
                UPF0052,
                &format!("`{cmd}`: `{opt}` has no effect with this `-object_type` (6.31)"),
            );
        }
    }
    if leaf == Leaf::LeafOnly && types.0 & Types::PORT != 0 {
        h.note(
            UPF0053,
            &format!("`{cmd}`: the logic ports of leaf cells are not searched, so none is found"),
        );
    }
    let mode = if args.has("-regexp") {
        Mode::Regexp
    } else if args.has("-exact") {
        Mode::Exact
    } else {
        Mode::Glob
    };
    let parts = match h.patterns.get(&pattern, mode, args.has("-ignore_case")) {
        Ok(p) => p,
        Err(why) => {
            let msg = format!("`{cmd}`: the pattern `{pattern}` is not valid: {why}");
            return Err(h.raise(UPF0051, &msg));
        }
    };
    if types.0 & Types::MODEL != 0 && parts.len() > 1 {
        let msg =
            format!("`{cmd}`: the name of a model has no `/`, but the pattern `{pattern}` has");
        return Err(h.raise(UPF0051, &msg));
    }
    // The scope (6.31): `.`, or a name below the current scope; never `/..` or `..`.
    let start: HierPath = if scope_text == "." {
        h.scope.current.clone()
    } else {
        if craft_core::hier_name::starts_with_sep(&scope_text)
            || craft_core::hier_name::split(&scope_text).any(|p| p == "..")
        {
            let msg = format!(
                "`{cmd}`: the scope `{scope_text}` is not `.` or an instance below the current scope (6.31)"
            );
            return Err(h.raise(UPF0050, &msg));
        }
        let abs = match h.scope.resolve(&scope_text) {
            Ok(p) => p,
            Err(e) => return Err(name_error(h, &scope_text, &e)),
        };
        if let Err((code, msg)) = check_scope(h.view.as_ref(), &abs) {
            return Err(h.raise(code, &msg));
        }
        abs
    };
    let skip = h.scope.current.segments().count();
    let start_rel = craft_core::hier_name::join(start.segments().skip(skip));
    let q = Query {
        start,
        start_rel,
        parts,
        types,
        direction,
        transitive,
        leaf,
        traverse_macros: traverse,
    };
    let found = h.search().run(&q);
    Ok(Value::from(
        found
            .iter()
            .map(|n| Value::from(n.as_str()))
            .collect::<Vec<_>>(),
    ))
}
