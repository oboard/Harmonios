//! Bounded startup profile. Entries are opaque descriptors, not GPU binaries.
//! New sessions put the first pipelines they actually use ahead of older entries.
use std::collections::HashSet;

const MAGIC: &[u8] = b"HMPIP01\0";
const MAX_RECORDS: usize = 512;
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ENTRY: usize = 128 * 1024;

#[derive(Default)]
pub struct History {
    entries: Vec<Vec<u8>>,
    seen: HashSet<Vec<u8>>,
    size: usize,
}

impl History {
    pub fn push(&mut self, data: Vec<u8>) -> bool {
        if data.is_empty()
            || data.len() > MAX_ENTRY
            || self.entries.len() >= MAX_RECORDS
            || self.size + MAGIC.len() + 4 + data.len() > MAX_BYTES
            || !self.seen.insert(data.clone())
        {
            return false;
        }
        self.size += 4 + data.len();
        self.entries.push(data);
        true
    }

    pub fn encode_with_tail(&self, previous: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        let mut n = 0;
        for data in self
            .entries
            .iter()
            .chain(previous.iter().filter(|e| !self.seen.contains(*e)))
        {
            if n == MAX_RECORDS || bytes.len() + 4 + data.len() > MAX_BYTES {
                break;
            }
            bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
            bytes.extend_from_slice(data);
            n += 1;
        }
        bytes
    }
}

pub fn decode(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut rest = bytes.strip_prefix(MAGIC)?;
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        if !(1..=MAX_ENTRY).contains(&len) || entries.len() >= MAX_RECORDS {
            return None;
        }
        entries.push(rest.get(4..4 + len)?.to_vec());
        rest = &rest[4 + len..];
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_order_without_losing_older_entries() {
        let mut h = History::default();
        assert!(h.push(vec![2]));
        assert!(!h.push(vec![2]));
        assert!(h.push(vec![1]));
        let bytes = h.encode_with_tail(&[vec![1], vec![3], vec![2]]);
        assert_eq!(decode(&bytes), Some(vec![vec![2], vec![1], vec![3]]));
        assert!(decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode(b"obsolete").is_none());
    }

    #[test]
    fn bounds_disk_and_work_per_boot() {
        let mut h = History::default();
        assert!(!h.push(vec![0; MAX_ENTRY + 1]));
        for i in 0..1000u32 {
            h.push(i.to_le_bytes().to_vec());
        }
        let bytes = h.encode_with_tail(&[vec![4]]);
        assert_eq!(decode(&bytes).unwrap().len(), MAX_RECORDS);
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_none());
    }
}
