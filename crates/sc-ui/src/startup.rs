#[cfg(test)]
mod tests {
    use super::*;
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
        Ok(result)
    }
}
