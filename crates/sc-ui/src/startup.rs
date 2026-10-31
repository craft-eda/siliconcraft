#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_startup_requires_explicit_checkpoint_and_persistent_work() {
        assert!(
            Startup::parse([
                "--checkpoint",
                "--source a';$().sckpt",
                "--live",
                "--command-run",
                "--work a';$()"
            ])
            .is_ok()
        );
        assert_eq!(
            Startup::parse(["--checkpoint", "x", "--live"]).unwrap_err(),
            "--live requires --command-run WORK"
        );
        assert_eq!(
            Startup::parse(["--command-run", "work"]).unwrap_err(),
            "--command-run requires --live"
        );
        assert_eq!(
            Startup::parse(["--live", "--command-run", "work"]).unwrap_err(),
            "--live requires --checkpoint PATH"
        );
        assert_eq!(
            Startup::parse([
                "--checkpoint",
                "x",
                "--live",
                "--live",
                "--command-run",
                "work"
            ])
            .unwrap_err(),
            "--live was supplied twice"
        );
        assert_eq!(
            Startup::parse(["--command-run", ""]).unwrap_err(),
            "--command-run requires a path"
        );
    }
    #[test]
    fn path_arguments_are_literal_and_missing_values_are_actionable() {
        let options =
            Startup::parse(["--checkpoint", "--a b';$().sckpt", "--sc", "/a b/sc"]).unwrap();
        assert_eq!(options.checkpoint, Some("--a b';$().sckpt".into()));
        assert_eq!(options.executable, Some("/a b/sc".into()));
        assert_eq!(
            Startup::parse(["--checkpoint"]).unwrap_err(),
            "--checkpoint requires a path"
        );
        assert_eq!(
            Startup::parse(["--unknown"]).unwrap_err(),
            "Unknown argument --unknown. Use --help."
        );
    }
}
use std::{ffi::OsString, path::PathBuf};

/// Local startup paths remain operating-system strings, including spaces and punctuation.
#[derive(Debug, Default)]
pub struct Startup {
    pub checkpoint: Option<PathBuf>,
    pub executable: Option<PathBuf>,
    pub live: bool,
    pub command_run: Option<PathBuf>,
    pub help: bool,
}
impl Startup {
    /// Parse the small native application's path-only command line.
    /// # Errors
    /// Rejects unknown, duplicate and missing arguments.
    pub fn parse(args: impl IntoIterator<Item = impl Into<OsString>>) -> Result<Self, String> {
        let mut args = args.into_iter().map(Into::into);
        let mut result = Self::default();
        while let Some(arg) = args.next() {
            let field = if arg == "--checkpoint" {
                &mut result.checkpoint
            } else if arg == "--sc" {
                &mut result.executable
            } else if arg == "--command-run" {
                &mut result.command_run
            } else if arg == "--live" {
                if result.live {
                    return Err("--live was supplied twice".into());
                }
                result.live = true;
                continue;
            } else if arg == "--help" || arg == "-h" {
                result.help = true;
                continue;
            } else {
                return Err(format!(
                    "Unknown argument {}. Use --help.",
                    arg.to_string_lossy()
                ));
            };
            if field.is_some() {
                return Err(format!("{} was supplied twice", arg.to_string_lossy()));
            }
            let path = args
                .next()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{} requires a path", arg.to_string_lossy()))?;
            *field = Some(path.into());
        }
        if result.live && result.command_run.is_none() {
            return Err("--live requires --command-run WORK".into());
        }
        if result.command_run.is_some() && !result.live {
            return Err("--command-run requires --live".into());
        }
        if result.live && result.checkpoint.is_none() {
            return Err("--live requires --checkpoint PATH".into());
        }
        Ok(result)
    }
}
