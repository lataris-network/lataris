//! Fixed-size records in a plain file, appended and truncated at the end only: the header chain
//! and the filter-header chain are kept this way.
//!
//! Each record is its payload followed by 8 check bytes, the start of
//! `SHA256d(index ‖ payload)`. A write the system cut short (power loss, a killed app) can leave
//! a partial or garbled last record; opening the file drops a partial record and every record from
//! the first one in the tail whose check fails. Since records are only ever appended in order or
//! cut off at the end, what remains is always a prefix of what was written.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::StoreError;

/// File header: an 8-byte tag, the network magic and the payload length.
const FILE_HEADER: u64 = 16;
/// Check bytes after each payload.
const CHECK_LEN: usize = 8;
/// Records at the end checked when a file is opened.
const TAIL_CHECKED: u32 = 64;

/// A file of fixed-size records.
#[derive(Debug)]
pub struct RecordFile {
    file: File,
    path: PathBuf,
    payload_len: usize,
    len: u32,
}

fn tag_name(tag: [u8; 8]) -> &'static str {
    match &tag {
        b"LTRLHDR1" => "header",
        b"LTRLCFH1" => "filter header",
        _ => "record",
    }
}

impl RecordFile {
    /// Open `path`, creating it empty if missing. `tag` names the kind of file and `magic` the
    /// network; a file with another tag, magic or record size is refused.
    pub fn open(
        path: &Path,
        tag: [u8; 8],
        magic: [u8; 4],
        payload_len: usize,
    ) -> Result<Self, StoreError> {
        let wrong = || StoreError::WrongFile {
            path: path.display().to_string(),
            what: tag_name(tag),
        };
        let mut header = Vec::with_capacity(16);
        header.extend_from_slice(&tag);
        header.extend_from_slice(&magic);
        header.extend_from_slice(
            &u32::try_from(payload_len)
                .map_err(|_| wrong())?
                .to_le_bytes(),
        );
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        if file.metadata()?.len() < FILE_HEADER {
            // New, or cut short before its own header was written: start it again.
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&header)?;
            file.sync_all()?;
        } else {
            let mut got = [0u8; 16];
            file.seek(SeekFrom::Start(0))?;
            file.read_exact(&mut got)?;
            if got[..] != header[..] {
                return Err(wrong());
            }
        }
        let record = u64::try_from(
            payload_len
                .checked_add(CHECK_LEN)
                .ok_or(StoreError::TooLarge)?,
        )
        .map_err(|_| StoreError::TooLarge)?;
        let body = file.metadata()?.len().saturating_sub(FILE_HEADER);
        let len = u32::try_from(body.checked_div(record).unwrap_or(0))
            .map_err(|_| StoreError::TooLarge)?;
        let mut f = Self {
            file,
            path: path.to_owned(),
            payload_len,
            len,
        };
        // Drop a partial record, and every record from the first bad one in the tail.
        let mut keep = len;
        for i in len.saturating_sub(TAIL_CHECKED)..len {
            if f.read_checked(i)?.is_none() {
                keep = i;
                break;
            }
        }
        if keep != len || body.checked_rem(record).unwrap_or(0) != 0 {
            if keep != len {
                tracing::warn!(path = %f.path.display(), from = keep, "dropping damaged records");
            }
            f.truncate(keep)?;
        }
        Ok(f)
    }

    /// Records held.
    pub const fn len(&self) -> u32 {
        self.len
    }

    /// No records.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn record_len(&self) -> usize {
        self.payload_len.saturating_add(CHECK_LEN)
    }

    fn offset(&self, index: u32) -> Result<u64, StoreError> {
        u64::try_from(self.record_len())
            .ok()
            .and_then(|r| r.checked_mul(u64::from(index)))
            .and_then(|o| o.checked_add(FILE_HEADER))
            .ok_or(StoreError::TooLarge)
    }

    fn check(index: u32, payload: &[u8]) -> [u8; CHECK_LEN] {
        let mut msg = Vec::with_capacity(payload.len().saturating_add(4));
        msg.extend_from_slice(&index.to_le_bytes());
        msg.extend_from_slice(payload);
        let h = ltr_crypto::sha256d(&msg);
        let mut out = [0u8; CHECK_LEN];
        for (d, s) in out.iter_mut().zip(h.as_bytes()) {
            *d = *s;
        }
        out
    }

    /// Record `index`'s payload, or `None` if its check fails.
    fn read_checked(&mut self, index: u32) -> Result<Option<Vec<u8>>, StoreError> {
        let mut buf = vec![0u8; self.record_len()];
        self.file.seek(SeekFrom::Start(self.offset(index)?))?;
        self.file.read_exact(&mut buf)?;
        let check = buf.split_off(self.payload_len);
        Ok((check == Self::check(index, &buf)).then_some(buf))
    }

    /// The payload of record `index`.
    pub fn read(&mut self, index: u32) -> Result<Vec<u8>, StoreError> {
        if index >= self.len {
            return Err(StoreError::OutOfRange {
                index,
                len: self.len,
            });
        }
        self.read_checked(index)?.ok_or_else(|| {
            StoreError::Io(std::io::Error::other(format!(
                "record {index} of {} is damaged",
                self.path.display()
            )))
        })
    }

    /// Append `payloads` (each `payload_len` bytes) and flush them to disk.
    pub fn append(&mut self, payloads: &[&[u8]]) -> Result<(), StoreError> {
        if payloads.is_empty() {
            return Ok(());
        }
        let mut buf = Vec::with_capacity(payloads.len().saturating_mul(self.record_len()));
        let mut index = self.len;
        for p in payloads {
            if p.len() != self.payload_len {
                return Err(StoreError::RecordSize {
                    got: p.len(),
                    expected: self.payload_len,
                });
            }
            buf.extend_from_slice(p);
            buf.extend_from_slice(&Self::check(index, p));
            index = index.checked_add(1).ok_or(StoreError::TooLarge)?;
        }
        self.file.seek(SeekFrom::Start(self.offset(self.len)?))?;
        self.file.write_all(&buf)?;
        self.file.sync_data()?;
        self.len = index;
        Ok(())
    }

    /// Keep the first `len` records.
    pub fn truncate(&mut self, len: u32) -> Result<(), StoreError> {
        let len = len.min(self.len);
        self.file.set_len(self.offset(len)?)?;
        self.file.sync_data()?;
        self.len = len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;

    const TAG: [u8; 8] = *b"LTRTEST1";
    const MAGIC: [u8; 4] = [1, 2, 3, 4];

    fn rec(b: u8) -> Vec<u8> {
        vec![b; 10]
    }

    fn open(path: &Path) -> RecordFile {
        RecordFile::open(path, TAG, MAGIC, 10).unwrap()
    }

    #[test]
    fn round_trip_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.dat");
        let mut f = open(&path);
        assert!(f.is_empty());
        f.append(&[&rec(1), &rec(2)]).unwrap();
        f.append(&[&rec(3)]).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(f.read(1).unwrap(), rec(2));
        assert!(matches!(f.read(3), Err(StoreError::OutOfRange { .. })));
        drop(f);
        let mut f = open(&path);
        assert_eq!(f.len(), 3);
        assert_eq!(f.read(2).unwrap(), rec(3));
        f.truncate(1).unwrap();
        f.append(&[&rec(9)]).unwrap();
        drop(f);
        let mut f = open(&path);
        assert_eq!(f.len(), 2);
        assert_eq!(f.read(0).unwrap(), rec(1));
        assert_eq!(f.read(1).unwrap(), rec(9));
        assert!(matches!(
            f.append(&[&[0u8; 3]]),
            Err(StoreError::RecordSize { .. })
        ));
    }

    #[test]
    fn torn_tail_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.dat");
        let mut f = open(&path);
        f.append(&[&rec(1), &rec(2), &rec(3)]).unwrap();
        drop(f);
        let len = std::fs::metadata(&path).unwrap().len();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(len - 5).unwrap();
        drop(file);
        let mut f = open(&path);
        assert_eq!(f.len(), 2);
        assert_eq!(f.read(1).unwrap(), rec(2));
        // The cut is made on disk too: appending continues from record 2.
        f.append(&[&rec(4)]).unwrap();
        drop(f);
        let mut f = open(&path);
        assert_eq!(f.read(2).unwrap(), rec(4));
    }

    #[test]
    fn bad_check_in_tail_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.dat");
        let mut f = open(&path);
        f.append(&[&rec(1), &rec(2), &rec(3), &rec(4)]).unwrap();
        drop(f);
        // Garble record 2's payload: records 2 and 3 go.
        let mut bytes = std::fs::read(&path).unwrap();
        let at = 16 + 2 * 18 + 3;
        bytes[at] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        let f = open(&path);
        assert_eq!(f.len(), 2);
        // A record copied to another index fails its check too (the index is in the check).
        let mut bytes = std::fs::read(&path).unwrap();
        let first: Vec<u8> = bytes[16..34].to_vec();
        bytes[34..52].copy_from_slice(&first);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(open(&path).len(), 1);
    }

    #[test]
    fn wrong_magic_or_size_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.dat");
        open(&path).append(&[&rec(1)]).unwrap();
        assert!(matches!(
            RecordFile::open(&path, TAG, [9, 9, 9, 9], 10),
            Err(StoreError::WrongFile { .. })
        ));
        assert!(matches!(
            RecordFile::open(&path, *b"LTROTHER", MAGIC, 10),
            Err(StoreError::WrongFile { .. })
        ));
        assert!(matches!(
            RecordFile::open(&path, TAG, MAGIC, 11),
            Err(StoreError::WrongFile { .. })
        ));
        assert_eq!(open(&path).len(), 1);
    }
}
