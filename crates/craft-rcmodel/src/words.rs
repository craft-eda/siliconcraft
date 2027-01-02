//! The fixed words of the format, once for the reader and the writer.

use crate::content::{Class, Cover, Direction, Quantity, Role, Sizes, Wall, Why};

/// Something that a file writes as one of a few words.
pub(crate) trait Word: Copy + PartialEq + 'static {
    /// The words.
    const ALL: &'static [(&'static str, Self)];

    fn of(word: &str) -> Option<Self> {
        let found = Self::ALL.iter().find(|(w, _)| *w == word);
        found.map(|(_, v)| *v)
    }

    fn word(self) -> &'static str {
        let found = Self::ALL.iter().find(|(_, v)| *v == self);
        found.map_or("", |(w, _)| w)
    }
}

impl Word for Class {
    const ALL: &'static [(&'static str, Self)] = &[
        ("measured", Self::Measured),
        ("stated", Self::Stated),
        ("derived", Self::Derived),
        ("assumed", Self::Assumed),
    ];
}

impl Word for Role {
    const ALL: &'static [(&'static str, Self)] = &[
        ("routing", Self::Routing),
        ("local", Self::Local),
        ("plate", Self::Plate),
        ("resistor", Self::Resistor),
        ("contact", Self::Contact),
        ("other", Self::Other),
    ];
}

impl Word for Direction {
    const ALL: &'static [(&'static str, Self)] =
        &[("x", Self::X), ("y", Self::Y), ("both", Self::Both)];
}

impl Word for Sizes {
    const ALL: &'static [(&'static str, Self)] = &[
        ("drawn", Self::Drawn),
        ("silicon", Self::Silicon),
        ("none", Self::None),
    ];
}

impl Word for Quantity {
    const ALL: &'static [(&'static str, Self)] = &[
        ("width", Self::Width),
        ("spacing", Self::Spacing),
        ("thickness", Self::Thickness),
        ("gap", Self::Gap),
        ("facing", Self::Facing),
        ("length", Self::Length),
        ("cover_x", Self::CoverX),
        ("cover_y", Self::CoverY),
        ("shorter", Self::Shorter),
        ("longer", Self::Longer),
    ];
}

impl Word for Cover {
    const ALL: &'static [(&'static str, Self)] = &[("both", Self::Both), ("upper", Self::Upper)];
}

impl Word for Wall {
    const ALL: &'static [(&'static str, Self)] = &[
        ("mirror", Self::Mirror),
        ("open", Self::Open),
        ("ground", Self::Ground),
    ];
}

impl Word for Why {
    const ALL: &'static [(&'static str, Self)] = &[
        ("not converged", Self::NotConverged),
        ("no room", Self::NoRoom),
        ("no metal", Self::NoMetal),
    ];
}
