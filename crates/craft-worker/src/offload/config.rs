//! The host configuration and the engine manifest.
//!
//! Both are TOML files outside the repository. This crate holds their types and checks; the
//! command crate parses the text (`sc-cmd-offload`), so this crate needs no TOML reader.
//!
//! The host configuration is the file named by `SC_OFFLOAD_CONFIG`, else
//! `$XDG_CONFIG_HOME/siliconcraft/offload.toml`, else `$HOME/.config/siliconcraft/offload.toml`:
//!
//! ```toml
//! [host.remote]
//! ssh = "user@remote-host"            # absent: this machine (the local transport)
//! identity = "~/.ssh/id_offload"      # optional, absolute or `~/`; `-i` with `IdentitiesOnly=yes`
//! ssh_options = ["-o", "UserKnownHostsFile=~/.ssh/known_hosts_offload"]  # optional
//! connect_timeout_s = 10              # optional, with `ssh`; 10 when absent (a note)
//! command_timeout_s = 300             # optional; 300 when absent (a note)
//! copy_timeout_s = 86400              # optional; 86400 when absent (a note)
//! root = "/srv/offload"               # absolute; holds cas/ and jobs/
//! engines.test = "engines/test.toml"  # manifest path, relative to this file
//! ```
//!
//! An engine manifest:
//!
//! ```toml
//! name = "test"
//! version = "test-1"
//! entry = ["/opt/engines/test-engine"]                        # or one string: the program
//! accepts = [{ format = "sc.place.netlist", version = 1 }]   # optional
//! produces = { format = "sc.place.result", version = 1 }      # optional
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use serde::Deserialize;

use crate::codes;
use crate::offload::job::clip;
use crate::offload::transport::{Limits, Local, Ssh, SshConfig, Transport};
use crate::pin::valid_name;

/// The variable that names the host configuration file.
pub const CONFIG_ENV: &str = "SC_OFFLOAD_CONFIG";

/// The ssh connect timeout when the host gives none, in seconds.
pub const DEFAULT_CONNECT_TIMEOUT_S: u32 = 10;
/// The time limit of a transport command that moves no file, when the host gives none, in
/// seconds.
pub const DEFAULT_COMMAND_TIMEOUT_S: u32 = 300;
/// The time limit of one copy of a file, when the host gives none, in seconds.
pub const DEFAULT_COPY_TIMEOUT_S: u32 = 24 * 3600;
/// How long a job folder without a pid file reads as starting, when the host gives none, in
/// seconds: a submit makes the folder and then starts the engine, which writes the pid file
/// within 30 s.
pub const DEFAULT_START_TIMEOUT_S: u32 = 120;

/// The path of the host configuration: `SC_OFFLOAD_CONFIG`, else `siliconcraft/offload.toml`
/// under `XDG_CONFIG_HOME`, else under `$HOME/.config`. `None` when none of the variables is set.
#[must_use]
pub fn config_path() -> Option<PathBuf> {
    let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    if let Some(p) = set(CONFIG_ENV) {
        return Some(PathBuf::from(p));
    }
    let base = set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("siliconcraft").join("offload.toml"))
}

/// The host configuration file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// The hosts by alias.
    #[serde(default)]
    pub host: BTreeMap<String, HostConfig>,
}

/// One `[host.<alias>]` table.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostConfig {
    /// `user@host` for the ssh transport; absent for this machine.
    #[serde(default)]
    pub ssh: Option<String>,
    /// The private key of the ssh transport.
    #[serde(default)]
    pub identity: Option<String>,
    /// More ssh arguments.
    #[serde(default)]
    pub ssh_options: Vec<String>,
    /// The ssh connect timeout in seconds; [`DEFAULT_CONNECT_TIMEOUT_S`] when absent.
    #[serde(default)]
    pub connect_timeout_s: Option<u32>,
    /// The time limit of a transport command that moves no file, in seconds;
    /// [`DEFAULT_COMMAND_TIMEOUT_S`] when absent.
    #[serde(default)]
    pub command_timeout_s: Option<u32>,
    /// The time limit of one copy of a file, in seconds; [`DEFAULT_COPY_TIMEOUT_S`] when
    /// absent.
    #[serde(default)]
    pub copy_timeout_s: Option<u32>,
    /// How long a job folder without a pid file reads as starting, in seconds;
    /// [`DEFAULT_START_TIMEOUT_S`] when absent.
    #[serde(default)]
    pub start_timeout_s: Option<u32>,
    /// The remote root: it holds `cas/` and `jobs/`.
    pub root: String,
    /// The engine manifests by engine name.
    #[serde(default)]
    pub engines: BTreeMap<String, String>,
}

fn config_error(msg: String) -> Diagnostic {
    Diagnostic::new(codes::OFFLOAD_CONFIG, msg)
}

/// `p` with a leading `~/` replaced by `$HOME/`.
#[must_use]
pub fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(p),
    }
}

impl ConfigFile {
    /// Checks every host.
    ///
    /// # Errors
    ///
    /// `WRK0201` for the first value that is not valid.
    pub fn check(&self) -> Result<(), Diagnostic> {
        for (alias, h) in &self.host {
            h.check(alias)?;
        }
        Ok(())
    }

    /// The host `alias`.
    ///
    /// # Errors
    ///
    /// `WRK0202` when there is none.
    pub fn host(&self, alias: &str) -> Result<&HostConfig, Diagnostic> {
        self.host.get(alias).ok_or_else(|| {
            Diagnostic::new(
                codes::OFFLOAD_UNKNOWN_HOST,
                format!(
                    "no host `{}` in the offload configuration; it has: {}",
                    clip(alias),
                    self.host.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            )
        })
    }
}

impl HostConfig {
    /// Checks the values of host `alias`.
    ///
    /// # Errors
    ///
    /// `WRK0201` for the first value that is not valid.
    pub fn check(&self, alias: &str) -> Result<(), Diagnostic> {
        if !valid_name(alias) {
            return Err(config_error(format!(
                "host alias `{}` is not valid: use A-Z a-z 0-9 . _ -",
                clip(alias)
            )));
        }
        let bad_text = |s: &str| s.chars().any(|c| c.is_whitespace() || c.is_control());
        if let Some(t) = &self.ssh
            && (t.is_empty() || t.starts_with('-') || bad_text(t))
        {
            return Err(config_error(format!(
                "host `{alias}`: `ssh` must be `user@host` without white space and not start with `-`"
            )));
        }
        if !self.root.starts_with('/') || self.root.chars().any(char::is_control) {
            return Err(config_error(format!(
                "host `{alias}`: `root` must be an absolute path"
            )));
        }
        if self.ssh.is_none() && (self.identity.is_some() || !self.ssh_options.is_empty()) {
            return Err(config_error(format!(
                "host `{alias}`: `identity` and `ssh_options` need `ssh`"
            )));
        }
        if let Some(i) = &self.identity
            && !(Path::new(i).is_absolute() || i.starts_with("~/"))
        {
            return Err(config_error(format!(
                "host `{alias}`: `identity` must be an absolute path or start with `~/`, not `{}`",
                clip(i)
            )));
        }
        for (key, v) in [
            ("connect_timeout_s", self.connect_timeout_s),
            ("command_timeout_s", self.command_timeout_s),
            ("copy_timeout_s", self.copy_timeout_s),
            ("start_timeout_s", self.start_timeout_s),
        ] {
            if v == Some(0) {
                return Err(config_error(format!(
                    "host `{alias}`: `{key}` must be at least 1"
                )));
            }
        }
        if self.ssh.is_none() && self.connect_timeout_s.is_some() {
            return Err(config_error(format!(
                "host `{alias}`: `connect_timeout_s` needs `ssh`"
            )));
        }
        for name in self.engines.keys() {
            if !valid_name(name) {
                return Err(config_error(format!(
                    "host `{alias}`: engine name `{}` is not valid: use A-Z a-z 0-9 . _ -",
                    clip(name)
                )));
            }
        }
        Ok(())
    }

    /// The path of the manifest of engine `name`, relative paths taken from `base` (the
    /// directory of the configuration file).
    ///
    /// # Errors
    ///
    /// `WRK0203` when the host has no such engine.
    pub fn engine_path(&self, alias: &str, name: &str, base: &Path) -> Result<PathBuf, Diagnostic> {
        let p = self.engines.get(name).ok_or_else(|| {
            Diagnostic::new(
                codes::OFFLOAD_UNKNOWN_ENGINE,
                format!(
                    "host `{alias}` has no engine `{}`; it has: {}",
                    clip(name),
                    self.engines.keys().cloned().collect::<Vec<_>>().join(", ")
                ),
            )
        })?;
        let p = expand_home(p);
        Ok(if p.is_absolute() { p } else { base.join(p) })
    }

    /// The note of the defaults this host takes (`WRK0228`), naming each key and its value;
    /// `None` when it gives every key that has a default.
    #[must_use]
    pub fn defaults_note(&self, alias: &str) -> Option<Diagnostic> {
        let mut taken = Vec::new();
        if self.ssh.is_some() && self.connect_timeout_s.is_none() {
            taken.push(format!("connect_timeout_s = {DEFAULT_CONNECT_TIMEOUT_S}"));
        }
        if self.command_timeout_s.is_none() {
            taken.push(format!("command_timeout_s = {DEFAULT_COMMAND_TIMEOUT_S}"));
        }
        if self.copy_timeout_s.is_none() {
            taken.push(format!("copy_timeout_s = {DEFAULT_COPY_TIMEOUT_S}"));
        }
        if self.start_timeout_s.is_none() {
            taken.push(format!("start_timeout_s = {DEFAULT_START_TIMEOUT_S}"));
        }
        (!taken.is_empty()).then(|| {
            Diagnostic::new(
                codes::OFFLOAD_DEFAULTS,
                format!("host `{alias}` takes the defaults {}", taken.join(", ")),
            )
        })
    }

    /// The time limits of the transport of this host: commands, copies.
    #[must_use]
    pub fn limits(&self) -> Limits {
        Limits {
            command: Duration::from_secs(u64::from(
                self.command_timeout_s.unwrap_or(DEFAULT_COMMAND_TIMEOUT_S),
            )),
            copy: Duration::from_secs(u64::from(
                self.copy_timeout_s.unwrap_or(DEFAULT_COPY_TIMEOUT_S),
            )),
        }
    }

    /// The host: its transport and root. `job` cancels the commands of the transport.
    ///
    /// # Errors
    ///
    /// `WRK0201` when a value is not valid, `WRK0205` when `ssh` or `rsync` is missing.
    pub fn open(&self, alias: &str, job: Job) -> Result<Host, Diagnostic> {
        self.check(alias)?;
        let transport: Box<dyn Transport> = match &self.ssh {
            None => Box::new(Local::new(job, self.limits())),
            Some(target) => Box::new(Ssh::new(
                SshConfig {
                    target: target.clone(),
                    identity: self.identity.as_deref().map(expand_home),
                    options: self.ssh_options.clone(),
                    connect_timeout_s: self.connect_timeout_s.unwrap_or(DEFAULT_CONNECT_TIMEOUT_S),
                },
                job,
                self.limits(),
            )?),
        };
        Ok(Host {
            alias: alias.to_owned(),
            root: self.root.trim_end_matches('/').to_owned(),
            start_timeout_s: u64::from(self.start_timeout_s.unwrap_or(DEFAULT_START_TIMEOUT_S)),
            transport,
        })
    }
}

/// A host to offload to: its alias, its remote root and how to reach it.
pub struct Host {
    /// The alias in the configuration.
    pub alias: String,
    /// The remote root, without a trailing `/`.
    pub root: String,
    /// How long a job folder without a pid file reads as starting, in seconds.
    pub start_timeout_s: u64,
    /// The transport.
    pub transport: Box<dyn Transport>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("alias", &self.alias)
            .field("root", &self.root)
            .field("start_timeout_s", &self.start_timeout_s)
            .field("transport", &self.transport.describe())
            .finish()
    }
}

/// The program of an engine: one string or an argument vector.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    /// The program alone.
    Program(String),
    /// The program and its first arguments.
    Argv(Vec<String>),
}

/// A format and version an engine accepts.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Accepts {
    /// The format name, for example `sc.place.netlist`.
    pub format: String,
    /// The format version.
    pub version: u32,
}

/// An engine manifest.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engine {
    /// The engine name.
    pub name: String,
    /// The version the far side must report (a git commit for our engines).
    pub version: String,
    /// The command on the far side. The runner appends `--job <dir> --cas <dir>`.
    pub entry: Entry,
    /// The formats it accepts.
    #[serde(default)]
    pub accepts: Vec<Accepts>,
    /// The format of its main output, for the reader of the manifest; the runner does not
    /// check it.
    #[serde(default)]
    pub produces: Option<Accepts>,
}

impl Engine {
    /// The command as an argument vector.
    #[must_use]
    pub fn argv(&self) -> Vec<String> {
        match &self.entry {
            Entry::Program(p) => vec![p.clone()],
            Entry::Argv(v) => v.clone(),
        }
    }

    /// Checks the manifest of the engine listed as `listed`.
    ///
    /// # Errors
    ///
    /// `WRK0204` for an empty entry, a name that differs from `listed`, or an empty version.
    pub fn check(&self, listed: &str) -> Result<(), Diagnostic> {
        let bad = |m: String| Diagnostic::new(codes::OFFLOAD_ENGINE_MANIFEST, m);
        if self.name != listed {
            return Err(bad(format!(
                "the manifest of engine `{listed}` names `{}`",
                clip(&self.name)
            )));
        }
        if self.version.is_empty() {
            return Err(bad(format!("engine `{listed}` has an empty `version`")));
        }
        if self.argv().first().is_none_or(String::is_empty) {
            return Err(bad(format!("engine `{listed}` has an empty `entry`")));
        }
        Ok(())
    }
}
