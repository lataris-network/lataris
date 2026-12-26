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
use ltr_primitives::{Block, BlockHash, decode};

use crate::ShareId;
use crate::chain::{ShareChain, is_whole};
use crate::main_chain::Newest;
use crate::params::{ChainParams, MAX_SHARE_MESSAGE};

/// The extension under which the file stays as it was before shares were left out of it.
pub const AS_IT_WAS: &str = "ahead";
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

    /// Keep the file as it is under the name `kept` too, whatever becomes of it, and in the place of what had that name.
    fn keep(&mut self, path: &Path, kept: &Path) -> io::Result<()> {
        match fs::remove_file(kept) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        // A second name takes no space, which a full disk does not have. Not every file system knows them, and then a
        // copy is on the disk as a whole before the file itself is written anew, or there is none and the file stays.
        self.link(path, kept)
            .or_else(|_| self.replace(kept, &fs::read(path)?))
    }

    /// Give the file a second name.
    fn link(&mut self, path: &Path, name: &Path) -> io::Result<()> {
        fs::hard_link(path, name)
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

/// The shares in a file are so many seconds ahead of this computer's clock, beyond what a share's time may be. Either
/// the clock is behind, as it can be just after the start, and the file opens as soon as it is right. Or it was ahead when
/// they were stored, and they are of no use before that time has come. The file is left as it is, unless the main chain
/// shows that the clock is right, or is not going to show anything ([`ShareFile::open_at`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ahead(pub u64);

impl std::fmt::Display for Ahead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the shares on disk are {} s ahead of this computer's clock",
            self.0
        )
    }
}

impl std::error::Error for Ahead {}

impl Ahead {
    /// Whether it is why a file did not open.
    pub fn of(e: &io::Error) -> Option<&Self> {
        e.get_ref()?.downcast_ref()
    }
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
    left_out: usize,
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
    /// overwritten, and so is one whose shares are ahead of the clock `now` ([`Ahead`]).
    pub fn open(
        path: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
        now: u64,
    ) -> io::Result<(Self, ShareChain)> {
        Self::open_at(path, params, network_genesis, now, Newest::Unknown)
    }

    /// [`ShareFile::open`], with the main chain's newest block. If that shows that the clock is right, shares ahead of it are
    /// from a time when it was not, and no other node takes them: they are left out, with all that is built on them, and the
    /// file is written without them ([`ShareFile::left_out`]). So they are if the main chain stands still: then nothing
    /// shows it, and if every miner waited for a block there would never be one. The file as it was stays beside it as
    /// [`AS_IT_WAS`], one of them, until the next time.
    pub fn open_at(
        path: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
        now: u64,
        newest: Newest<'_>,
    ) -> io::Result<(Self, ShareChain)> {
        Self::open_on(
            Box::new(RealDisk),
            path,
            params,
            network_genesis,
            now,
            newest,
        )
    }

    /// [`ShareFile::open_at`] with another way to write.
    pub fn open_on(
        disk: Box<dyn Disk>,
        path: &Path,
        params: ChainParams,
        network_genesis: &BlockHash,
        now: u64,
        newest: Newest<'_>,
    ) -> io::Result<(Self, ShareChain)> {
        let go_on = match newest {
            Newest::Unknown => false,
            Newest::Is(tip) => tip.confirms(now, params.future_limit),
            Newest::StandsStill => true,
        };
        let empty = ShareChain::new(params.clone(), network_genesis);
        let mut file = Self {
            path: path.to_owned(),
            disk,
            chain_id: *empty.chain_id(),
            len: 0,
            records: 0,
            broken: false,
            left_out: 0,
        };
        match file.read(ShareChain::new(params, network_genesis), now, go_on) {
            Ok(Some(chain)) => return Ok((file, chain)),
            Ok(None) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        file.write_anew(&empty)?;
        Ok((file, empty))
    }

    /// Fill `chain` from the file; `None` if nothing in it can be used. `go_on`: without the shares that are ahead of the clock.
    fn read(
        &mut self,
        mut chain: ShareChain,
        now: u64,
        go_on: bool,
    ) -> io::Result<Option<ShareChain>> {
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
        let by = chain.is_ahead_by(now);
        if by > 0 && !go_on {
            return Err(io::Error::other(Ahead(by)));
        }
        if by > 0 {
            // If it cannot be kept, it is not touched either.
            self.disk
                .keep(&self.path, &self.path.with_extension(AS_IT_WAS))?;
            self.left_out = chain.leave_out_ahead(now);
            if !chain.can_go_on() {
                return Ok(None);
            }
            // If this fails, the next save writes everything anew.
            let _ = self.write_anew(&chain);
            return Ok(Some(chain));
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

    /// How many shares were left out when it was opened, since they were ahead of a clock that is right.
    pub const fn left_out(&self) -> usize {
        self.left_out
    }

    /// Whether the last write failed.
    pub const fn is_behind(&self) -> bool {
        self.broken
    }
}

/// Refused blocks take no more than this.
const REFUSED_BYTES: u64 = 64 << 20;

/// Blocks of shares that the node's own main chain refused. It may keep nothing of such a block, a share that is one counts
/// all the same (§7.3), and whoever joins asks for its block. Each has a main block's work, and the oldest go first.
#[derive(Clone, Debug)]
pub(crate) struct RefusedBlocks {
    dir: PathBuf,
    most: u64,
}

impl RefusedBlocks {
    /// They are in a directory of their own within `dir`.
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            dir: dir.join("refused"),
            most: REFUSED_BYTES,
        }
    }

    fn path(&self, id: &BlockHash) -> PathBuf {
        self.dir.join(format!("{id}.dat"))
    }

    /// Keep `block`, whose id is `id`, unless it is here already.
    pub(crate) fn keep(&self, id: &BlockHash, block: &[u8]) -> io::Result<()> {
        if self.find(id).is_some() {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let (path, about) = entry.and_then(|e| Ok((e.path(), e.metadata()?)))?;
            // A directory is none of this node's.
            if about.is_file() {
                files.push((about.modified()?, about.len(), path));
            }
        }
        files.sort_unstable();
        let mut size = files.iter().map(|(_, len, _)| len).sum::<u64>() + block.len() as u64;
        for (_, len, path) in &files {
            if size <= self.most {
                break;
            }
            fs::remove_file(path)?;
            size -= len;
        }
        replace(&self.path(id), block)
    }

    /// The block `id`, if it is here and whole. A damaged one is of no use to anybody, and goes.
    pub(crate) fn find(&self, id: &BlockHash) -> Option<Block> {
        let path = self.path(id);
        let block = decode::<Block>(&fs::read(&path).ok()?).ok();
        let block = block.filter(|b| b.header.hash() == *id && is_whole(b));
        if block.is_none() {
            let _ = fs::remove_file(path);
        }
        block
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use ltr_consensus::params::build_genesis;
    use ltr_primitives::{Encode, Network};

    #[test]
    fn refused_blocks_are_kept_up_to_a_size_the_oldest_going_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut kept = RefusedBlocks::new(dir.path());
        let block = |i: u32| build_genesis(Network::Regtest, 0x207F_FFFF, i.into());
        let len = block(0).encode().len() as u64;
        // Room for three and a half.
        kept.most = 3 * len + len / 2;
        let ids: Vec<BlockHash> = (0..5).map(|i| block(i).header.hash()).collect();
        // Somebody else's directory, older than all of them, is in nobody's way.
        fs::create_dir_all(kept.dir.join("0")).unwrap();
        for i in 0..5 {
            let b = block(i);
            kept.keep(&b.header.hash(), &b.encode()).unwrap();
            // The files' times have to differ.
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let there: Vec<bool> = ids.iter().map(|id| kept.find(id).is_some()).collect();
        assert_eq!(there, [false, false, true, true, true]);
        assert_eq!(kept.find(&ids[4]), Some(block(4)));
        assert!(kept.dir.join("0").is_dir());
        // One that is there already takes no second place.
        kept.keep(&ids[4], &block(4).encode()).unwrap();
        assert!(ids[2..].iter().all(|id| kept.find(id).is_some()));
    }

    #[test]
    fn a_damaged_refused_block_is_not_given_and_goes() {
        let dir = tempfile::tempdir().unwrap();
        let kept = RefusedBlocks::new(dir.path());
        let block = build_genesis(Network::Regtest, 0x207F_FFFF, 1);
        let id = block.header.hash();
        let mut paid = block.clone();
        paid.txs[0].outputs[0].value = ltr_primitives::Amount::from_units(1);
        let mut signed = block.clone();
        signed.txs[0].inputs[0].witness.0.push(vec![1]);
        let another = build_genesis(Network::Regtest, 0x207F_FFFF, 2);
        // The header is right in the first two: only its two roots show that the transactions are not.
        for bad in [&paid, &signed, &another] {
            let bytes = bad.encode();
            for bytes in [&bytes[..], &bytes[1..]] {
                kept.keep(&id, &block.encode()).unwrap();
                assert_eq!(kept.find(&id).as_ref(), Some(&block));
                fs::write(kept.path(&id), bytes).unwrap();
                assert_eq!(kept.find(&id), None);
                assert!(!kept.path(&id).exists());
            }
        }
    }
}
