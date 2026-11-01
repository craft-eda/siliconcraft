//! Session and view identities. Structural ordering never means freshness.

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Opaque identity of a running session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub [u8; 16]);

impl Serialize for SessionId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(32);
        for byte in self.0 {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 15)]));
        }
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for SessionId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let nibble = |byte| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        };
        let invalid = || {
            de::Error::custom("session must contain exactly 32 lowercase hexadecimal characters")
        };
        if text.len() != 32 {
            return Err(invalid());
        }
        let mut bytes = [0; 16];
        for (output, pair) in bytes
            .iter_mut()
            .zip(text.as_bytes().as_chunks::<2>().0.iter())
        {
            *output = (nibble(pair[0]).ok_or_else(invalid)? << 4)
                | nibble(pair[1]).ok_or_else(invalid)?;
        }
        Ok(Self(bytes))
    }
}

/// Complete identity of a canonical (revision zero) or complete provisional view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewKey {
    pub session: SessionId,
    pub design: u64,
    pub generation: u32,
    pub epoch: u64,
    pub revision: u64,
}

/// Database table kind. Zero is reserved for nonselectable aggregate records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ObjectKind {
    Module = 1,
    Instance = 2,
    Net = 3,
    Pin = 4,
    Row = 5,
    Track = 6,
    IoPin = 7,
    Port = 8,
    Region = 9,
    Group = 10,
    Blockage = 11,
    Segment = 12,
    Bus = 13,
    DpRegion = 14,
}

impl ObjectKind {
    #[must_use]
    pub const fn tag(self) -> u8 {
        self as u8
    }
}

/// An object is meaningful only together with its enclosing view key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectId {
    pub kind: ObjectKind,
    pub raw: u32,
}

/// A selectable object paired with its complete identity scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRef {
    pub key: ViewKey,
    pub object: ObjectId,
}

/// Request identity within one connection. Zero is reserved for notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RequestId(pub u64);

/// Opaque identity of a server-held view lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LeaseId(pub u64);

/// Exact logical command authority, independent of geometry identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandStateKey {
    pub view: ViewKey,
    pub revision: u64,
}
