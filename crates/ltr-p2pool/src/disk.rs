//! The share chain on disk (§10): one file of records, written at the end only, and now and then written anew without
//! the shares the chain no longer keeps.
//!
//! A record is a share and what the store derived from it (`ShareChain::record`), so that opening the file computes
//! no proof of work and needs no main chain. A share is written after its parent and its uncles, and each record
//! carries a check over itself and its place in the file. Opening stops at the first record that is cut short or whose
//! check fails and cuts the file there. What is left is a beginning of what was written: a chain that was once this
//! node's, with the weights it had then. What is missing comes from the peers again.
//!
//! - A crash while records are added leaves some of them, the last perhaps in part.
//! - A crash while the file is written anew leaves the old file or the new one: the new one is written beside it,
//!   flushed and then renamed.
//! - A full disk makes [`ShareFile::save`] fail. The chain in memory goes on; the next save writes everything anew, so
//!   nothing is ever added behind a record that was cut short.
//!
//! The program that opens the file holds a lock on its directory, as `latarisd` does: two writers would damage it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ltr_crypto::sha256d;
use ltr_primitives::BlockHash;

use crate::ShareId;
use crate::chain::ShareChain;
use crate::params::{ChainParams, MAX_SHARE_MESSAGE};

/// The file's tag, with the format's version.
const TAG: [u8; 8] = *b"LTRPSHR1";
/// Tag, chain id, lowest height kept, check.
const HEAD: usize = 8 + 32 + 8 + CHECK;
/// Check bytes.
const CHECK: usize = 8;
/// More than any record without its share: the derived values, and a credit for the share and four uncles.
const MAX_RECORD: usize = MAX_SHARE_MESSAGE + 1_024;
/// Below this many records too many, the file is not written anew.
const SLACK: usize = 256;

/// How bytes get to the disk. Everything here goes through it, so that a test can let it fail at any point.
pub trait Disk: Send {
    /// Write `bytes` at `at`, where the file ends, and flush them.
    fn append(&mut self, path: &Path, at: u64, bytes: &[u8]) -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).open(path)?;
        f.seek(SeekFrom::Start(at))?;
        f.write_all(bytes)?;
        f.sync_data()
    }

    /// Make `bytes` the whole file, so that a crash leaves the old one or the new one.
    fn replace(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        replace(path, bytes)
    }
}

/// The real disk.
#[derive(Debug, Default)]
pub struct RealDisk;

impl Disk for RealDisk {}

/// Write `bytes` to `path` so that a crash leaves either the old or the new file, never a mix.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("tmp");
    let written = File::create(&new).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = written.and_then(|()| fs::rename(&new, path)) {
        // On a full disk the part that was written is in the way of everything else.
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    // Windows cannot open a directory as a file (nor needs to: NTFS journals the rename).
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// The file a share chain is kept in.
pub struct ShareFile {
    path: PathBuf,
    disk: Box<dyn Disk>,
    chain_id: ShareId,
    /// How far it is known to be good, and how many records that is.
    len: u64,
    records: usize,
    /// A write failed: the file is written anew before anything is added.
    broken: bool,
}

fn check(chain_id: &ShareId, at: u64, bytes: &[u8]) -> [u8; CHECK] {
    let h = sha256d(&[&chain_id.as_bytes()[..], &at.to_le_bytes(), bytes].concat());
    h.as_bytes().first_chunk().copied().unwrap_or_default()
}

fn head(chain_id: &ShareId, base: u64) -> Vec<u8> {
    let mut out = TAG.to_vec();
    out.extend_from_slice(chain_id.as_bytes());
    out.extend_from_slice(&base.to_le_bytes());
    let c = check(chain_id, 0, &out);
    out.extend_from_slice(&c);
    out
}

/// Fill `buf` if there is as much left.
fn whole(from: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    match from.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

impl ShareFile {
    /// Open the file at `path`, or begin one, and the share chain in it. A file of another share chain is refused, not
    /// overwritten.
    pub fn open(
        path: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
    ) -> io::Result<(Self, ShareChain)> {
        Self::open_on(Box::new(RealDisk), path, params, network_genesis)
    }

    /// [`ShareFile::open`] with another way to write.
    pub fn open_on(
        disk: Box<dyn Disk>,
        path: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
    ) -> io::Result<(Self, ShareChain)> {
        let empty = ShareChain::new(params.clone(), network_genesis);
        let mut file = Self {
            path: path.to_owned(),
            disk,
            chain_id: *empty.chain_id(),
            len: 0,
            records: 0,
            broken: false,
        };
        match file.read(ShareChain::new(params, network_genesis)) {
            Ok(Some(chain)) => return Ok((file, chain)),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        file.write_anew(&empty)?;
        Ok((file, empty))
    }

    /// Fill `chain` from the file; `None` if nothing in it can be used.
    fn read(&mut self, mut chain: ShareChain) -> io::Result<Option<ShareChain>> {
        let file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        let mut from = io::BufReader::new(file);
        let mut start = [0u8; HEAD];
        if !whole(&mut from, &mut start)? {
            return Ok(None);
        }
        let (told, rest) = start.split_at(40);
        if told.first_chunk() != Some(&TAG) || told.get(8..) != Some(&self.chain_id.as_bytes()[..])
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not this share chain's file", self.path.display()),
            ));
        }
        let base = u64::from_le_bytes(rest.first_chunk().copied().unwrap_or_default());
        if start[..] != head(&self.chain_id, base)[..] {
            return Ok(None);
        }
        chain.begin_at(base);
        let mut at = HEAD as u64;
        loop {
            let mut len = [0u8; 4];
            if !whole(&mut from, &mut len)? {
                break;
            }
            let n = usize::try_from(u32::from_le_bytes(len)).unwrap_or(usize::MAX);
            if n > MAX_RECORD || at.saturating_add((4 + n + CHECK) as u64) > size {
                break;
            }
            let mut record = vec![0u8; n + CHECK];
            if !whole(&mut from, &mut record)? {
                break;
            }
            let sum = record.split_off(n);
            if sum[..] != check(&self.chain_id, at, &record)[..] || chain.restore(&record).is_err()
            {
                break;
            }
            at += (4 + n + CHECK) as u64;
            self.records += 1;
        }
        // Too little left to check a share against: the chain begins again.
        if !chain.can_go_on() {
            return Ok(None);
        }
        if at < size {
            let f = OpenOptions::new().write(true).open(&self.path)?;
            // If this fails, the bad end is replaced with the whole file before anything is added.
            self.broken = f.set_len(at).and_then(|()| f.sync_all()).is_err();
        }
        self.len = at;
        Ok(Some(chain))
    }

    fn encode(&self, chain: &ShareChain, ids: &[ShareId], mut at: u64) -> (Vec<u8>, usize) {
        let (mut out, mut n) = (Vec::new(), 0);
        for id in ids {
            // One that was dropped since is not missed.
            let Some(record) = chain.record(id) else {
                continue;
            };
            let from = out.len();
            out.extend_from_slice(
                &u32::try_from(record.len())
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            out.extend_from_slice(&record);
            out.extend_from_slice(&check(&self.chain_id, at, &record));
            at += (out.len() - from) as u64;
            n += 1;
        }
        (out, n)
    }

    fn write_anew(&mut self, chain: &ShareChain) -> io::Result<()> {
        let mut bytes = head(&self.chain_id, chain.base());
        let (records, n) = self.encode(chain, &chain.in_order(), HEAD as u64);
        bytes.extend_from_slice(&records);
        self.broken = true;
        self.disk.replace(&self.path, &bytes)?;
        (self.len, self.records, self.broken) = (bytes.len() as u64, n, false);
        Ok(())
    }

    /// Write what `chain` has stored since the last call. After an error the chain goes on in memory, and the next call
    /// writes all of it.
    pub fn save(&mut self, chain: &mut ShareChain) -> io::Result<()> {
        let new = chain.take_unsaved();
        // Another chain took the place of the one in the file, or the beginning of this one was dropped before it was
        // ever written.
        if chain.take_replaced() || self.records == 0 && chain.base() > 1 {
            self.broken = true;
        }
        if self.broken || self.records + new.len() > 2 * chain.len() + SLACK {
            return self.write_anew(chain);
        }
        let (bytes, n) = self.encode(chain, &new, self.len);
        if n == 0 {
            return Ok(());
        }
        self.broken = true;
        self.disk.append(&self.path, self.len, &bytes)?;
        self.len += bytes.len() as u64;
        self.records += n;
        self.broken = false;
        Ok(())
    }

    /// Whether the last write failed.
    pub const fn is_behind(&self) -> bool {
        self.broken
    }
}
