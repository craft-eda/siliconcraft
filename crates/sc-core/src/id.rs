//! Typed IDs.
//!
//! IDs are `u32` indexes into append-only tables. They are never reused.

/// Defines a typed `u32` ID with a display prefix, such as `inst#3`.
///
/// ```
/// sc_core::define_id!(
///     /// A widget.
///     WidgetId, "widget"
/// );
/// assert_eq!(WidgetId::new(2).to_string(), "widget#2");
/// ```
#[macro_export]
macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
        #[repr(transparent)]
        pub struct $name(u32);

        impl $name {
            /// Wraps a raw index.
            #[must_use]
            pub const fn new(raw: u32) -> Self {
                Self(raw)
            }

            /// The raw `u32` value.
            #[must_use]
            pub const fn raw(self) -> u32 {
                self.0
            }

            /// The value as a table index.
            #[must_use]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}#{}", $prefix, self.0)
            }
        }
    };
}

define_id!(
    /// Identifies a module.
    ModuleId, "module"
);
define_id!(
    /// Identifies an instance.
    InstId, "inst"
);
define_id!(
    /// Identifies a net.
    NetId, "net"
);
define_id!(
    /// Identifies a pin.
    PinId, "pin"
);
define_id!(
    /// Identifies a library cell.
    LibCellId, "libcell"
);
define_id!(
    /// Identifies an interned name.
    NameId, "name"
);
define_id!(
    /// Identifies an interned hierarchical path.
    PathId, "path"
);
define_id!(
    /// Identifies a placement row.
    RowId, "row"
);
define_id!(
    /// Identifies a cell family in a compiled library.
    FamilyId, "family"
);
define_id!(
    /// Identifies a footprint class in a compiled library.
    FootprintId, "footprint"
);
define_id!(
    /// Identifies a layer in a compiled library.
    LayerId, "layer"
);
define_id!(
    /// Identifies a placement site in a compiled library.
    SiteId, "site"
);

/// The version number of a published design. Every commit, undo and redo publishes a new,
/// strictly higher epoch, so an epoch never names two different contents.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Epoch(pub u64);

/// An ID with a generation tag, for IDs that leave the process.
///
/// A stale ID fails the generation check instead of naming another object.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct GenId<T> {
    /// The ID.
    pub id: T,
    /// The generation it was issued in.
    pub generation: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_display() {
        assert_eq!(InstId::new(3).to_string(), "inst#3");
        assert_eq!(RowId::new(0).to_string(), "row#0");
    }

    #[test]
    fn id_accessors() {
        let id = NetId::new(7);
        assert_eq!(id.raw(), 7);
        assert_eq!(id.index(), 7);
        assert!(NetId::new(1) < NetId::new(2));
    }

    #[test]
    fn gen_id_compares_generation() {
        let a = GenId {
            id: PinId::new(1),
            generation: 0,
        };
        let b = GenId {
            id: PinId::new(1),
            generation: 1,
        };
        assert_ne!(a, b);
        assert_eq!(a, a);
    }
}
