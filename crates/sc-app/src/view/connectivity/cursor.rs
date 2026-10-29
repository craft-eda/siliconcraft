use super::{charge, exhausted, invalid};
use sc_kernel::Job;
use sc_view::{
    error::ViewError,
    request::{Cursor, NetQuery},
};

pub(super) const LENGTH: usize = 139;

fn hex(out: &mut [u8], mut value: u64) {
    for byte in out.iter_mut().rev() {
        *byte = b"0123456789abcdef"[(value & 15) as usize];
        value >>= 4;
    }
}

pub(super) fn binding(q: &NetQuery) -> [u8; 123] {
    let mut out = [b'0'; 123];
    out[0] = b'n';
    for (pair, byte) in out[1..33]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(q.key.session.0)
    {
        hex(pair, u64::from(byte));
    }
    hex(&mut out[33..49], q.key.design);
    hex(&mut out[49..57], u64::from(q.key.generation));
    hex(&mut out[57..73], q.key.epoch);
    hex(&mut out[73..89], q.key.revision);
    hex(&mut out[89..105], q.lease.0);
    hex(&mut out[105..113], u64::from(q.limit));
    hex(&mut out[113..115], u64::from(q.net.kind.tag()));
    hex(&mut out[115..123], u64::from(q.net.raw));
    out
}

pub(super) fn start(q: &NetQuery, binding: &[u8; 123], job: &Job) -> Result<u64, ViewError> {
    let Some(cursor) = &q.cursor else {
        return Ok(0);
    };
    let bytes = cursor.0.as_bytes();
    if bytes.len() != LENGTH {
        return Err(invalid("cursor does not match net query"));
    }
    for (a, b) in bytes[..123].iter().zip(binding) {
        charge(job)?;
        if a != b {
            return Err(invalid("cursor does not match net query and view key"));
        }
    }
    let mut offset = 0;
    for byte in &bytes[123..] {
        charge(job)?;
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => return Err(invalid("cursor offset is not canonical")),
        };
        offset = (offset << 4) | u64::from(digit);
    }
    if offset == 0 || offset % u64::from(q.limit) != 0 {
        return Err(invalid("cursor offset is not a page boundary"));
    }
    Ok(offset)
}

pub(super) fn next(binding: &[u8; 123], offset: u64, job: &Job) -> Result<Cursor, ViewError> {
    let mut bytes = [b'0'; LENGTH];
    bytes[..123].copy_from_slice(binding);
    hex(&mut bytes[123..], offset);
    let mut out = String::new();
    out.try_reserve_exact(LENGTH)
        .map_err(|_| exhausted("cannot allocate net cursor"))?;
    for byte in bytes {
        charge(job)?;
        out.push(char::from(byte));
    }
    Ok(Cursor(out))
}
