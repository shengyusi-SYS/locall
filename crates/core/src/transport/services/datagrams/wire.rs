//! Network order: session u32, part count u8, then (only for split packets)
//! packet number u32 and zero-based part index u8. A single part may be empty.
use std::{collections::HashMap, time::Duration};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use tokio::time::Instant;

pub(in crate::transport::services) const MAX_PAYLOAD: usize = 65_507;
pub(super) const HEADER: usize = 5;
const SPLIT_HEADER: usize = HEADER + 5;
const MAX_PARTIAL: usize = 64;
pub(super) const EXPIRY: Duration = Duration::from_millis(250);

/// Append the entire packet or leave the batch unchanged. Account for the
/// per-frame Bytes handles in the QUIC send queue as well as the wire bytes.
pub(super) fn encode(
    batch: &mut Vec<Bytes>,
    id: u32,
    payload: &[u8],
    limit: usize,
    space: &mut usize,
    sequence: &mut u32,
) -> Option<bool> {
    let split = payload.len() + HEADER > limit;
    let (size, count, header) = if split {
        let size = limit.checked_sub(SPLIT_HEADER)?;
        if size == 0 {
            return None;
        }
        let count = u8::try_from(payload.len().div_ceil(size)).ok()?;
        (size, count, SPLIT_HEADER)
    } else {
        (payload.len(), 1, HEADER)
    };
    let wire = payload.len() + usize::from(count) * header;
    *space = space.checked_sub(wire + usize::from(count) * size_of::<Bytes>())?;

    let mut buf = BytesMut::with_capacity(wire);
    for index in 0..count {
        buf.put_u32(id);
        buf.put_u8(count);
        if split {
            buf.put_u32(*sequence);
            buf.put_u8(index);
        }
        let start = usize::from(index) * size;
        buf.put_slice(&payload[start..payload.len().min(start + size)]);
        batch.push(buf.split().freeze());
    }
    if split {
        *sequence = sequence.wrapping_add(1);
    }
    Some(split)
}

#[derive(Default)]
pub(super) struct Reassembly {
    messages: HashMap<(u32, u32), Partial>,
}

struct Partial {
    started: Instant,
    parts: Vec<Bytes>,
    received: u8,
    bytes: usize,
}

impl Reassembly {
    pub(super) fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub(super) fn unregister(&mut self, id: u32) {
        self.messages.retain(|(session, _), _| *session != id);
    }

    pub(super) fn expire(&mut self) -> u64 {
        let before = self.messages.len();
        let now = Instant::now();
        self.messages.retain(|_, m| now - m.started < EXPIRY);
        (before - self.messages.len()) as u64
    }

    /// Missing parts expire as a unit. Under sustained loss, make room for
    /// fresh video instead of refusing all new messages until the next sweep.
    pub(super) fn insert(
        &mut self,
        id: u32,
        count: u8,
        mut part: Bytes,
        drops: &mut u64,
    ) -> Option<Bytes> {
        if count < 2 || part.len() <= SPLIT_HEADER - HEADER {
            return None;
        }
        let key = (id, part.get_u32());
        let index = part.get_u8();
        if index >= count {
            return None;
        }
        if self.messages.len() == MAX_PARTIAL
            && !self.messages.contains_key(&key)
            && let Some((&oldest, _)) = self.messages.iter().min_by_key(|(_, m)| m.started)
        {
            self.messages.remove(&oldest);
            *drops += 1;
        }
        let msg = self.messages.entry(key).or_insert_with(|| Partial {
            started: Instant::now(),
            parts: vec![Bytes::new(); count as usize],
            received: 0,
            bytes: 0,
        });
        if msg.parts.len() != count as usize || !msg.parts[index as usize].is_empty() {
            return None;
        }
        msg.bytes += part.len();
        if msg.bytes > MAX_PAYLOAD {
            self.messages.remove(&key);
            return None;
        }
        msg.parts[index as usize] = part;
        msg.received += 1;
        if msg.received != count {
            return None;
        }
        let msg = self.messages.remove(&key)?;
        let mut result = BytesMut::with_capacity(msg.bytes);
        for bytes in msg.parts {
            result.put_slice(&bytes);
        }
        Some(result.freeze())
    }
}
