//! The interconnect model file: what a process is, and the patterns that a field solver found for it.
//!
//! [`Kit::read`] reads and checks a file, [`Kit::write`] gives its one text. The crate has no other
//! format, no design and no solver, and depends on nothing of the tools that use it, so that they can
//! share it file by file.

mod at;
#[cfg(test)]
mod bounds_tests;
mod check;
pub mod content;
mod fault;
mod json;
mod read;
mod read_record;
pub mod rule;
mod steps;
mod words;
mod write;

use std::cell::Cell;
use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

pub use crate::content::Content;
pub use crate::fault::{
    CODES, Code, Fault, RCM0101, RCM0102, RCM0103, RCM0104, RCM0105, RCM0106, RCM0107, RCM0108,
    RCM0109, RCM0201, RCM0202, RCM0203, Severity,
};
pub use crate::json::{Json, Limits, Numbers};

/// A file that was read and checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Kit {
    content: Content,
    notes: Vec<Fault>,
}

impl Kit {
    /// Reads a file.
    ///
    /// # Errors
    ///
    /// All that is wrong with it. A record that cannot be used is no reason to refuse the file; see
    /// [`Self::notes`].
    pub fn read(bytes: &[u8], limits: &Limits) -> Result<Self, Vec<Fault>> {
        let tree = json::parse(bytes, limits).map_err(|f| vec![f])?;
        let notes = at::Notes::new(*limits);
        let content = read::content(&at::At {
            notes: &notes,
            place: String::new(),
            value: &tree,
        });
        drop(tree);
        let mut faults = notes.take();
        let content = content.filter(|_| !read::refuses(&faults));
        let Some(content) = content else {
            return Err(faults);
        };
        faults.extend(check::content(&content, limits));
        if read::refuses(&faults) {
            return Err(faults);
        }
        Ok(Self::with(content, faults))
    }

    /// Takes the content that a tool has made.
    ///
    /// # Errors
    ///
    /// All that the reader would refuse, and every record that it would leave out.
    pub fn new(content: Content) -> Result<Self, Vec<Fault>> {
        let limits = Limits::default();
        let mut faults = check::content(&content, &limits);
        let terms = Cell::new(limits.terms);
        for (name, set) in &content.capacitance {
            for r in &set.patterns {
                let place = format!("capacitance.{name}.patterns.{}", r.pattern);
                if let Some(text) = check::too_much(r, &limits, &terms) {
                    faults.push(Fault::new(RCM0102, &place, text));
                    continue;
                }
                let wrong = check::record(r).into_iter();
                faults.extend(wrong.map(|t| Fault::new(RCM0201, &place, t)));
            }
        }
        if faults.is_empty() {
            Ok(Self::with(content, faults))
        } else {
            Err(faults)
        }
    }

    /// Adds what is known about the corners.
    fn with(content: Content, mut notes: Vec<Fault>) -> Self {
        // Corners share sets, and each hash goes through a whole one.
        let mut known = BTreeMap::new();
        for (name, corner) in &content.corners {
            if !fits(&content, corner, &mut known) {
                let place = format!("corners.{name}");
                let text = "`solved_for` is not that of its geometry, its patterns and the set that these are like";
                notes.push(Fault::new(RCM0202, &place, text));
            }
        }
        if let Some(why) = &content.incomplete {
            notes.push(Fault::new(RCM0203, "incomplete", why.clone()));
        }
        Self { content, notes }
    }

    /// The content. Records that cannot be used are not in it.
    #[must_use]
    pub fn content(&self) -> &Content {
        &self.content
    }

    /// What was found that is no reason to refuse the file.
    #[must_use]
    pub fn notes(&self) -> &[Fault] {
        &self.notes
    }

    /// The one text of the content.
    #[must_use]
    pub fn write(&self) -> String {
        write::content(&self.content).to_text()
    }
}

/// The digest over what the shapes of patterns take from a set of geometry. `None` when there is no such set.
#[must_use]
pub fn solved_for(content: &Content, geometry: &str) -> Option<String> {
    let g = write::Geometry::new(&content.geometry, geometry)?;
    let text = write::solved_for(&content.layers, &content.vias, &g).to_compact();
    let hex = |b: &u8| format!("{b:02x}");
    Some(Sha256::digest(text.as_bytes()).iter().map(hex).collect())
}

/// Whether the patterns of a corner were solved for its geometry. `known` keeps the hash of each set of geometry.
fn fits<'a>(
    c: &'a Content,
    corner: &'a content::Corner,
    known: &mut BTreeMap<&'a str, Option<String>>,
) -> bool {
    let mut hash = |set: &'a str| {
        let found = known.entry(set).or_insert_with(|| solved_for(c, set));
        found.clone()
    };
    let wanted = hash(&corner.geometry);
    let set = content::find(&c.capacitance, &corner.capacitance);
    let mut same = |s: &'a content::CapacitanceSet| {
        wanted.as_ref() == Some(&s.solved_for) && hash(&s.geometry) == wanted
    };
    set.is_some_and(|s| {
        let other = s.like.as_ref().map(|l| content::find(&c.capacitance, l));
        same(s) && other.is_none_or(|o| o.is_some_and(&mut same))
    })
}
