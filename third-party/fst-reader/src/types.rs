// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// In-memory types of the FST format.

/// The longest name of a scope or variable (the standard says 512; some tools write more).
pub(crate) const NAME_MAX: usize = 65536;
/// The longest attribute string.
pub(crate) const ATTRIBUTE_MAX: usize = 65536 + 4096;

/// The type of a block of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockType {
    Header,
    VcData,
    Blackout,
    Geometry,
    Hierarchy,
    VcDataDynamicAlias,
    HierarchyLz4,
    HierarchyLz4Duo,
    VcDataDynamicAlias2,
    GZipWrapper,
    Skip,
}

impl BlockType {
    pub(crate) fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Header,
            1 => Self::VcData,
            2 => Self::Blackout,
            3 => Self::Geometry,
            4 => Self::Hierarchy,
            5 => Self::VcDataDynamicAlias,
            6 => Self::HierarchyLz4,
            7 => Self::HierarchyLz4Duo,
            8 => Self::VcDataDynamicAlias2,
            254 => Self::GZipWrapper,
            255 => Self::Skip,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DataSectionKind {
    Standard,
    DynamicAlias,
    DynamicAlias2,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum HierarchyCompression {
    ZLib,
    Lz4,
    Lz4Duo,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum PackType {
    Lz4,
    FastLz,
    Zlib,
}

impl PackType {
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            b'4' => Self::Lz4,
            b'F' => Self::FastLz,
            _ => Self::Zlib,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FloatEndian {
    Little,
    Big,
}

/// What a variable of the hierarchy holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FstVarKind {
    /// A bit vector of the given length.
    Bits,
    /// A real.
    Real,
    /// A string.
    Text,
    /// An event.
    Event,
    /// A port of extended VCD: its length is the length written in the hierarchy, which is
    /// not the length of its signal, and the reader does not read its values.
    Port,
}

/// One item of the hierarchy, in file order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FstHierarchyEntry {
    /// A scope opens.
    Scope {
        /// The name as the file spells it.
        name: String,
    },
    /// The scope that opened last closes.
    UpScope,
    /// A variable.
    Var {
        /// What it holds.
        kind: FstVarKind,
        /// The name as the file spells it (with its index, if any).
        name: String,
        /// The length in bits (0 for anything but a bit vector).
        length: u32,
        /// The index of its signal in the file (from 0). Aliases have the index of the
        /// signal they alias.
        signal: u32,
        /// True when the variable declares an alias of a signal that came before.
        is_alias: bool,
    },
    /// An attribute that the reader does not use (a source location, a comment, an enum table,
    /// a type of VHDL, a pack or array note).
    Attribute,
}

/// What the header block says about the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FstHeader {
    /// Time of the first sample.
    pub start_time: u64,
    /// Time of the last sample: the end time of the header or of the last data section, the
    /// later of the two.
    pub end_time: u64,
    /// Number of variables of the design.
    pub var_count: u64,
    /// The number of signals (the highest handle).
    pub max_handle: u64,
    /// The exponent of the timescale: one tick is 10^exponent seconds.
    pub timescale_exponent: i8,
    /// The time offset of the header: the times of the file are relative to it. The reader
    /// does not add it.
    pub time_zero: i64,
}

/// A point where the dumping of the writer went off or on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blackout {
    /// The time.
    pub time: u64,
    /// True when the dump went on at that time, false when it went off.
    pub active: bool,
}

/// What a signal holds, from the geometry block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignalInfo {
    /// A bit vector of this length; 0 is a variable length value (a string).
    Bits(u32),
    /// A real of 8 bytes.
    Real,
}

impl SignalInfo {
    pub(crate) fn from_file(v: u32) -> Self {
        match v {
            0 => Self::Real,
            u32::MAX => Self::Bits(0),
            n => Self::Bits(n),
        }
    }

    /// The bytes of a value (8 for a real).
    pub(crate) fn len(self) -> u32 {
        match self {
            Self::Bits(n) => n,
            Self::Real => 8,
        }
    }

    pub(crate) fn is_real(self) -> bool {
        matches!(self, Self::Real)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DataSection {
    /// The offset of the section length.
    pub(crate) offset: u64,
    pub(crate) start_time: u64,
    pub(crate) end_time: u64,
    pub(crate) kind: DataSectionKind,
}

/// A set of signal indices, one bit each.
pub(crate) struct BitMask {
    words: Vec<u64>,
}

impl BitMask {
    pub(crate) fn new(size: usize) -> Result<Self, crate::error::ReaderError> {
        let n = size.div_ceil(64);
        let mut words = Vec::new();
        words.try_reserve_exact(n).map_err(|_| {
            crate::error::ReaderError::NoMemory("no memory for a signal set".into())
        })?;
        words.resize(n, 0);
        Ok(Self { words })
    }

    pub(crate) fn set(&mut self, i: usize) {
        if let Some(w) = self.words.get_mut(i / 64) {
            *w |= 1 << (i % 64);
        }
    }

    pub(crate) fn is_set(&self, i: usize) -> bool {
        self.words
            .get(i / 64)
            .is_some_and(|w| (w >> (i % 64)) & 1 == 1)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &w)| {
            let mut w = w;
            std::iter::from_fn(move || {
                if w == 0 {
                    None
                } else {
                    let bit = w.trailing_zeros() as usize;
                    w &= w - 1;
                    Some(wi * 64 + bit)
                }
            })
        })
    }
}
