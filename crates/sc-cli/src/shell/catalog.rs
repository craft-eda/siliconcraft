//! What the shell knows about the registry: command ids, their params, and the knobs.
//!
//! It is read once from the registry and the clap command tree of [`crate::args`], so a
//! command added to the registry is in the shell with no change here. No terminal code.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use clap::builder::ValueRange;
use clap::{ArgMatches, Command, ValueHint};
use sc_app::{BuildId, Registry};
use serde_json::Value;

use super::lex::Word;

/// One parameter of a command, as a long option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParamInfo {
    /// The option with its dashes, for example `--nodes`.
    pub flag: String,
    pub help: String,
    pub required: bool,
    /// False for a boolean, which may stand alone.
    pub takes_value: bool,
    /// The allowed values of an enumeration, or empty.
    pub values: Vec<String>,
    /// True if the value is a file or folder name.
    pub path: bool,
}

/// One registry command.
#[derive(Debug, Clone)]
pub(crate) struct CmdInfo {
    pub id: String,
    /// The first sentence of the doc.
    pub summary: String,
    pub doc: String,
    pub params: Vec<ParamInfo>,
    pub schema: Value,
}

/// One knob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KnobInfo {
    pub name: String,
    pub doc: String,
    /// The default value as JSON text.
    pub default: String,
}

/// The commands and knobs of a registry.
pub(crate) struct Catalog {
    cmds: BTreeMap<String, CmdInfo>,
    knobs: Vec<KnobInfo>,
    root: Command,
}

/// The first sentence of `doc`, at most 100 characters.
fn summary(doc: &str) -> String {
    let first = doc.split_once(". ").map_or(doc, |(a, _)| a);
    let first = first.trim_end_matches('.');
    if first.chars().count() <= 100 {
        return first.to_owned();
    }
    let cut: String = first.chars().take(97).collect();
    format!("{cut}...")
}

fn params_of(cmd: &Command) -> Vec<ParamInfo> {
    cmd.get_arguments()
        .filter(|a| a.get_id().as_str().starts_with("param:"))
        .filter_map(|a| {
            let long = a.get_long()?;
            Some(ParamInfo {
                flag: format!("--{long}"),
                help: a.get_help().map(ToString::to_string).unwrap_or_default(),
                required: a.is_required_set(),
                takes_value: a
                    .get_num_args()
                    .is_none_or(|r: ValueRange| r.min_values() > 0),
                values: a
                    .get_possible_values()
                    .iter()
                    .map(|v| v.get_name().to_owned())
                    .collect(),
                path: matches!(a.get_value_hint(), ValueHint::FilePath | ValueHint::DirPath),
            })
        })
        .collect()
}

impl Catalog {
    pub(crate) fn new(reg: &Registry, build: &BuildId) -> Catalog {
        let mut root = crate::args::command(reg, build);
        root.build();
        let mut cmds = BTreeMap::new();
        for c in reg.commands() {
            let meta = c.meta();
            let params = meta
                .id
                .split('.')
                .try_fold(&root, |cmd, seg| cmd.find_subcommand(seg))
                .map(params_of)
                .unwrap_or_default();
            cmds.insert(
                meta.id.to_owned(),
                CmdInfo {
                    id: meta.id.to_owned(),
                    summary: summary(meta.doc),
                    doc: meta.doc.to_owned(),
                    params,
                    schema: c.params_schema(),
                },
            );
        }
        let knobs = reg
            .knobs()
            .map(|k| KnobInfo {
                name: k.name.clone(),
                doc: k.doc.clone(),
                default: serde_json::to_string(&k.default).unwrap_or_default(),
            })
            .collect();
        Catalog { cmds, knobs, root }
    }

    /// The commands in id order.
    pub(crate) fn cmds(&self) -> impl Iterator<Item = &CmdInfo> {
        self.cmds.values()
    }

    /// The knobs in name order as the registry lists them.
    pub(crate) fn knobs(&self) -> &[KnobInfo] {
        &self.knobs
    }

    /// The command named by the first words, and how many words name it: `db.stats` is
    /// one word, `db stats` is two.
    pub(crate) fn find(&self, words: &[Word]) -> Option<(&CmdInfo, usize)> {
        (1..=words.len().min(4)).rev().find_map(|n| {
            let id = words[..n]
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(".");
            self.cmds.get(&id).map(|c| (c, n))
        })
    }

    /// The parts after `group.` of every command id that starts with `group.`.
    pub(crate) fn children<'a>(
        &'a self,
        group: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a CmdInfo)> {
        self.cmds
            .values()
            .filter_map(move |c| c.id.strip_prefix(group)?.strip_prefix('.').map(|r| (r, c)))
    }

    /// Parses the options of command `id` with the clap tree of `sc`.
    pub(crate) fn parse_args(&self, id: &str, rest: &[String]) -> Result<ArgMatches, clap::Error> {
        let mut argv = vec!["sc".to_owned()];
        argv.extend(id.split('.').map(str::to_owned));
        argv.extend_from_slice(rest);
        self.root.clone().try_get_matches_from(argv)
    }

    /// The help text of command `id`: its doc and its options.
    pub(crate) fn help(&self, id: &str) -> Option<String> {
        let c = self.cmds.get(id)?;
        let mut t = format!("{id}\n  {}\n", c.doc);
        if c.params.is_empty() {
            t.push_str("\nNo options.\n");
            return Some(t);
        }
        t.push_str("\nOptions:\n");
        for p in &c.params {
            let value = if p.takes_value {
                format!(" <{}>", p.flag.trim_start_matches('-').to_uppercase())
            } else {
                String::new()
            };
            let need = if p.required { " (required)" } else { "" };
            let _ = writeln!(t, "  {}{value}", p.flag);
            if !p.help.is_empty() || p.required {
                let _ = writeln!(t, "      {}{need}", p.help);
            }
            if !p.values.is_empty() {
                let _ = writeln!(t, "      one of: {}", p.values.join(", "));
            }
        }
        Some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_takes_the_first_sentence_and_caps_the_length() {
        assert_eq!(summary("Counts rows. Gives the epoch."), "Counts rows");
        assert_eq!(summary("One only."), "One only");
        let long = "x".repeat(300);
        assert_eq!(summary(&long).chars().count(), 100);
        assert!(summary(&long).ends_with("..."));
    }
}
