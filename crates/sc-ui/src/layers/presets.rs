//! The presets of the Layers tab: the five built-in ones replace the whole state; saved ones
//! name the rows by id and are kept in the UI settings.

use super::{Classes, GroupId, LayerState};
use serde::{Deserialize, Serialize};

/// The built-in presets, in the order of the panel.
pub const BUILTIN: [&str; 5] = ["All", "None", "Placement", "Routing", "Power grid"];

/// The layers of the Power grid preset, as the sky130 stack names them.
const POWER_GRID: [&str; 5] = ["met1", "via3", "met4", "via4", "met5"];

impl LayerState {
    /// Applies a built-in or saved preset, replacing the state, and returns the notes (a layer of
    /// a saved preset that this stack lacks). `None` when no preset has the name.
    pub fn apply_preset(&mut self, name: &str, saved: &SavedPresets) -> Option<Vec<String>> {
        let mut notes = Vec::new();
        self.restore();
        match name {
            "All" => {
                for g in &mut self.groups {
                    for i in &mut g.items {
                        i.v = true;
                        i.s = true;
                    }
                }
                self.classes = Classes {
                    signal: true,
                    power: true,
                    obstructions: true,
                };
            }
            "None" => {
                for g in &mut self.groups {
                    for i in &mut g.items {
                        i.v = false;
                    }
                }
            }
            "Placement" => {
                for g in &mut self.groups {
                    for i in &mut g.items {
                        match g.id {
                            GroupId::Placement => {
                                i.v = true;
                                i.s = true;
                            }
                            GroupId::Technology => i.v = false,
                            _ => {}
                        }
                    }
                }
            }
            "Routing" => {
                for g in &mut self.groups {
                    for i in &mut g.items {
                        match g.id {
                            GroupId::Placement => {
                                i.v = matches!(
                                    i.id.as_str(),
                                    "pl.inst" | "pl.pins" | "pl.mac" | "pl.iocell"
                                );
                                i.s = false;
                            }
                            GroupId::Technology => {
                                i.v = true;
                                i.s = !i.cut;
                            }
                            _ => {}
                        }
                    }
                }
                self.classes = Classes {
                    signal: true,
                    power: false,
                    obstructions: false,
                };
            }
            "Power grid" => {
                let names = self.power_grid_ids();
                for g in &mut self.groups {
                    for i in &mut g.items {
                        match g.id {
                            GroupId::Placement => {
                                i.v = matches!(i.id.as_str(), "pl.rows" | "pl.mac" | "pl.iocell");
                            }
                            GroupId::Technology => i.v = names.contains(&i.id),
                            _ => {}
                        }
                    }
                }
                self.classes = Classes {
                    signal: false,
                    power: true,
                    obstructions: false,
                };
            }
            other => {
                let p = saved.get(other)?;
                notes = self.apply_saved(p);
            }
        }
        // The class row Placement Pins sets the Pins kind of every layer; a saved preset names
        // the kinds of each layer, which it restores after it.
        if BUILTIN.contains(&name) {
            let (v, s) = self.item("pl.pins").map_or((true, true), |i| (i.v, i.s));
            self.push_pins(Some(v), Some(s));
        }
        self.sync_pins();
        self.preset = Some(name.to_owned());
        Some(notes)
    }

    /// The ids of the Power grid preset: the named layers of the sky130 stack; on another stack
    /// the lowest metal, the top two metals and the cuts that join the top three metals.
    fn power_grid_ids(&self) -> Vec<String> {
        let tech = &self.group(GroupId::Technology).items;
        let named: Vec<String> = tech
            .iter()
            .filter(|i| POWER_GRID.contains(&i.name.as_str()))
            .map(|i| i.id.clone())
            .collect();
        if !named.is_empty() {
            return named;
        }
        let metals: Vec<usize> = tech
            .iter()
            .enumerate()
            .filter(|(_, i)| i.key.is_some())
            .map(|(n, _)| n)
            .collect();
        let mut out = Vec::new();
        if let Some(&lo) = metals.first() {
            out.push(tech[lo].id.clone());
        }
        let top: Vec<usize> = metals.iter().rev().take(2).copied().collect();
        let from = metals.iter().rev().nth(2).copied();
        for (n, i) in tech.iter().enumerate() {
            if top.contains(&n)
                || (i.cut && from.is_some_and(|f| n > f && top.iter().any(|t| *t > n)))
            {
                out.push(i.id.clone());
            }
        }
        out
    }

    /// The state as a saved preset.
    #[must_use]
    pub fn to_saved(&self, name: &str) -> Saved {
        Saved {
            name: name.to_owned(),
            rows: self
                .groups
                .iter()
                .flat_map(|g| &g.items)
                .map(|i| SavedRow {
                    id: i.id.clone(),
                    v: i.v,
                    s: i.s,
                    subs: i.subs.iter().map(|s| (s.name.clone(), s.v, s.s)).collect(),
                })
                .collect(),
            classes: [
                self.classes.signal,
                self.classes.power,
                self.classes.obstructions,
            ],
        }
    }

    /// Applies a saved preset by row id; a row this design lacks is skipped and named in a note.
    fn apply_saved(&mut self, p: &Saved) -> Vec<String> {
        let mut notes = Vec::new();
        for r in &p.rows {
            let Some(i) = self.item_mut(&r.id) else {
                notes.push(format!(
                    "preset {}: layer {} is not in this design, skipped",
                    p.name,
                    r.id.split_once('.').map_or(r.id.as_str(), |x| x.1)
                ));
                continue;
            };
            i.v = r.v;
            if i.pick {
                i.s = r.s;
            }
            if r.id == "pl.pins" {
                // The class first; the Pins kind of each layer follows in its own row.
                let (v, s) = (r.v, r.s);
                self.push_pins(Some(v), Some(s));
                continue;
            }
            for (n, v, s) in &r.subs {
                if let Some(sub) = i.subs.iter_mut().find(|x| x.name == *n) {
                    sub.v = *v;
                    if sub.pick {
                        sub.s = *s;
                    }
                }
            }
        }
        self.classes = Classes {
            signal: p.classes[0],
            power: p.classes[1],
            obstructions: p.classes[2],
        };
        notes
    }
}

/// A saved row: the id of a row and its state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRow {
    pub id: String,
    pub v: bool,
    pub s: bool,
    #[serde(default)]
    pub subs: Vec<(String, bool, bool)>,
}

/// A saved preset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub rows: Vec<SavedRow>,
    pub classes: [bool; 3],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    presets: Vec<Saved>,
}

/// The saved presets, as they are read from the UI settings. A text that cannot be read is kept
/// as it is (`raw`): nothing is written over it until an explicit Reset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedPresets {
    list: Vec<Saved>,
    /// The text that could not be read, and why.
    invalid: Option<(String, String)>,
}

impl SavedPresets {
    /// Reads the settings text; an empty text is no presets.
    #[must_use]
    pub fn load(text: &str) -> SavedPresets {
        if text.trim().is_empty() {
            return SavedPresets::default();
        }
        match serde_json::from_str::<File>(text) {
            Ok(f) if f.version == 1 => SavedPresets {
                list: f.presets,
                invalid: None,
            },
            Ok(f) => SavedPresets {
                list: Vec::new(),
                invalid: Some((
                    text.to_owned(),
                    format!(
                        "saved presets have version {}, this window reads 1",
                        f.version
                    ),
                )),
            },
            Err(e) => SavedPresets {
                list: Vec::new(),
                invalid: Some((text.to_owned(), format!("cannot read saved presets: {e}"))),
            },
        }
    }

    /// The text to write into the settings: the invalid text unchanged, else the presets.
    #[must_use]
    pub fn text(&self) -> String {
        if let Some((raw, _)) = &self.invalid {
            return raw.clone();
        }
        if self.list.is_empty() {
            return String::new();
        }
        serde_json::to_string(&File {
            version: 1,
            presets: self.list.clone(),
        })
        .unwrap_or_default()
    }

    /// Why the saved text cannot be used, if it cannot.
    #[must_use]
    pub fn problem(&self) -> Option<&str> {
        self.invalid.as_ref().map(|(_, why)| why.as_str())
    }

    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.list.iter().map(|p| p.name.as_str()).collect()
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Saved> {
        self.list.iter().find(|p| p.name == name)
    }

    /// Stores a preset under its name (replacing one of that name). Refused while the saved text
    /// is invalid and for a name of a built-in preset or an empty name.
    pub fn save(&mut self, p: Saved) -> Result<(), String> {
        if let Some((_, why)) = &self.invalid {
            return Err(why.clone());
        }
        let name = p.name.trim().to_owned();
        if name.is_empty() {
            return Err("a saved preset needs a name".into());
        }
        if BUILTIN.contains(&name.as_str()) {
            return Err(format!("{name} is a built-in preset"));
        }
        let p = Saved { name, ..p };
        match self.list.iter_mut().find(|x| x.name == p.name) {
            Some(x) => *x = p,
            None => self.list.push(p),
        }
        Ok(())
    }

    /// Removes a preset by name.
    pub fn remove(&mut self, name: &str) {
        if self.invalid.is_none() {
            self.list.retain(|p| p.name != name);
        }
    }
}

impl SavedPresets {
    /// The explicit Reset: drops the text that could not be read (and all presets).
    pub fn reset(&mut self) {
        *self = SavedPresets::default();
    }
}
