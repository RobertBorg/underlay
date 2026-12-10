//! The clipboard, in chunks: what one side copied, as one MIME type and its
//! bytes, crosses both channels as [`Clip`] chunks of at most
//! [`crate::MAX_PAYLOAD`] each, since a copied picture is larger than a
//! frame. `underlayd` passes them between the app and the agent untouched.

use crate::MAX_PAYLOAD;

/// Largest copy either side takes; a larger one is dropped whole.
pub const MAX_CLIP: usize = 32 << 20;

const FIXED: usize = 14;

/// One chunk of a copy: `serial` names the copy, `total` is its length and
/// `offset` where `data` goes in it. Chunks of one copy come in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub serial: u32,
    pub total: u32,
    pub offset: u32,
    pub mime: String,
    pub data: Vec<u8>,
}

impl Clip {
    /// Splits a copy into chunks that each fit a frame. An empty copy is one
    /// empty chunk.
    pub fn chunks(serial: u32, mime: &str, data: &[u8]) -> Vec<Clip> {
        let room = MAX_PAYLOAD - FIXED - mime.len();
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let end = (offset + room).min(data.len());
            out.push(Clip {
                serial,
                total: data.len() as u32,
                offset: offset as u32,
                mime: mime.to_owned(),
                data: data[offset..end].to_vec(),
            });
            offset = end;
            if offset >= data.len() {
                return out;
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(FIXED + self.mime.len() + self.data.len());
        for v in [self.serial, self.total, self.offset] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&(self.mime.len() as u16).to_le_bytes());
        b.extend_from_slice(self.mime.as_bytes());
        b.extend_from_slice(&self.data);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Clip> {
        if b.len() < FIXED {
            return None;
        }
        let u = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let mime_len = u16::from_le_bytes([b[12], b[13]]) as usize;
        let mime = std::str::from_utf8(b.get(FIXED..FIXED + mime_len)?).ok()?.to_owned();
        Some(Clip {
            serial: u(0),
            total: u(4),
            offset: u(8),
            mime,
            data: b[FIXED + mime_len..].to_vec(),
        })
    }
}

/// Puts a copy back together from its chunks.
#[derive(Default)]
pub struct Assembler {
    current: Option<(u32, String, Vec<u8>, usize)>,
}

impl Assembler {
    /// Takes a chunk; returns the copy's MIME type and bytes once it is
    /// whole. A chunk out of order, or of a copy over [`MAX_CLIP`], drops
    /// the copy it belongs to.
    pub fn feed(&mut self, c: Clip) -> Option<(String, Vec<u8>)> {
        let total = c.total as usize;
        if total > MAX_CLIP {
            self.current = None;
            return None;
        }
        if c.offset == 0 {
            self.current = Some((c.serial, c.mime, Vec::with_capacity(total), total));
        } else if !matches!(&self.current, Some((s, _, d, _)) if *s == c.serial && d.len() == c.offset as usize) {
            self.current = None;
            return None;
        }
        let (_, _, data, total) = self.current.as_mut()?;
        if data.len() + c.data.len() > *total {
            self.current = None;
            return None;
        }
        data.extend_from_slice(&c.data);
        if data.len() == *total {
            let (_, mime, data, _) = self.current.take()?;
            return Some((mime, data));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_copy_crosses_in_chunks() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7) as u8).collect();
        let chunks = Clip::chunks(9, "image/png", &data);
        assert!(chunks.len() > 4);
        let mut a = Assembler::default();
        let mut whole = None;
        for c in chunks {
            let b = c.to_bytes();
            assert!(b.len() <= MAX_PAYLOAD);
            assert!(whole.is_none());
            whole = a.feed(Clip::from_bytes(&b).unwrap());
        }
        assert_eq!(whole, Some(("image/png".to_owned(), data)));
    }

    #[test]
    fn an_empty_copy_is_one_chunk() {
        let chunks = Clip::chunks(1, "text/plain;charset=utf-8", b"");
        assert_eq!(chunks.len(), 1);
        assert_eq!(Assembler::default().feed(chunks[0].clone()), Some(("text/plain;charset=utf-8".into(), vec![])));
    }

    #[test]
    fn a_missing_chunk_drops_the_copy() {
        let chunks = Clip::chunks(2, "text/plain", &vec![1; 200_000]);
        let mut a = Assembler::default();
        assert_eq!(a.feed(chunks[0].clone()), None);
        assert_eq!(a.feed(chunks[2].clone()), None);
        assert_eq!(a.feed(chunks[3].clone()), None);
        // The next copy still comes through.
        assert_eq!(a.feed(Clip::chunks(3, "text/plain", b"hi")[0].clone()), Some(("text/plain".into(), b"hi".to_vec())));
    }
}
