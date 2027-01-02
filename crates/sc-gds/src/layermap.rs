//! The layer map: which stream layer and datatype each LEF layer and purpose is written on.
//!
//! The published form is the `KLayout` technology file, in the `lefdef` reader options: the
//! `layer-map` string `layer_map('name : layer/datatype';...)` names every stream layer, and
//! the suffix elements say how the name of a LEF layer is extended for each purpose (the
//! files of the OpenROAD-flow-scripts platforms: `met1` plus `.drawing` for wires, `.pin` for
//! pins, `.label` for labels on sky130, and `M1` plus no suffix, `.PIN`, `.LABEL` on ASAP7). A
//! layer is looked up as its LEF name plus the suffix of the purpose; the datatype is the one the
//! map gives for that name, never a default.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;

use crate::codes::{GDS0001, GDS0002, GDS0003, GDS0004};
use crate::constructs::CONSTRUCTS;
use craft_format::ReadResult;
use craft_format::coverage::{Support, lookup};

/// What a shape on a LEF layer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Wire metal of routing and special wiring.
    Wire,
    /// A shape of a via: its cut and its enclosing metal.
    Via,
    /// A pin shape of an I/O pin.
    Pin,
    /// The text label of a pin.
    Label,
    /// Wire metal of special wiring (supply nets).
    SpecialWire,
    /// A shape of a via of special wiring.
    SpecialVia,
    /// A pin shape of an I/O pin on a supply net.
    SpecialPin,
}

impl Purpose {
    /// The name in a message.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Purpose::Wire => "wire",
            Purpose::Via => "via",
            Purpose::Pin => "pin",
            Purpose::Label => "label",
            Purpose::SpecialWire => "special wire",
            Purpose::SpecialVia => "special via",
            Purpose::SpecialPin => "special pin",
        }
    }

    /// The elements of `lefdef` that give the suffix of the purpose.
    fn elements(self) -> &'static [&'static str] {
        match self {
            Purpose::Wire => &["routing-suffix", "routing-suffix-string"],
            Purpose::SpecialWire => &["special-routing-suffix-string"],
            Purpose::Via => &["via-geometry-suffix"],
            Purpose::SpecialVia => &["special-via_geometry-suffix-string"],
            Purpose::Pin => &["pins-suffix"],
            Purpose::SpecialPin => &["special-pins-suffix-string"],
            Purpose::Label => &["labels-suffix"],
        }
    }

    /// The purpose whose suffix stands in when the file has no element for this one. A platform
    /// file that gives one suffix for wires, vias or pins (the ASAP7 file has no special
    /// suffix, the sky130 file has only the special via and pin ones) uses it for both.
    fn stand_in(self) -> Option<Purpose> {
        match self {
            Purpose::SpecialWire => Some(Purpose::Wire),
            Purpose::Via => Some(Purpose::SpecialVia),
            Purpose::SpecialVia => Some(Purpose::Via),
            Purpose::Pin => Some(Purpose::SpecialPin),
            Purpose::SpecialPin => Some(Purpose::Pin),
            Purpose::Wire | Purpose::Label => None,
        }
    }

    /// Every purpose, in the order of the discriminants.
    pub const ALL: [Purpose; 7] = [
        Purpose::Wire,
        Purpose::Via,
        Purpose::Pin,
        Purpose::Label,
        Purpose::SpecialWire,
        Purpose::SpecialVia,
        Purpose::SpecialPin,
    ];
}

/// The largest layer or datatype: the stream stores them as signed two-byte integers.
pub const MAX_LAYER: u16 = 32767;

/// A stream layer and datatype.
pub type LayerType = (u16, u16);

/// A read layer map.
#[derive(Clone, Debug)]
pub struct LayerMap {
    dbu_um: f64,
    /// The suffix of each purpose, `None` when the file has no element for it.
    suffix: [Option<String>; 7],
    entries: BTreeMap<String, LayerType>,
    outline: Option<LayerType>,
}

impl LayerMap {
    /// The database unit of the file in microns.
    #[must_use]
    pub fn dbu_um(&self) -> f64 {
        self.dbu_um
    }

    /// The layer of the die outline, when the file names one (`cell-outline-layer`).
    #[must_use]
    pub fn outline(&self) -> Option<LayerType> {
        self.outline
    }

    /// The number of named layers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the map names no layer.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The stream layer and datatype of the LEF layer `layer` for `purpose`.
    ///
    /// # Errors
    ///
    /// `GDS0004` when the file has no suffix element for the purpose or the extended name is not
    /// in the map.
    pub fn lookup(&self, layer: &str, purpose: Purpose) -> Result<LayerType, Diagnostic> {
        let Some(suffix) = &self.suffix[purpose as usize] else {
            if let Some(other) = purpose.stand_in() {
                return self.lookup_given(layer, other);
            }
            return Err(Diagnostic::new(
                GDS0004,
                format!(
                    "the layer map has none of the elements {} for the suffix of the {} purpose, needed for layer `{layer}`",
                    Purpose::elements(purpose).join(", "),
                    purpose.name()
                ),
            ));
        };
        self.entry(layer, purpose, suffix)
    }

    /// The lookup of the stand-in purpose, which must have its own element.
    fn lookup_given(&self, layer: &str, purpose: Purpose) -> Result<LayerType, Diagnostic> {
        match &self.suffix[purpose as usize] {
            Some(suffix) => self.entry(layer, purpose, suffix),
            None => Err(Diagnostic::new(
                GDS0004,
                format!(
                    "the layer map has none of the elements {} for the suffix of the {} purpose, needed for layer `{layer}`",
                    Purpose::elements(purpose).join(", "),
                    purpose.name()
                ),
            )),
        }
    }

    fn entry(&self, layer: &str, purpose: Purpose, suffix: &str) -> Result<LayerType, Diagnostic> {
        let name = format!("{layer}{suffix}");
        self.entries.get(&name).copied().ok_or_else(|| {
            Diagnostic::new(
                GDS0004,
                format!(
                    "the layer map has no entry `{name}` for layer `{layer}`, purpose {}",
                    purpose.name()
                ),
            )
        })
    }
}

fn bad(file: &str, what: impl std::fmt::Display) -> Vec<Diagnostic> {
    vec![Diagnostic::new(GDS0001, format!("{file}: {what}"))]
}

/// Parses the `layer_map(...)` string.
fn parse_layer_map(text: &str) -> Result<BTreeMap<String, LayerType>, String> {
    let t = text.trim();
    let inner = t
        .strip_prefix("layer_map(")
        .and_then(|r| r.strip_suffix(')'))
        .ok_or_else(|| {
            format!(
                "the layer-map string `{}` is not `layer_map(...)`",
                abbrev(t)
            )
        })?;
    let mut out = BTreeMap::new();
    if inner.trim().is_empty() {
        return Ok(out);
    }
    for item in inner.split(';') {
        let item = item.trim();
        let body = item
            .strip_prefix('\'')
            .and_then(|r| r.strip_suffix('\''))
            .ok_or_else(|| format!("layer-map entry `{}` is not quoted", abbrev(item)))?;
        let (name, ld) = body
            .rsplit_once(':')
            .ok_or_else(|| format!("layer-map entry `{}` has no `:`", abbrev(item)))?;
        let (l, d) = ld.split_once('/').ok_or_else(|| {
            format!(
                "layer-map entry `{}` is not `name : layer/datatype`",
                abbrev(item)
            )
        })?;
        let num = |s: &str| {
            s.trim()
                .parse::<u16>()
                .ok()
                .filter(|v| *v <= MAX_LAYER)
                .ok_or_else(|| {
                    format!(
                        "layer-map entry `{}` has a layer or datatype outside 0 to {MAX_LAYER}",
                        abbrev(item)
                    )
                })
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(format!("layer-map entry `{}` has no name", abbrev(item)));
        }
        if out.insert(name.to_owned(), (num(l)?, num(d)?)).is_some() {
            return Err(format!("layer-map name `{name}` is mapped twice"));
        }
    }
    Ok(out)
}

fn abbrev(s: &str) -> String {
    s.chars().take(60).collect()
}

/// The elements of a file, sorted into what is used, ignored and unknown.
#[derive(Default)]
struct Classes {
    ignored: Vec<String>,
    unknown: Vec<String>,
}

impl Classes {
    /// True when the construct table says the reader uses the element.
    fn used(&mut self, ctx: &str, name: &str) -> bool {
        match lookup(CONSTRUCTS, ctx, name).map(|c| c.support) {
            Some(Support::Supported) => true,
            Some(Support::Ignored | Support::Warned) => {
                self.ignored.push(format!("{ctx}/{name}"));
                false
            }
            Some(Support::Error) | None => {
                self.unknown.push(format!("{ctx}/{name}"));
                false
            }
        }
    }

    /// The one supported child of `parent` named by the table, with the others classified.
    fn only_child<'a, 'b>(
        &mut self,
        parent: roxmltree::Node<'a, 'b>,
        ctx: &str,
        file: &str,
    ) -> Result<Option<roxmltree::Node<'a, 'b>>, Vec<Diagnostic>> {
        let mut found = None;
        for c in parent.children().filter(roxmltree::Node::is_element) {
            if self.used(ctx, c.tag_name().name()) && found.replace(c).is_some() {
                return Err(bad(
                    file,
                    format!("`{}` is given twice", c.tag_name().name()),
                ));
            }
        }
        Ok(found)
    }
}

/// What the `lefdef` element gives.
struct Values {
    layer_map: String,
    dbu_um: f64,
    suffix: [Option<String>; 7],
    outline: Option<String>,
}

fn lefdef_values(
    lefdef: roxmltree::Node,
    classes: &mut Classes,
    file: &str,
) -> Result<Values, Vec<Diagnostic>> {
    let mut layer_map = None;
    let mut dbu = None;
    let mut suffix: [Option<String>; 7] = Default::default();
    let mut outline = None;
    for c in lefdef.children().filter(roxmltree::Node::is_element) {
        let name = c.tag_name().name();
        if !classes.used("lefdef", name) {
            continue;
        }
        let value = c.text().unwrap_or("").trim().to_owned();
        let twice = || bad(file, format!("`{name}` is given twice in `lefdef`"));
        match name {
            "layer-map" => {
                if layer_map.replace(value).is_some() {
                    return Err(twice());
                }
            }
            "dbu" => {
                let v: f64 = value
                    .parse()
                    .ok()
                    .filter(|v: &f64| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| {
                        bad(file, format!("`dbu` is `{value}`, not a positive number"))
                    })?;
                if dbu.replace(v).is_some() {
                    return Err(twice());
                }
            }
            "cell-outline-layer" => {
                if outline.replace(value).is_some() {
                    return Err(twice());
                }
            }
            _ => {
                for p in Purpose::ALL {
                    if p.elements().contains(&name) {
                        let slot = &mut suffix[p as usize];
                        if slot.is_some() {
                            return Err(twice());
                        }
                        *slot = Some(value.clone());
                    }
                }
            }
        }
    }
    if !classes.unknown.is_empty() {
        return Err(unknown_diags(&classes.unknown));
    }
    Ok(Values {
        layer_map: layer_map.ok_or_else(|| bad(file, "`lefdef` has no `layer-map`"))?,
        dbu_um: dbu.ok_or_else(|| bad(file, "`lefdef` has no `dbu`"))?,
        suffix,
        outline,
    })
}

/// Reads a `KLayout` technology file for its layer map.
///
/// The notes are one `GDS0003` that lists the ignored elements.
///
/// # Errors
///
/// `GDS0001` for a file that is not a technology file with a `layer-map` string and a `dbu`, or
/// has an element twice, `GDS0002` for an element the construct table does not list (all of
/// them), `GDS0004` for a `cell-outline-layer` that the map does not name.
pub fn read(text: &str, file: &str) -> ReadResult<LayerMap> {
    let doc = roxmltree::Document::parse(text).map_err(|e| bad(file, e))?;
    let root = doc.root_element();
    if root.tag_name().name() != "technology" {
        return Err(bad(file, "the root element is not `technology`"));
    }
    let mut classes = Classes::default();
    let reader = classes.only_child(root, "technology", file)?;
    let lefdef = match reader {
        Some(r) => classes.only_child(r, "reader-options", file)?,
        None => None,
    };
    let Some(lefdef) = lefdef else {
        if !classes.unknown.is_empty() {
            return Err(unknown_diags(&classes.unknown));
        }
        return Err(bad(file, "no `technology/reader-options/lefdef` element"));
    };
    let v = lefdef_values(lefdef, &mut classes, file)?;
    let entries = parse_layer_map(&v.layer_map).map_err(|m| bad(file, m))?;
    let outline = match v.outline {
        None => None,
        Some(n) => Some(*entries.get(&n).ok_or_else(|| {
            vec![Diagnostic::new(
                GDS0004,
                format!("{file}: the `cell-outline-layer` `{n}` is not in the layer map"),
            )]
        })?),
    };
    let mut notes = Vec::new();
    if !classes.ignored.is_empty() {
        classes.ignored.sort();
        notes.push(Diagnostic::new(
            GDS0003,
            format!(
                "{file}: ignored {} elements that carry no layer map data: {}",
                classes.ignored.len(),
                classes.ignored.join(", ")
            ),
        ));
    }
    Ok((
        LayerMap {
            dbu_um: v.dbu_um,
            suffix: v.suffix,
            entries,
            outline,
        },
        notes,
    ))
}

fn unknown_diags(unknown: &[String]) -> Vec<Diagnostic> {
    let mut u = unknown.to_vec();
    u.sort();
    u.dedup();
    u.into_iter()
        .map(|n| {
            Diagnostic::new(
                GDS0002,
                format!("element `{n}` of the layer map file is not in the construct table"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINI: &str = r"<technology><reader-options><lefdef>
        <layer-map>layer_map('m1 : 1/0';'m1.pin : 1/16';'m1.label : 1/5';'v1 : 2/0';'OUT : 9/0')</layer-map>
        <dbu>0.001</dbu><routing-suffix/><via-geometry-suffix/>
        <pins-suffix>.pin</pins-suffix><labels-suffix>.label</labels-suffix>
        <cell-outline-layer>OUT</cell-outline-layer>
        <produce-pins>true</produce-pins>
        </lefdef></reader-options></technology>";

    #[test]
    fn a_small_map_resolves_each_purpose_by_its_suffix() {
        let (m, notes) = read(MINI, "t.lyt").unwrap();
        assert_eq!(m.lookup("m1", Purpose::Wire).unwrap(), (1, 0));
        assert_eq!(m.lookup("m1", Purpose::Pin).unwrap(), (1, 16));
        assert_eq!(m.lookup("m1", Purpose::Label).unwrap(), (1, 5));
        assert_eq!(m.lookup("v1", Purpose::Via).unwrap(), (2, 0));
        assert_eq!(m.outline(), Some((9, 0)));
        assert_eq!(m.dbu_um(), 0.001);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].code().as_str(), "GDS0003");
        let e = m.lookup("v1", Purpose::Pin).unwrap_err();
        assert_eq!(e.code().as_str(), "GDS0004");
        assert!(e.message.contains("`v1.pin`"), "{}", e.message);
    }

    #[test]
    fn special_purposes_have_their_own_suffix_and_stand_in_for_each_other() {
        let t = r"<technology><reader-options><lefdef>
            <layer-map>layer_map('m1.w : 1/1';'m1.sw : 1/2';'m1.p : 1/3';'m1.sp : 1/4';'m1.v : 1/5';'m1.sv : 1/6';'m1.l : 1/7')</layer-map>
            <dbu>0.001</dbu>
            <routing-suffix>.w</routing-suffix><special-routing-suffix-string>.sw</special-routing-suffix-string>
            <pins-suffix>.p</pins-suffix><special-pins-suffix-string>.sp</special-pins-suffix-string>
            <via-geometry-suffix>.v</via-geometry-suffix><special-via_geometry-suffix-string>.sv</special-via_geometry-suffix-string>
            <labels-suffix>.l</labels-suffix>
            </lefdef></reader-options></technology>";
        let (m, _) = read(t, "t.lyt").unwrap();
        let at = |p| m.lookup("m1", p).unwrap().1;
        assert_eq!(
            [
                at(Purpose::Wire),
                at(Purpose::SpecialWire),
                at(Purpose::Pin),
                at(Purpose::SpecialPin),
                at(Purpose::Via),
                at(Purpose::SpecialVia),
                at(Purpose::Label)
            ],
            [1, 2, 3, 4, 5, 6, 7]
        );
        // Without the special elements the plain ones stand in; without the plain pin or via
        // element the special one does.
        let t = t
            .replace(
                "<special-routing-suffix-string>.sw</special-routing-suffix-string>",
                "",
            )
            .replace("<pins-suffix>.p</pins-suffix>", "")
            .replace("<via-geometry-suffix>.v</via-geometry-suffix>", "");
        let (m, _) = read(&t, "t.lyt").unwrap();
        let at = |p| m.lookup("m1", p).unwrap().1;
        assert_eq!(at(Purpose::SpecialWire), 1);
        assert_eq!((at(Purpose::Pin), at(Purpose::SpecialPin)), (4, 4));
        assert_eq!((at(Purpose::Via), at(Purpose::SpecialVia)), (6, 6));
        // A purpose with no element and no stand-in is an error.
        let t = t.replace("<labels-suffix>.l</labels-suffix>", "");
        let (m, _) = read(&t, "t.lyt").unwrap();
        assert_eq!(
            m.lookup("m1", Purpose::Label).unwrap_err().code().as_str(),
            "GDS0004"
        );
    }

    #[test]
    fn a_layer_or_datatype_above_32767_is_refused() {
        for bad in ["'m1 : 32768/0'", "'m1 : 1/40000'", "'m1 : 1/65536'"] {
            let t = MINI.replace("'m1 : 1/0'", bad);
            let e = read(&t, "t.lyt").unwrap_err();
            assert_eq!(e[0].code().as_str(), "GDS0001", "{bad}");
            assert!(e[0].message.contains("0 to 32767"), "{}", e[0].message);
        }
        let ok = MINI.replace("'m1 : 1/0'", "'m1 : 32767/32767'");
        assert_eq!(
            read(&ok, "t.lyt")
                .unwrap()
                .0
                .lookup("m1", Purpose::Wire)
                .unwrap(),
            (32767, 32767)
        );
    }

    #[test]
    fn an_unknown_element_is_an_error_with_its_name() {
        let t = MINI.replace("<produce-pins>", "<made-up>x</made-up><produce-pins>");
        let e = read(&t, "t.lyt").unwrap_err();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code().as_str(), "GDS0002");
        assert!(e[0].message.contains("lefdef/made-up"), "{}", e[0].message);
    }

    #[test]
    fn bad_entries_and_a_missing_dbu_are_reported() {
        let t = MINI.replace("'m1 : 1/0'", "'m1 : 1/70000'");
        let e = read(&t, "t.lyt").unwrap_err();
        assert_eq!(e[0].code().as_str(), "GDS0001");
        let t = MINI.replace("<dbu>0.001</dbu>", "");
        assert!(
            read(&t, "t.lyt").unwrap_err()[0]
                .message
                .contains("no `dbu`")
        );
        let t = MINI.replace("<cell-outline-layer>OUT", "<cell-outline-layer>NOPE");
        assert_eq!(read(&t, "t.lyt").unwrap_err()[0].code().as_str(), "GDS0004");
        assert_eq!(
            read("<a/>", "t.lyt").unwrap_err()[0].code().as_str(),
            "GDS0001"
        );
        assert_eq!(
            read("not xml", "t.lyt").unwrap_err()[0].code().as_str(),
            "GDS0001"
        );
    }
}
