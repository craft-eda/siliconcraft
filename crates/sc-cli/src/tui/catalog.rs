//! What the interactive `sc run` knows about the registry: command ids, their params, and the knobs.
//!
//! It is read once from the registry and the clap command tree of [`crate::args`], so a
//! command added to the registry is in the session with no change here. No terminal code.

use std::collections::BTreeMap;
use std::sync::Arc;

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
    reg: Arc<Registry>,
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
    pub(crate) fn new(reg: &Arc<Registry>, build: &BuildId) -> Catalog {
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
                    summary: summary(meta.summary),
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
        Catalog {
            cmds,
            knobs,
            reg: Arc::clone(reg),
            root,
        }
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

    /// The page format at the width of the terminal now, with bold titles and coloured names
    /// if `styled`.
    pub(crate) fn format(styled: bool) -> sc_app::help::Format {
        sc_app::help::Format::Text {
            width: crate::help_width(crate::terminal_width()),
            bold: styled,
            color: styled,
        }
    }

    /// The help text of command `id`, the same as `sc help <id>`, without escapes.
    pub(crate) fn help(&self, id: &str) -> Option<String> {
        sc_app::help::command(&self.reg, id, Self::format(false))
    }

    /// The help of a topic, written as in `sc help`: a command (`db.stats` or `db stats`),
    /// `knob NAME`, `knob` alone (the knobs), or a group of commands (`place`). With `styled`
    /// the text has escapes for bold titles and coloured names.
    pub(crate) fn topic_help(&self, words: &[String], styled: bool) -> Option<String> {
        let fmt = Self::format(styled);
        match words {
            [k] if k == "knob" => Some(format!(
                "The knobs. `help knob <name>` shows one.\n\n{}",
                crate::tui::helpview::knob_names(&self.knobs, "", styled)
            )),
            [k, name] if k == "knob" => self.knob_help(name, styled),
            [] => None,
            _ => {
                let id = words.join(".");
                sc_app::help::command(&self.reg, &id, fmt).or_else(|| {
                    let mut cmd = &self.root;
                    for w in words.iter().flat_map(|w| w.split('.')) {
                        cmd = cmd.find_subcommand(w)?;
                    }
                    Some(cmd.clone().render_long_help().to_string())
                })
            }
        }
    }

    /// The help text of knob `name`, the same as `sc help knob <name>`.
    pub(crate) fn knob_help(&self, name: &str, styled: bool) -> Option<String> {
        sc_app::help::knob(&self.reg, name, Self::format(styled))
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
