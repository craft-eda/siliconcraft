//! Options of the form `--name value`, and plain arguments.

use std::str::FromStr;

/// The arguments of a command.
pub(crate) struct Args {
    opts: Vec<(String, String)>,
    /// The arguments that are not options.
    pub(crate) plain: Vec<String>,
}

impl Args {
    /// Reads `args`; every option in `known` takes one value.
    pub(crate) fn new(args: &[String], known: &[&str]) -> Result<Self, String> {
        let (mut opts, mut plain) = (Vec::new(), Vec::new());
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                if !known.contains(&name) {
                    return Err(format!("unknown option {a}"));
                }
                let v = it.next().ok_or(format!("{a} needs a value"))?;
                opts.push((name.to_owned(), v.clone()));
            } else {
                plain.push(a.clone());
            }
        }
        Ok(Self { opts, plain })
    }

    /// The text of an option.
    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.opts
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// An option that must be there.
    pub(crate) fn need(&self, name: &str) -> Result<&str, String> {
        self.get(name).ok_or(format!("--{name} is required"))
    }

    /// A number option, or `default`.
    pub(crate) fn num<T: FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        self.get(name).map_or(Ok(default), |v| {
            v.parse()
                .map_err(|_| format!("--{name}: {v} is not a number"))
        })
    }
}
