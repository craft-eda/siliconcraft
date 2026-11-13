//! The console forms that act on the Layers tab. They run in the window and never go to the
//! command route. Only these forms are read, not a language:
//!
//! - `layers.preset("name")`
//! - `layers.set("layer", visible=True, selectable=False)` (either argument, or both)
//! - `layers.set_class("power", visible=False)`

use super::{Col, LayerState, SavedPresets};

/// A parsed console line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Preset(String),
    Set {
        layer: String,
        visible: Option<bool>,
        selectable: Option<bool>,
    },
    SetClass {
        class: String,
        visible: bool,
    },
}

/// True when the line is for the Layers tab (it starts with `layers.`).
#[must_use]
pub fn is_layers(line: &str) -> bool {
    line.trim_start().starts_with("layers.")
}

enum Arg {
    Str(String),
    Bool,
    Kw(String, bool),
}

/// Reads one line; the error names what is wrong.
pub fn parse(line: &str) -> Result<Command, String> {
    let line = line.trim();
    let open = line.find('(').ok_or_else(|| {
        format!("{line}: expected layers.preset(..), layers.set(..) or layers.set_class(..)")
    })?;
    let head = line[..open].trim();
    let body = line[open + 1..]
        .trim_end()
        .strip_suffix(')')
        .ok_or_else(|| format!("{head}: missing closing parenthesis"))?;
    let args = args(body).map_err(|e| format!("{head}: {e}"))?;
    let strings: Vec<&String> = args
        .iter()
        .filter_map(|a| if let Arg::Str(s) = a { Some(s) } else { None })
        .collect();
    let kw = |name: &str| {
        args.iter().find_map(|a| match a {
            Arg::Kw(k, v) if k == name => Some(*v),
            _ => None,
        })
    };
    for a in &args {
        match a {
            Arg::Kw(k, _) if !matches!(k.as_str(), "visible" | "selectable") => {
                return Err(format!("{head}: unknown argument {k}"));
            }
            Arg::Bool => return Err(format!("{head}: a bare True or False needs a name")),
            _ => {}
        }
    }
    match head {
        "layers.preset" => match (strings.as_slice(), args.len()) {
            ([n], 1) => Ok(Command::Preset((*n).clone())),
            _ => Err("layers.preset takes one name".into()),
        },
        "layers.set" => {
            let [layer] = strings.as_slice() else {
                return Err("layers.set takes a layer name first".into());
            };
            let (visible, selectable) = (kw("visible"), kw("selectable"));
            if visible.is_none() && selectable.is_none() {
                return Err("layers.set needs visible= or selectable=".into());
            }
            Ok(Command::Set {
                layer: (*layer).clone(),
                visible,
                selectable,
            })
        }
        "layers.set_class" => {
            let [class] = strings.as_slice() else {
                return Err("layers.set_class takes a class name first".into());
            };
            if kw("selectable").is_some() {
                return Err("layers.set_class takes visible= only".into());
            }
            let visible = kw("visible").ok_or("layers.set_class needs visible=")?;
            Ok(Command::SetClass {
                class: (*class).clone(),
                visible,
            })
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn args(body: &str) -> Result<Vec<Arg>, String> {
    let mut out = Vec::new();
    let mut rest = body.trim();
    while !rest.is_empty() {
        let (arg, tail) = one(rest)?;
        out.push(arg);
        rest = tail.trim_start();
        if let Some(t) = rest.strip_prefix(',') {
            rest = t.trim_start();
            if rest.is_empty() {
                return Err("an argument is missing after the comma".into());
            }
        } else if !rest.is_empty() {
            return Err(format!("unexpected text {rest}"));
        }
    }
    Ok(out)
}

fn one(s: &str) -> Result<(Arg, &str), String> {
    if let Some(q) = s.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let inner = &s[1..];
        let end = inner
            .find(q)
            .ok_or_else(|| "a string is not closed".to_owned())?;
        return Ok((Arg::Str(inner[..end].to_owned()), &inner[end + 1..]));
    }
    let end = s.find([',', '=']).unwrap_or(s.len());
    if s[end..].starts_with('=') {
        let key = s[..end].trim().to_owned();
        let after = s[end + 1..].trim_start();
        let (v, tail) = boolean(after).ok_or_else(|| format!("{key} takes True or False"))?;
        return Ok((Arg::Kw(key, v), tail));
    }
    let (_, tail) = boolean(s).ok_or_else(|| format!("cannot read {}", s.trim()))?;
    Ok((Arg::Bool, tail))
}

fn boolean(s: &str) -> Option<(bool, &str)> {
    let end = s.find([',', ' ']).unwrap_or(s.len());
    match &s[..end] {
        "True" => Some((true, &s[end..])),
        "False" => Some((false, &s[end..])),
        _ => None,
    }
}

impl LayerState {
    /// Runs a command; the lines are the answer of the console. The ids of the layers that came on
    /// are in the second part, so the caller can say how many tiles it fetches.
    pub fn run(&mut self, cmd: &Command, saved: &SavedPresets) -> (Vec<String>, Vec<String>) {
        match cmd {
            Command::Preset(name) => {
                let before = self.on_ids();
                match self.apply_preset(name, saved) {
                    Some(mut notes) => {
                        notes.push(format!("preset {name}"));
                        let came = self
                            .on_ids()
                            .into_iter()
                            .filter(|i| !before.contains(i))
                            .collect();
                        (notes, came)
                    }
                    None => (vec![format!("no preset named {name}")], Vec::new()),
                }
            }
            Command::Set {
                layer,
                visible,
                selectable,
            } => {
                let Some(id) = self.by_name(layer).map(|i| i.id.clone()) else {
                    return (vec![format!("no layer named {layer}")], Vec::new());
                };
                let before = self.on_ids();
                self.restore();
                if let Some(v) = visible {
                    self.set(&id, Col::Visible, *v);
                }
                if let Some(s) = selectable {
                    if self.item(&id).is_some_and(|i| i.pick) {
                        self.set(&id, Col::Selectable, *s);
                    } else {
                        return (vec![format!("{layer} cannot be selected")], Vec::new());
                    }
                }
                self.preset = None;
                let came = self
                    .on_ids()
                    .into_iter()
                    .filter(|i| !before.contains(i))
                    .collect();
                (vec![format!("{layer} set")], came)
            }
            Command::SetClass { class, visible } => {
                if self.set_class(class, *visible) {
                    (vec![format!("class {class} set")], Vec::new())
                } else {
                    (
                        vec![format!(
                            "no class named {class} (signal, power, obstructions)"
                        )],
                        Vec::new(),
                    )
                }
            }
        }
    }

    fn on_ids(&self) -> Vec<String> {
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .filter(|i| i.v)
            .map(|i| i.id.clone())
            .collect()
    }
}
