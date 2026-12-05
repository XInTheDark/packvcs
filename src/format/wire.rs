//! Bounds-checked little-endian decoding of untrusted bytes.

use crate::error::{Result, corrupt};
use crate::ids::{ContentId, ObjectFormat, Oid};

pub struct Reader<'a> {
    data: &'a [u8],
    position: usize,
    what: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], what: &'static str) -> Self {
        Reader {
            data,
            position: 0,
            what,
        }
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        if count > self.remaining() {
            return corrupt(format!("{} is truncated", self.what));
        }
        let slice = &self.data[self.position..self.position + count];
        self.position += count;
        Ok(slice)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn i64(&mut self) -> Result<i64> {
        self.array().map(i64::from_le_bytes)
    }

    pub fn oid(&mut self, format: ObjectFormat) -> Result<Oid> {
        Oid::from_bytes(self.take(format.oid_len())?)
    }

    pub fn content_id(&mut self) -> Result<ContentId> {
        self.array().map(ContentId)
    }

    /// Reads an element count and rejects one that cannot fit in what is left, so
    /// a hostile length never drives an allocation.
    pub fn count(&mut self, wide: bool, min_element_len: usize) -> Result<usize> {
        let raw = if wide {
            self.u64()?
        } else {
            u64::from(self.u32()?)
        };
        let fits = usize::try_from(raw).ok().filter(|n| {
            n.checked_mul(min_element_len)
                .is_some_and(|b| b <= self.remaining())
        });
        match fits {
            Some(n) => Ok(n),
            None => corrupt(format!(
                "{} declares {raw} entries, more than it holds",
                self.what
            )),
        }
    }

    pub fn finish(&self) -> Result<()> {
        if self.remaining() != 0 {
            return corrupt(format!(
                "{} has {} trailing bytes",
                self.what,
                self.remaining()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_counts_are_rejected_before_allocating() {
        let mut data = u64::MAX.to_le_bytes().to_vec();
        data.extend_from_slice(&[0; 16]);
        assert!(Reader::new(&data, "test").count(true, 8).is_err());
    }

    #[test]
    fn reading_past_the_end_is_an_error() {
        let mut reader = Reader::new(&[1, 2, 3], "test");
        assert_eq!(reader.u16().unwrap(), 0x0201);
        assert!(reader.u16().is_err());
        assert!(reader.finish().is_err());
    }
}
