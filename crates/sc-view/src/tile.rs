//! Canonical tile payloads. Values are little-endian and labels use a UTF-8 pool.
use crate::{
    error::{ErrorKind, ViewError},
    identity::{ObjectId, ObjectKind, SessionId, ViewKey},
    limits::Limits,
    request::LayerKind,
};

fn invalid(message: &str) -> ViewError {
    ViewError::new(ErrorKind::InvalidRequest, message)
}
fn exhausted(message: &str) -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, message)
}
fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}
fn u64_at(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes([
        b[p],
        b[p + 1],
        b[p + 2],
        b[p + 3],
        b[p + 4],
        b[p + 5],
        b[p + 6],
        b[p + 7],
    ])
}
fn object(tag: u8) -> Option<ObjectKind> {
    Some(match tag {
        1 => ObjectKind::Module,
        2 => ObjectKind::Instance,
        3 => ObjectKind::Net,
        4 => ObjectKind::Pin,
        5 => ObjectKind::Row,
        6 => ObjectKind::Track,
        7 => ObjectKind::IoPin,
        8 => ObjectKind::Port,
        9 => ObjectKind::Region,
        10 => ObjectKind::Group,
        11 => ObjectKind::Blockage,
        12 => ObjectKind::Segment,
        13 => ObjectKind::Bus,
        14 => ObjectKind::DpRegion,
        _ => return None,
    })
}
fn layer(tag: u16) -> Option<LayerKind> {
    Some(match tag {
        1 => LayerKind::Die,
        2 => LayerKind::Core,
        3 => LayerKind::Rows,
        4 => LayerKind::Instances,
        5 => LayerKind::Pins,
        6 => LayerKind::Blockages,
        7 => LayerKind::LogicalConnections,
        8 => LayerKind::Labels,
        9 => LayerKind::Density,
        10 => LayerKind::Routes,
        11 => LayerKind::Vias,
        12 => LayerKind::PowerPins,
        13 => LayerKind::CellObstructions,
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum RecordValue {
    Rectangle,
    LayerRectangle(u32),
    ViaRectangle { layer: u32, cut_layer: u32 },
    LogicalSegment,
    Label(u32),
    Density(f32),
}
impl RecordValue {
    #[must_use]
    pub const fn is_rectangle(&self) -> bool {
        matches!(
            self,
            Self::Rectangle | Self::LayerRectangle(_) | Self::ViaRectangle { .. }
        )
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct TileRecord {
    pub layer: LayerKind,
    pub object: Option<ObjectId>,
    pub coordinates: [i32; 4],
    pub value: RecordValue,
}
impl TileRecord {
    #[must_use]
    pub const fn technology_layer(&self) -> Option<u32> {
        match self.value {
            RecordValue::LayerRectangle(id) => Some(id),
            RecordValue::ViaRectangle { layer, .. } => Some(layer),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub key: ViewKey,
    pub tile_id: u64,
    pub lod: u8,
    pub records: Vec<TileRecord>,
    pub label_pool: Vec<u8>,
}

/// Decode and validate an entire bounded tile payload.
///
/// # Errors
/// Rejects malformed, noncanonical, or oversized tiles.
pub fn decode_tile(bytes: &[u8], limits: &Limits) -> Result<Tile, ViewError> {
    decode_checked(bytes, limits, &mut || Ok(()))
}
fn decode_checked(
    bytes: &[u8],
    limits: &Limits,
    check: &mut impl FnMut() -> Result<(), ViewError>,
) -> Result<Tile, ViewError> {
    check()?;
    if bytes.len() < 64 {
        return Err(invalid("truncated tile header"));
    }
    if bytes.len() as u64 > limits.frame_bytes.min(8_388_608) {
        return Err(exhausted("tile payload exceeds frame limit"));
    }
    let count = u32_at(bytes, 56) as usize;
    let pool_len = u32_at(bytes, 60) as usize;
    if count as u64 > limits.tile_records {
        return Err(exhausted("tile record count exceeds limit"));
    }
    if pool_len as u64 > limits.tile_label_bytes {
        return Err(exhausted("tile label pool exceeds limit"));
    }
    let records_end = count
        .checked_mul(32)
        .and_then(|n| n.checked_add(64))
        .ok_or_else(|| invalid("tile length overflow"))?;
    if records_end.checked_add(pool_len) != Some(bytes.len()) {
        return Err(invalid("tile length does not match payload"));
    }
    if bytes[52] > 3 {
        return Err(invalid("invalid tile lod"));
    }
    if bytes[53..56] != [0; 3] {
        return Err(invalid("nonzero tile reserved bytes"));
    }
    let mut session = [0; 16];
    session.copy_from_slice(&bytes[..16]);
    let key = ViewKey {
        session: SessionId(session),
        design: u64_at(bytes, 16),
        generation: u32_at(bytes, 24),
        epoch: u64_at(bytes, 28),
        revision: u64_at(bytes, 36),
    };
    let pool = &bytes[records_end..];
    let labels = validate_pool(pool, limits, check)?;
    let records = decode_records(&bytes[64..records_end], &labels, check)?;
    let mut label_pool = Vec::new();
    label_pool
        .try_reserve_exact(pool.len())
        .map_err(|_| exhausted("cannot allocate decoded tile labels"))?;
    for chunk in pool.chunks(
        usize::try_from(limits.query_check_visits)
            .unwrap_or(usize::MAX)
            .max(1),
    ) {
        check()?;
        label_pool.extend_from_slice(chunk);
    }
    Ok(Tile {
        key,
        tile_id: u64_at(bytes, 44),
        lod: bytes[52],
        records,
        label_pool,
    })
}

fn validate_pool(
    pool: &[u8],
    limits: &Limits,
    check: &mut impl FnMut() -> Result<(), ViewError>,
) -> Result<Vec<usize>, ViewError> {
    let mut labels = Vec::new();
    let mut pos = 0;
    while pos < pool.len() {
        check()?;
        if pool.len() - pos < 2 {
            return Err(invalid("truncated label length"));
        }
        let len = usize::from(u16::from_le_bytes([pool[pos], pool[pos + 1]]));
        let end = pos
            .checked_add(2)
            .and_then(|n| n.checked_add(len))
            .ok_or_else(|| invalid("label length overflow"))?;
        if end > pool.len() {
            return Err(invalid("truncated label"));
        }
        if len as u64 > limits.string_bytes {
            return Err(exhausted("label exceeds string limit"));
        }
        let text =
            std::str::from_utf8(&pool[pos + 2..end]).map_err(|_| invalid("invalid UTF-8 label"))?;
        let _ = text;
        labels.push(pos);
        pos = end;
    }
    Ok(labels)
}

fn decode_records(
    bytes: &[u8],
    labels: &[usize],
    check: &mut impl FnMut() -> Result<(), ViewError>,
) -> Result<Vec<TileRecord>, ViewError> {
    let mut records = Vec::new();
    for record in bytes.as_chunks::<32>().0 {
        check()?;
        if record[5..8] != [0; 3] {
            return Err(invalid("nonzero record reserved bytes"));
        }
        let layer = layer(u16::from_le_bytes([record[2], record[3]]))
            .ok_or_else(|| invalid("unknown layer kind"))?;
        let raw = u32_at(record, 8);
        let object = if record[4] == 0 {
            if raw != 0 && !(record[0] == 1 && record[1] == 2 && layer == LayerKind::Vias) {
                return Err(invalid("aggregate object raw must be zero"));
            }
            None
        } else {
            Some(ObjectId {
                kind: object(record[4]).ok_or_else(|| invalid("unknown object kind"))?,
                raw,
            })
        };
        let aux = u32_at(record, 28);
        let value = match record[0] {
            1 if record[1] == 2 && layer == LayerKind::Vias && object.is_none() => {
                RecordValue::ViaRectangle {
                    layer: aux,
                    cut_layer: raw,
                }
            }
            1 if record[1] == 0 && aux == 0 => RecordValue::Rectangle,
            1 if record[1] == 1
                && matches!(
                    layer,
                    LayerKind::Pins
                        | LayerKind::PowerPins
                        | LayerKind::Routes
                        | LayerKind::Vias
                        | LayerKind::Blockages
                        | LayerKind::CellObstructions
                ) =>
            {
                RecordValue::LayerRectangle(aux)
            }
            2 if record[1] == 1 && aux == 0 => RecordValue::LogicalSegment,
            3 if record[1] == 0 => {
                if labels.binary_search(&(aux as usize)).is_err() {
                    return Err(invalid("label offset is not an entry"));
                }
                RecordValue::Label(aux)
            }
            4 if record[1] == 0 => {
                let value = f32::from_bits(aux);
                if !value.is_finite() || value.is_sign_negative() {
                    return Err(invalid("invalid density"));
                }
                RecordValue::Density(value)
            }
            1..=4 => return Err(invalid("invalid record flags or auxiliary value")),
            _ => return Err(invalid("unknown record kind")),
        };
        let mut coordinates = [0; 4];
        for (i, c) in coordinates.iter_mut().enumerate() {
            *c = i32::from_le_bytes([
                record[12 + i * 4],
                record[13 + i * 4],
                record[14 + i * 4],
                record[15 + i * 4],
            ]);
        }
        records.push(TileRecord {
            layer,
            object,
            coordinates,
            value,
        });
    }
    Ok(records)
}

/// Encode a tile and validate its canonical representation against the supplied limits.
///
/// # Errors
/// Rejects malformed, noncanonical, or oversized tiles.
pub fn encode_tile(tile: &Tile, limits: &Limits) -> Result<Vec<u8>, ViewError> {
    encode_tile_checked(tile, limits, || Ok(()))
}

/// Encode the same canonical tile while checking cancellation during records,
/// label copies and the canonical validation pass. No alternate layout is used.
///
/// # Errors
/// Returns malformed or oversized tile errors, or the caller's cooperative error.
pub fn encode_tile_checked(
    tile: &Tile,
    limits: &Limits,
    mut check: impl FnMut() -> Result<(), ViewError>,
) -> Result<Vec<u8>, ViewError> {
    check()?;
    if tile.records.len() as u64 > limits.tile_records {
        return Err(exhausted("tile record count exceeds limit"));
    }
    if tile.label_pool.len() as u64 > limits.tile_label_bytes {
        return Err(exhausted("tile label pool exceeds limit"));
    }
    let size = tile
        .records
        .len()
        .checked_mul(32)
        .and_then(|n| n.checked_add(64))
        .and_then(|n| n.checked_add(tile.label_pool.len()))
        .ok_or_else(|| exhausted("tile length overflow"))?;
    if size as u64 > limits.frame_bytes.min(8_388_608) {
        return Err(exhausted("tile payload exceeds frame limit"));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| exhausted("cannot allocate encoded tile"))?;
    out.extend_from_slice(&tile.key.session.0);
    out.extend_from_slice(&tile.key.design.to_le_bytes());
    out.extend_from_slice(&tile.key.generation.to_le_bytes());
    out.extend_from_slice(&tile.key.epoch.to_le_bytes());
    out.extend_from_slice(&tile.key.revision.to_le_bytes());
    out.extend_from_slice(&tile.tile_id.to_le_bytes());
    out.extend_from_slice(&[tile.lod, 0, 0, 0]);
    out.extend_from_slice(
        &u32::try_from(tile.records.len())
            .map_err(|_| exhausted("tile record count exceeds limit"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(
        &u32::try_from(tile.label_pool.len())
            .map_err(|_| exhausted("tile label pool exceeds limit"))?
            .to_le_bytes(),
    );
    for record in &tile.records {
        check()?;
        let (kind, flags, aux) = match record.value {
            RecordValue::Rectangle => (1, 0, 0),
            RecordValue::LayerRectangle(id) => (1, 1, id),
            RecordValue::ViaRectangle { layer, .. } => (1, 2, layer),
            RecordValue::LogicalSegment => (2, 1, 0),
            RecordValue::Label(offset) => (3, 0, offset),
            RecordValue::Density(value) => (4, 0, value.to_bits()),
        };
        out.extend_from_slice(&[kind, flags]);
        out.extend_from_slice(&record.layer.tag().to_le_bytes());
        out.push(record.object.map_or(0, |id| id.kind.tag()));
        out.extend_from_slice(&[0; 3]);
        let raw = match record.value {
            RecordValue::ViaRectangle { cut_layer, .. } => cut_layer,
            _ => record.object.map_or(0, |id| id.raw),
        };
        out.extend_from_slice(&raw.to_le_bytes());
        for coordinate in record.coordinates {
            out.extend_from_slice(&coordinate.to_le_bytes());
        }
        out.extend_from_slice(&aux.to_le_bytes());
    }
    for chunk in tile.label_pool.chunks(
        usize::try_from(limits.query_check_visits)
            .unwrap_or(usize::MAX)
            .max(1),
    ) {
        check()?;
        out.extend_from_slice(chunk);
    }
    decode_checked(&out, limits, &mut check)?;
    Ok(out)
}

#[cfg(test)]
mod technology_tests {
    use super::*;

    #[test]
    fn technology_rectangle_round_trips_and_rejects_invalid_layer() {
        eprintln!(
            "TileRecord={} RecordValue={}",
            std::mem::size_of::<TileRecord>(),
            std::mem::size_of::<RecordValue>()
        );
        let mut tile = Tile {
            key: ViewKey {
                session: SessionId([0; 16]),
                design: 1,
                generation: 0,
                epoch: 0,
                revision: 0,
            },
            tile_id: 1,
            lod: 2,
            label_pool: vec![],
            records: vec![TileRecord {
                layer: LayerKind::Routes,
                object: None,
                coordinates: [0, 0, 10, 5],
                value: RecordValue::LayerRectangle(42),
            }],
        };
        let bytes = encode_tile(&tile, &Limits::default()).unwrap();
        assert_eq!(bytes.len(), 96);
        assert_eq!(decode_tile(&bytes, &Limits::default()).unwrap(), tile);
        assert_eq!(tile.records[0].technology_layer(), Some(42));
        tile.records[0].layer = LayerKind::Vias;
        tile.records[0].value = RecordValue::ViaRectangle {
            layer: 42,
            cut_layer: 43,
        };
        let bytes = encode_tile(&tile, &Limits::default()).unwrap();
        assert_eq!(bytes.len(), 96);
        assert_eq!(decode_tile(&bytes, &Limits::default()).unwrap(), tile);
        assert_eq!(tile.records[0].technology_layer(), Some(42));
        tile.records[0].object = Some(ObjectId {
            kind: ObjectKind::Net,
            raw: 43,
        });
        assert!(
            encode_tile(&tile, &Limits::default())
                .unwrap_err()
                .message
                .contains("invalid record flags")
        );
        tile.records[0].object = None;
        tile.records[0].layer = LayerKind::Die;
        assert!(encode_tile(&tile, &Limits::default()).is_err());
    }
}
