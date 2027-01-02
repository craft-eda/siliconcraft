//! Every path a value names: a `serde` serializer that collects the `HierPath`s of a value.
//!
//! The record is a large tree of types of `sc-upf` that hold paths in many fields. Collecting
//! them by serializing the value means a new field with a path is covered without a change
//! here. `HierPath` serializes as a newtype struct of its flat text with the struct name
//! `HierPath` (`craft_core::hier_name`); every other text is ignored.

use craft_core::hier_name::{Form, HierPath};
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
};

/// The paths of `value`, in the order of its encoding (repeats kept).
pub(crate) fn collect(value: &impl Serialize) -> Vec<HierPath> {
    let mut out = Vec::new();
    // The serializer never fails: its error type only exists to satisfy the trait.
    let _ = value.serialize(Collect {
        out: &mut out,
        in_path: false,
    });
    out
}

struct Collect<'a> {
    out: &'a mut Vec<HierPath>,
    /// Inside a `HierPath`: the text is the flat form of the path.
    in_path: bool,
}

#[derive(Debug)]
pub(crate) struct Never;

impl std::fmt::Display for Never {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the collector does not fail")
    }
}

impl std::error::Error for Never {}

impl ser::Error for Never {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        Never
    }
}

impl Collect<'_> {
    fn sub(&mut self) -> Collect<'_> {
        Collect {
            out: self.out,
            in_path: false,
        }
    }
}

type R = Result<(), Never>;

impl<'a> ser::Serializer for Collect<'a> {
    type Ok = ();
    type Error = Never;
    type SerializeSeq = Collect<'a>;
    type SerializeTuple = Collect<'a>;
    type SerializeTupleStruct = Collect<'a>;
    type SerializeTupleVariant = Collect<'a>;
    type SerializeMap = Collect<'a>;
    type SerializeStruct = Collect<'a>;
    type SerializeStructVariant = Collect<'a>;

    fn serialize_bool(self, _: bool) -> R {
        Ok(())
    }
    fn serialize_i8(self, _: i8) -> R {
        Ok(())
    }
    fn serialize_i16(self, _: i16) -> R {
        Ok(())
    }
    fn serialize_i32(self, _: i32) -> R {
        Ok(())
    }
    fn serialize_i64(self, _: i64) -> R {
        Ok(())
    }
    fn serialize_u8(self, _: u8) -> R {
        Ok(())
    }
    fn serialize_u16(self, _: u16) -> R {
        Ok(())
    }
    fn serialize_u32(self, _: u32) -> R {
        Ok(())
    }
    fn serialize_u64(self, _: u64) -> R {
        Ok(())
    }
    fn serialize_f32(self, _: f32) -> R {
        Ok(())
    }
    fn serialize_f64(self, _: f64) -> R {
        Ok(())
    }
    fn serialize_char(self, _: char) -> R {
        Ok(())
    }
    fn serialize_str(self, s: &str) -> R {
        if self.in_path
            && let Ok(p) = HierPath::parse(Form::Flat, s)
        {
            self.out.push(p);
        }
        Ok(())
    }
    fn serialize_bytes(self, _: &[u8]) -> R {
        Ok(())
    }
    fn serialize_none(self) -> R {
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(self, v: &T) -> R {
        v.serialize(self)
    }
    fn serialize_unit(self) -> R {
        Ok(())
    }
    fn serialize_unit_struct(self, _: &'static str) -> R {
        Ok(())
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> R {
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(self, name: &'static str, v: &T) -> R {
        let in_path = name == "HierPath";
        v.serialize(Collect {
            out: self.out,
            in_path,
        })
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        v: &T,
    ) -> R {
        v.serialize(self)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_tuple(self, _: usize) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, Never> {
        Ok(self)
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, Never> {
        Ok(self)
    }
}

impl SerializeSeq for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeTuple for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeTupleStruct for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeTupleVariant for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeMap for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, k: &T) -> R {
        k.serialize(self.sub())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeStruct for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &'static str, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}

impl SerializeStructVariant for Collect<'_> {
    type Ok = ();
    type Error = Never;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, _: &'static str, v: &T) -> R {
        v.serialize(self.sub())
    }
    fn end(self) -> R {
        Ok(())
    }
}
