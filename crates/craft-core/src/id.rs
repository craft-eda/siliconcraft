//! Typed IDs.
//!
//! IDs are `u32` indexes into append-only tables. They are never reused.

/// Re-exports for the expansion of `define_id!`. Not part of the API.
#[doc(hidden)]
pub mod __private {
    #[cfg(feature = "schemars")]
    pub use schemars;
    #[cfg(feature = "serde")]
    pub use serde;

    /// Joins doc comment lines the way the schema derive does.
    #[cfg(feature = "schemars")]
    #[must_use]
    pub fn doc_description(lines: &[&str]) -> String {
        let mut out = String::new();
        for line in lines {
            let line = line.strip_prefix(' ').unwrap_or(line);
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out.trim().to_owned()
    }
}

/// Adds the `serde` impls to an ID when craft-core has the `serde` feature.
///
/// The feature is tested here, in craft-core, and not at the call site, so an ID defined in
/// another crate follows the features of craft-core.
#[doc(hidden)]
#[macro_export]
#[cfg(feature = "serde")]
macro_rules! __define_id_serde {
    ($name:ident) => {
        impl $crate::id::__private::serde::Serialize for $name {
            fn serialize<S>(&self, serializer: S) -> ::core::result::Result<S::Ok, S::Error>
            where
                S: $crate::id::__private::serde::Serializer,
            {
                // Same call as the derive for a newtype struct.
                $crate::id::__private::serde::Serializer::serialize_newtype_struct(
                    serializer,
                    stringify!($name),
                    &self.0,
                )
            }
        }

        impl<'de> $crate::id::__private::serde::Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> ::core::result::Result<Self, D::Error>
            where
                D: $crate::id::__private::serde::Deserializer<'de>,
            {
                use $crate::id::__private::serde::de::{Error, SeqAccess, Visitor};

                struct IdVisitor;

                impl<'de> Visitor<'de> for IdVisitor {
                    type Value = $name;

                    fn expecting(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                        f.write_str(concat!("tuple struct ", stringify!($name)))
                    }

                    fn visit_newtype_struct<D2>(
                        self,
                        deserializer: D2,
                    ) -> ::core::result::Result<$name, D2::Error>
                    where
                        D2: $crate::id::__private::serde::Deserializer<'de>,
                    {
                        <u32 as $crate::id::__private::serde::Deserialize>::deserialize(
                            deserializer,
                        )
                        .map($name)
                    }

                    fn visit_seq<A>(self, mut seq: A) -> ::core::result::Result<$name, A::Error>
                    where
                        A: SeqAccess<'de>,
                    {
                        match seq.next_element::<u32>()? {
                            Some(v) => Ok($name(v)),
                            None => Err(Error::invalid_length(
                                0,
                                &concat!("tuple struct ", stringify!($name), " with 1 element"),
                            )),
                        }
                    }
                }

                deserializer.deserialize_newtype_struct(stringify!($name), IdVisitor)
            }
        }
    };
}

/// No `serde` feature: nothing to add.
#[doc(hidden)]
#[macro_export]
#[cfg(not(feature = "serde"))]
macro_rules! __define_id_serde {
    ($name:ident) => {};
}

/// Adds the `JsonSchema` impl to an ID when craft-core has the `schemars` feature.
#[doc(hidden)]
#[macro_export]
#[cfg(feature = "schemars")]
macro_rules! __define_id_schemars {
    ($name:ident, [$(#[doc = $doc:literal])*]) => {
        impl $crate::id::__private::schemars::JsonSchema for $name {
            fn schema_name() -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed(stringify!($name))
            }

            fn schema_id() -> ::std::borrow::Cow<'static, str> {
                ::std::borrow::Cow::Borrowed(concat!(module_path!(), "::", stringify!($name)))
            }

            fn json_schema(
                generator: &mut $crate::id::__private::schemars::SchemaGenerator,
            ) -> $crate::id::__private::schemars::Schema {
                // Same output as the derive: the `u32` schema plus the doc comment.
                let mut schema =
                    <u32 as $crate::id::__private::schemars::JsonSchema>::json_schema(generator);
                let doc = $crate::id::__private::doc_description(&[$($doc),*]);
                if !doc.is_empty() {
                    schema.insert("description".into(), doc.into());
                }
                schema
            }
        }
    };
}

/// No `schemars` feature: nothing to add.
#[doc(hidden)]
#[macro_export]
#[cfg(not(feature = "schemars"))]
macro_rules! __define_id_schemars {
    ($name:ident, [$(#[doc = $doc:literal])*]) => {};
}

/// Defines a typed `u32` ID with a display prefix, such as `inst#3`.
///
/// Attributes on the ID must be doc comments, which become the schema description.
///
/// With the `serde` feature of craft-core the ID is serialized as its `u32`. With the
/// `schemars` feature it also has a `JsonSchema`. This holds in any crate that uses the
/// macro, which needs no `serde` or `schemars` dependency of its own.
///
/// ```
/// craft_core::define_id!(
///     /// A widget.
///     WidgetId, "widget"
/// );
/// assert_eq!(WidgetId::new(2).to_string(), "widget#2");
/// ```
#[macro_export]
macro_rules! define_id {
    ($(#[doc = $doc:literal])* $name:ident, $prefix:literal) => {
        $(#[doc = $doc])*
        #[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
        #[repr(transparent)]
        pub struct $name(u32);

        $crate::__define_id_serde!($name);
        $crate::__define_id_schemars!($name, [$(#[doc = $doc])*]);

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
    /// Identifies a scope of the scope table of a design: an instance of the logical tree that a
    /// netlist object lies in. `ScopeId::ROOT` (0) is no scope: the object is at the level of
    /// its own module. The scope rows start at 1.
    ScopeId, "scope"
);

impl ScopeId {
    /// No scope: the level of the module itself.
    pub const ROOT: ScopeId = ScopeId::new(0);

    /// True for [`ScopeId::ROOT`].
    #[must_use]
    pub const fn is_root(self) -> bool {
        self.raw() == 0
    }
}

define_id!(
    /// Identifies a pin.
    PinId, "pin"
);
define_id!(
    /// Identifies a port of a module.
    PortId, "port"
);
define_id!(
    /// Identifies a declared bus of a module.
    BusId, "bus"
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
    /// Identifies a routing track pattern.
    TrackId, "track"
);
define_id!(
    /// Identifies an I/O pin.
    IoPinId, "iopin"
);
define_id!(
    /// Identifies a placement or routing blockage.
    BlockageId, "blockage"
);
define_id!(
    /// Identifies a region: a set of rectangles that groups can be bound to.
    RegionId, "region"
);
define_id!(
    /// Identifies a group of instances.
    GroupId, "group"
);
define_id!(
    /// Identifies a route segment.
    SegId, "seg"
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
define_id!(
    /// Identifies a datapath region.
    DpRegionId, "dp_region"
);
define_id!(
    /// Identifies a via instance of the routing.
    ViaId, "via"
);
define_id!(
    /// Identifies a via definition of a design (DEF `VIAS`).
    ViaDefId, "via_def"
);
define_id!(
    /// Identifies a gcell grid pattern (DEF `GCELLGRID`).
    GcellGridId, "gcell_grid"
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
        assert_eq!(TrackId::new(1).to_string(), "track#1");
        assert_eq!(IoPinId::new(2).to_string(), "iopin#2");
        assert_eq!(BlockageId::new(0).to_string(), "blockage#0");
        assert_eq!(RegionId::new(1).to_string(), "region#1");
        assert_eq!(GroupId::new(2).to_string(), "group#2");
        assert_eq!(SegId::new(3).to_string(), "seg#3");
    }

    #[test]
    fn dp_region_id_display() {
        assert_eq!(DpRegionId::new(3).to_string(), "dp_region#3");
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
