//! A probe of the geometry the extraction sees, for the judgement of models that predict it.
//!
//! [`Probe`] sums, per class of place (a function of the metal and the position, given by the
//! caller), per metal and per table group, the length of wire in um, and per metal the length
//! of wire by the distance in tracks to its nearest neighbour on each side (index 0: none in
//! the window), with the pieces that the extraction cuts. It changes no result. The sums are
//! floats added from several threads in the order the nets finish, so they agree to rounding,
//! not bit for bit, at different thread counts.

use std::sync::Mutex;

/// The metals a probe keeps (from 1).
pub const METALS: usize = 8;
/// The values of the distance in tracks: none, then 1 to 10.
pub const DISTANCES: usize = 11;
/// The table groups of [`crate::Group`].
pub const GROUPS: usize = 5;

/// What a probe sums for one class of place.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassSums {
    /// The length of wire in um per metal (from 1, index `metal - 1`) and group.
    pub length: [[f64; GROUPS]; METALS],
    /// The length of wire in um per metal and distance in tracks to the nearest neighbour, for
    /// the two sides of a wire (one wire piece counts its length once per side).
    pub side: [[f64; DISTANCES]; METALS],
    /// The capacitance in fF per metal, group and column (0 fringe, 1 coupling) of the pieces.
    pub cap: [[[f64; 2]; GROUPS]; METALS],
}

impl Default for ClassSums {
    fn default() -> Self {
        Self {
            length: [[0.0; GROUPS]; METALS],
            side: [[0.0; DISTANCES]; METALS],
            cap: [[[0.0; 2]; GROUPS]; METALS],
        }
    }
}

impl ClassSums {
    /// Adds `other`.
    pub fn add(&mut self, other: &ClassSums) {
        for m in 0..METALS {
            for g in 0..GROUPS {
                self.length[m][g] += other.length[m][g];
            }
            for k in 0..DISTANCES {
                self.side[m][k] += other.side[m][k];
            }
            for g in 0..GROUPS {
                for col in 0..2 {
                    self.cap[m][g][col] += other.cap[m][g][col];
                }
            }
        }
    }
}

/// The function that gives the class of a place: the metal (from 1) and the position of the
/// middle of a piece in database units.
pub type ClassOf<'a> = dyn Fn(u8, i64, i64) -> usize + Sync + 'a;

/// The probe: the class function and the sums per class.
pub struct Probe<'a> {
    /// The class of a place.
    pub class_of: &'a ClassOf<'a>,
    /// The sums, one entry per class.
    pub classes: Mutex<Vec<ClassSums>>,
}

impl<'a> Probe<'a> {
    /// A probe of `classes` classes.
    #[must_use]
    pub fn new(classes: usize, class_of: &'a ClassOf<'a>) -> Self {
        Self {
            class_of,
            classes: Mutex::new(vec![ClassSums::default(); classes]),
        }
    }

    /// Adds the sums of one net.
    pub(crate) fn merge(&self, local: &[ClassSums]) {
        if let Ok(mut all) = self.classes.lock() {
            for (a, l) in all.iter_mut().zip(local) {
                a.add(l);
            }
        }
    }

    /// The sums, one entry per class.
    #[must_use]
    pub fn into_sums(self) -> Vec<ClassSums> {
        self.classes.into_inner().unwrap_or_default()
    }
}
