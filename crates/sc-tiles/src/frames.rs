//! The body of a batch reply: the blobs of several groups of one tile in one message.
//!
//! The body is a run of frames, one per requested group in the order of the request. A frame is a
//! fixed header, `group` (u16), `status` (u8: 0 empty, 1 present), `len` (u32) and `hash` (the 16
//! byte blob hash, zeros for an empty blob), all little endian, followed by `len` bytes of blob.
//! An empty blob has `len` 0.

use crate::parse_group;

/// The size of the header of a frame.
pub const HEADER: usize = 2 + 1 + 4 + 16;

/// Appends the frame of a blob (`None` for an empty one) of `group`.
pub fn encode_frame(out: &mut Vec<u8>, group: u16, blob: Option<(&[u8], [u8; 16])>) {
    out.extend_from_slice(&group.to_le_bytes());
    match blob {
        None => {
            out.push(0);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&[0; 16]);
        }
        Some((bytes, hash)) => {
            out.push(1);
            // A blob is far below 4 GiB (the archive limits it); a larger one saturates and
            // then fails the length check of the reader instead of wrapping.
            out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
            out.extend_from_slice(&hash);
            out.extend_from_slice(bytes);
        }
    }
}

/// The blobs of a batch body for the requested `groups`, in order (`None` for an empty one).
///
/// # Errors
/// A frame that is cut short, out of order, with an unknown status, an empty frame that has bytes,
/// or bytes after the last frame. The lengths are checked against what is left of the body; the
/// number of frames is the number of requested groups.
pub fn decode_frames<'a>(body: &'a [u8], groups: &[u16]) -> Result<Vec<Option<&'a [u8]>>, String> {
    let mut rest = body;
    let mut out = Vec::with_capacity(groups.len().min(1 << 10));
    for &want in groups {
        let Some((head, tail)) = rest.split_at_checked(HEADER) else {
            return Err("batch reply cut short".into());
        };
        let group = u16::from_le_bytes([head[0], head[1]]);
        if group != want {
            return Err(format!("batch reply has group {group}, expected {want}"));
        }
        let len = u32::from_le_bytes([head[3], head[4], head[5], head[6]]) as usize;
        let blob = match head[2] {
            0 if len == 0 => None,
            1 => {
                let Some((bytes, after)) = tail.split_at_checked(len) else {
                    return Err("batch reply cut short".into());
                };
                rest = after;
                out.push(Some(bytes));
                continue;
            }
            s => return Err(format!("batch reply has status {s} and length {len}")),
        };
        rest = tail;
        out.push(blob);
    }
    if rest.is_empty() {
        Ok(out)
    } else {
        Err("batch reply has bytes after the last frame".into())
    }
}

/// The groups of a `g` list: comma separated, ascending, unique, each known, at most as many as
/// the pyramid has. `None` for anything else.
#[must_use]
pub fn parse_groups(list: &str, known: &[u16]) -> Option<Vec<u16>> {
    let mut out: Vec<u16> = Vec::new();
    for name in list.split(',') {
        let g = parse_group(name)?;
        if out.last().is_some_and(|l| *l >= g) || !known.contains(&g) || out.len() >= known.len() {
            return None;
        }
        out.push(g);
    }
    Some(out)
}

/// The list of groups as the `g` value (the groups must be ascending).
#[must_use]
pub fn groups_list(groups: &[u16]) -> String {
    groups
        .iter()
        .map(|g| crate::group_name(*g))
        .collect::<Vec<_>>()
        .join(",")
}
