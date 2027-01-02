//! The UPF commands as Tcl commands. Each family has its module; this one has the table, the
//! option parser every command uses, and the commands that are not read yet.
//!
//! A command checks all its arguments, then records ([`crate::interp::Host::record`]) as its
//! last step, so an error leaves nothing of the command behind.

pub(crate) mod attr;
pub(crate) mod cell;
pub(crate) mod domain;
mod find;
mod legacy;
pub(crate) mod power_model;
mod query;
mod scope;
pub(crate) mod state;
pub(crate) mod strategy;
pub(crate) mod supply;
pub(crate) mod switch;
mod utility;

use craft_tclcore::{HostCommand, Value};

use crate::codes::{UPF0010, UPF0011, UPF0012, UPF0045, UPF0144};
use crate::interp::{Host, I, host};

/// An option of a command.
pub(crate) struct Opt {
    pub name: &'static str,
    pub value: bool,
    /// May be given more than once (`{-state ...}*` in a syntax box).
    pub repeat: bool,
    /// The value is optional and a boolean (`[-transitive [<TRUE | FALSE>]]`).
    pub optional_bool: bool,
}

impl Opt {
    /// An option with a value.
    pub const fn value(name: &'static str) -> Opt {
        Opt {
            name,
            value: true,
            repeat: false,
            optional_bool: false,
        }
    }
    /// An option without a value.
    pub const fn flag(name: &'static str) -> Opt {
        Opt {
            name,
            value: false,
            repeat: false,
            optional_bool: false,
        }
    }
    /// An option with a value that may be given more than once.
    pub const fn repeated(name: &'static str) -> Opt {
        Opt {
            name,
            value: true,
            repeat: true,
            optional_bool: false,
        }
    }
    /// An option with an optional value, `TRUE` or `FALSE`.
    pub const fn optional_bool(name: &'static str) -> Opt {
        Opt {
            name,
            value: false,
            repeat: false,
            optional_bool: true,
        }
    }
}

/// The boolean of a Tcl word, if it is one.
fn boolean(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// What a command takes.
pub(crate) struct Spec {
    pub name: &'static str,
    pub usage: &'static str,
    /// The fewest and the most positional arguments.
    pub positional: (usize, usize),
    pub opts: &'static [Opt],
}

/// The arguments of a call, sorted out.
pub(crate) struct Args {
    pub positional: Vec<Value>,
    opts: Vec<(&'static str, Option<Value>)>,
}

impl Args {
    /// True if the option `name` was given.
    pub fn has(&self, name: &str) -> bool {
        self.opts.iter().any(|(n, _)| *n == name)
    }

    /// The value of the option `name`, if it was given with one.
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.opts
            .iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, v)| v.as_ref())
    }

    /// The values of the option `name`, one per time it was given, in order.
    pub fn values(&self, name: &str) -> Vec<&Value> {
        self.opts
            .iter()
            .filter(|(n, _)| *n == name)
            .filter_map(|(_, v)| v.as_ref())
            .collect()
    }

    /// An option with an optional boolean: `None` if not given, `Some(true)` for the option
    /// without a value.
    pub fn optional_bool(&self, name: &str) -> Option<bool> {
        let (_, v) = self.opts.iter().find(|(n, _)| *n == name)?;
        Some(
            v.as_ref()
                .is_none_or(|v| boolean(v.as_str()).unwrap_or(true)),
        )
    }
}

/// Sorts `argv` by `spec`: a word that starts with `-` is an option of the command (an option
/// the command does not have is [`UPF0011`], one given twice [`UPF0012`], one without its
/// value or too few or too many positional arguments [`UPF0010`]); the others are positional.
pub(crate) fn parse(
    interp: &mut I,
    argv: &[Value],
    spec: &Spec,
) -> Result<Args, craft_tclcore::Exception> {
    let h = host(interp);
    if h.phase5 && !query::PHASE5.contains(&spec.name) {
        return Err(h.raise(
            UPF0144,
            &format!(
                "`{}` runs after a query command: only `set_scope`, `bind_checker`, `find_objects`, `load_upf` and the queries are available in phase 5 (11.1.1)",
                spec.name
            ),
        ));
    }
    let mut positional = Vec::new();
    let mut opts: Vec<(&'static str, Option<Value>)> = Vec::new();
    let mut i = 1;
    while i < argv.len() {
        let word = argv[i].as_str();
        i += 1;
        if word.len() > 1 && word.starts_with('-') && !is_number(word) {
            if matches!(word, "-model" | "-models" | "-lib")
                && !spec.opts.iter().any(|o| o.name == word)
            {
                return Err(h.raise(
                    UPF0045,
                    &format!(
                        "`{}`: `{word}` adds the instances of a model to the elements (5.9.1), which the reader does not support; name the instances with `-elements`",
                        spec.name
                    ),
                ));
            }
            let Some(o) = spec.opts.iter().find(|o| o.name == word) else {
                return Err(h.raise(
                    UPF0011,
                    &format!(
                        "`{word}` is not an option of `{}` in IEEE Std 1801-2018; usage: {}",
                        spec.name, spec.usage
                    ),
                ));
            };
            if !o.repeat && opts.iter().any(|(n, _)| *n == o.name) {
                return Err(h.raise(
                    UPF0012,
                    &format!("`{}` has the option `{word}` twice", spec.name),
                ));
            }
            if o.value {
                let Some(v) = argv.get(i) else {
                    return Err(h.raise(
                        UPF0010,
                        &format!(
                            "`{}`: the option `{word}` has no value; usage: {}",
                            spec.name, spec.usage
                        ),
                    ));
                };
                i += 1;
                opts.push((o.name, Some(v.clone())));
            } else if o.optional_bool {
                match argv.get(i).filter(|v| boolean(v.as_str()).is_some()) {
                    Some(v) => {
                        i += 1;
                        opts.push((o.name, Some(v.clone())));
                    }
                    None => opts.push((o.name, None)),
                }
            } else {
                opts.push((o.name, None));
            }
        } else {
            positional.push(argv[i - 1].clone());
        }
    }
    let (lo, hi) = spec.positional;
    if positional.len() < lo || positional.len() > hi {
        return Err(h.raise(
            UPF0010,
            &format!(
                "`{}` takes {} argument{}, not {}; usage: {}",
                spec.name,
                if lo == hi {
                    lo.to_string()
                } else {
                    format!("{lo} to {hi}")
                },
                if hi == 1 { "" } else { "s" },
                positional.len(),
                spec.usage
            ),
        ));
    }
    Ok(Args { positional, opts })
}

/// A word such as `-1` or `-2.5` is a value, not an option.
fn is_number(word: &str) -> bool {
    word.parse::<f64>().is_ok()
}

macro_rules! table {
    ($($name:expr => $run:expr),+ $(,)?) => {
        &[$(HostCommand { name: $name, run: $run }),+]
    };
}

/// Every command of the reader: the commands of the standard (Clauses 6, 7 and 11.1 and
/// Annex D) and the commands of earlier UPF versions, which have a code of their own.
pub(crate) static COMMANDS: &[HostCommand<Host>] = table! {
    crate::interp::RUN => crate::interp::cmd_run,
    "upf_version" => utility::upf_version,
    "set_design_top" => scope::set_design_top,
    "set_scope" => scope::set_scope,
    "load_upf" => crate::load::cmd_load_upf,
    "set_isolation_control" => legacy::earlier_version,
    "set_retention_control" => legacy::earlier_version,
    "map_isolation_cell" => legacy::earlier_version,
    "map_level_shifter_cell" => legacy::earlier_version,
    "add_parameter" => power_model::add_parameter,
    "add_port_state" => legacy::add_port_state,
    "add_power_state" => state::add_power_state,
    "add_pst_state" => legacy::add_pst_state,
    "add_state_transition" => state::add_state_transition,
    "add_supply_state" => supply::add_supply_state,
    "apply_power_model" => power_model::apply_power_model,
    "associate_supply_set" => supply::associate_supply_set,
    "begin_power_model" => power_model::begin_power_model,
    "bind_checker" => utility::ignored_simulation,
    "connect_logic_net" => domain::connect_logic_net,
    "connect_supply_net" => supply::connect_supply_net,
    "connect_supply_set" => supply::connect_supply_set,
    "create_composite_domain" => domain::create_composite_domain,
    "create_hdl2upf_vct" => utility::ignored_simulation,
    "create_logic_net" => domain::create_logic_net,
    "create_logic_port" => domain::create_logic_port,
    "create_power_domain" => domain::create_power_domain,
    "create_power_state_group" => state::create_power_state_group,
    "create_power_switch" => switch::create_power_switch,
    "create_pst" => legacy::create_pst,
    "create_supply_net" => supply::create_supply_net,
    "create_supply_port" => supply::create_supply_port,
    "create_supply_set" => supply::create_supply_set,
    "create_upf2hdl_vct" => utility::ignored_simulation,
    "define_power_model" => power_model::define_power_model,
    "describe_state_transition" => legacy::describe_state_transition,
    "end_power_model" => power_model::end_power_model,
    "find_objects" => find::find_objects,
    "load_simstate_behavior" => utility::ignored_simulation,
    "load_upf_protected" => legacy::load_upf_protected,
    "map_power_switch" => switch::map_power_switch,
    "map_repeater_cell" => strategy::map_repeater_cell, // Task 6a
    "map_retention_cell" => strategy::map_retention_cell, // Task 6a
    "name_format" => strategy::name_format, // Task 6a
    "save_upf" => utility::ignored_save_upf,
    "set_correlated" => supply::set_correlated,
    "set_design_attributes" => attr::set_design_attributes,
    "set_domain_supply_net" => legacy::set_domain_supply_net,
    "set_equivalent" => supply::set_equivalent,
    "set_isolation" => strategy::set_isolation, // Task 6a
    "set_level_shifter" => strategy::set_level_shifter, // Task 6a
    "set_partial_on_translation" => strategy::set_partial_on_translation, // Task 6a
    "set_port_attributes" => attr::set_port_attributes,
    "set_repeater" => strategy::set_repeater, // Task 6a
    "set_retention" => strategy::set_retention, // Task 6a
    "set_retention_elements" => strategy::set_retention_elements, // Task 6a
    "set_simstate_behavior" => utility::ignored_simulation,
    "set_variation" => supply::set_variation,
    "sim_assertion_control" => utility::ignored_simulation,
    "sim_corruption_control" => utility::ignored_simulation,
    "sim_replay_control" => utility::ignored_simulation,
    "use_interface_cell" => strategy::use_interface_cell, // Task 6a
    "define_always_on_cell" => cell::define_always_on_cell, // Task 6a
    "define_diode_clamp" => cell::define_diode_clamp, // Task 6a
    "define_isolation_cell" => cell::define_isolation_cell, // Task 6a
    "define_level_shifter_cell" => cell::define_level_shifter_cell, // Task 6a
    "define_power_switch_cell" => cell::define_power_switch_cell, // Task 6a
    "define_retention_cell" => cell::define_retention_cell, // Task 6a
    "upf_query_object_properties" => query::upf_query_object_properties,
    "upf_query_object_type" => query::upf_query_object_type,
    "upf_object_in_class" => query::upf_object_in_class,
    "upf_query_object_pathname" => query::upf_query_object_pathname,
    "query_upf" => query::query_upf,
};
