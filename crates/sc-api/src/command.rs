//! Typed and type-erased commands.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::diag::{Code, CodeInfo, Diagnostic};
use crate::fact::Fact;
use crate::knob::KnobDef;

/// Whether a command reads or changes the design.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    /// Reads only.
    Query,
    /// Changes the design.
    Mutation,
}

/// How settled a command or knob is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    /// Covered by compatibility promises.
    Stable,
    /// May change without notice.
    Experimental,
}

/// Static facts about a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandMeta {
    /// The command id, for example `place.global`. See [`valid_id`].
    pub id: &'static str,
    /// One-line description.
    pub doc: &'static str,
    /// Query or mutation.
    pub kind: CommandKind,
    /// True if the command can be undone.
    pub undoable: bool,
    /// True if the command can be cancelled while running.
    pub cancellable: bool,
    /// Stability level.
    pub stability: Stability,
    /// The knob namespaces the command reads. A knob matches a namespace when
    /// its name equals it or starts with it plus `.`, for example
    /// `&["place.global", "kernel.backend.place_density"]`. Only these knobs,
    /// plus `run.seed` and `diag`, go into the step's checkpoint hash.
    pub knobs: &'static [&'static str],
    /// The top-level params that are paths of files the command reads. Each names a
    /// `string`, optional `string` or array-of-`string` property of the params schema.
    /// Other types, and params with a `$ref`, `anyOf` or `flatten` schema, are not supported.
    pub inputs: &'static [&'static str],
    /// The top-level params that are paths of files the command writes. Same forms as
    /// `inputs`.
    pub outputs: &'static [&'static str],
    /// The design facts that must hold before the command runs.
    pub requires: &'static [Fact],
    /// The design facts that hold after the command runs.
    pub provides: &'static [Fact],
    /// The design facts the command breaks. A fact it neither provides nor invalidates
    /// is kept.
    pub invalidates: &'static [Fact],
}

/// A command with typed parameters and output. `C` is the context it runs in.
pub trait Command<C>: Send + Sync {
    /// The parameter type.
    type Params: DeserializeOwned + JsonSchema;
    /// The output type.
    type Output: Serialize + JsonSchema;

    /// Static facts about the command.
    fn meta(&self) -> CommandMeta;

    /// Runs the command.
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if the command fails.
    fn run(&self, ctx: &mut C, params: Self::Params) -> Result<Self::Output, Diagnostic>;
}

/// A command seen through JSON, for the registry, CLI, bindings and GUI.
pub trait ErasedCommand<C>: Send + Sync {
    /// Static facts about the command.
    fn meta(&self) -> CommandMeta;

    /// JSON schema of the parameters, with sorted keys.
    fn params_schema(&self) -> serde_json::Value;

    /// JSON schema of the output, with sorted keys.
    fn output_schema(&self) -> serde_json::Value;

    /// Runs the command on JSON parameters.
    ///
    /// # Errors
    /// Returns code `API0001` if the parameters do not match the schema, or
    /// the command's own diagnostic if it fails.
    fn run_json(
        &self,
        ctx: &mut C,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic>;
}

impl<C, T: Command<C>> ErasedCommand<C> for T {
    fn meta(&self) -> CommandMeta {
        Command::meta(self)
    }

    fn params_schema(&self) -> serde_json::Value {
        crate::json::sorted(&schemars::schema_for!(T::Params).to_value())
    }

    fn output_schema(&self) -> serde_json::Value {
        crate::json::sorted(&schemars::schema_for!(T::Output).to_value())
    }

    fn run_json(
        &self,
        ctx: &mut C,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        let params = serde_json::from_value(params)
            .map_err(|e| Diagnostic::error(Code::new("API0001"), e.to_string()))?;
        let out = self.run(ctx, params)?;
        serde_json::to_value(out)
            .map_err(|e| Diagnostic::error(Code::new("API0002"), e.to_string()))
    }
}

/// A place to register commands.
pub trait Registry<C> {
    /// Adds a command.
    fn add(&mut self, cmd: Box<dyn ErasedCommand<C>>);

    /// Adds knob definitions.
    fn add_knobs(&mut self, defs: Vec<KnobDef>);

    /// Adds diagnostic code descriptions.
    fn add_codes(&mut self, codes: &[CodeInfo]);
}

/// True if `id` matches `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$`.
#[must_use]
pub fn valid_id(id: &str) -> bool {
    let mut parts = 0;
    for part in id.split('.') {
        let b = part.as_bytes();
        let ok = b.first().is_some_and(u8::is_ascii_lowercase)
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_');
        if !ok {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::{CODES, Code, CodeInfo};
    use crate::knob::KnobDef;
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde_json::json;

    struct Counter(i64);

    #[derive(Deserialize, JsonSchema)]
    struct AddParams {
        by: i64,
    }

    struct Add;

    impl Command<Counter> for Add {
        type Params = AddParams;
        type Output = i64;

        fn meta(&self) -> CommandMeta {
            CommandMeta {
                id: "test.add",
                doc: "Adds to the counter.",
                kind: CommandKind::Mutation,
                undoable: true,
                cancellable: false,
                stability: Stability::Experimental,
                knobs: &[],
                inputs: &[],
                outputs: &[],
                requires: &[],
                provides: &[],
                invalidates: &[],
            }
        }

        fn run(&self, ctx: &mut Counter, params: AddParams) -> Result<i64, Diagnostic> {
            ctx.0 += params.by;
            Ok(ctx.0)
        }
    }

    #[test]
    fn run_json_happy_path() {
        let mut ctx = Counter(0);
        let out = Add.run_json(&mut ctx, json!({"by": 2})).unwrap();
        assert_eq!(out, json!(2));
        assert_eq!(ctx.0, 2);
    }

    #[test]
    fn run_json_bad_params() {
        let mut ctx = Counter(0);
        let err = Add.run_json(&mut ctx, json!({"by": "x"})).unwrap_err();
        assert_eq!(err.code, Code::new("API0001"));
        assert_eq!(ctx.0, 0);
    }

    #[test]
    fn schemas_have_sorted_keys() {
        for v in [Add.params_schema(), Add.output_schema()] {
            assert_eq!(
                serde_json::to_vec(&v).unwrap(),
                crate::json::canonical_bytes(&v)
            );
        }
    }

    #[test]
    fn params_schema_has_property() {
        assert!(!Add.params_schema()["properties"]["by"].is_null());
    }

    #[test]
    fn registry_takes_boxed_commands() {
        struct Names(Vec<&'static str>);
        impl Registry<Counter> for Names {
            fn add(&mut self, cmd: Box<dyn ErasedCommand<Counter>>) {
                self.0.push(cmd.meta().id);
            }
            fn add_knobs(&mut self, defs: Vec<KnobDef>) {
                self.0.extend(defs.iter().map(|_| "knob"));
            }
            fn add_codes(&mut self, codes: &[CodeInfo]) {
                self.0.extend(codes.iter().map(|_| "code"));
            }
        }
        let mut names = Names(Vec::new());
        names.add(Box::new(Add));
        names.add_knobs(Vec::new());
        names.add_codes(CODES);
        assert_eq!(names.0.len(), 1 + CODES.len());
        assert_eq!(names.0[0], "test.add");
    }

    #[test]
    fn valid_ids() {
        assert!(valid_id("place.global"));
        assert!(valid_id("a.b_c.d9"));
        assert!(!valid_id("Place.global"));
        assert!(!valid_id("place"));
        assert!(!valid_id("place..x"));
        assert!(!valid_id("place.9x"));
        assert!(!valid_id("place.x."));
        assert!(!valid_id(""));
    }
}
