//! The page store: data file + write-ahead log + buffer pool.
//!
//! Design
//! ------
//! * The database is one file of fixed 8 KB pages. Page 0 is the meta page.
//! * Exactly one write transaction runs at a time (`writer` mutex). Its modified pages live
//!   in a private copy-on-write map, so readers never see uncommitted data and never block
//!   on a long-running writer.
//! * Commit: all dirty page images + a commit record are appended to the WAL with CRC32
//!   checksums and fsync'ed. Only then are the pages written to the data file and
//!   published to the shared buffer pool (under a short exclusive `publish` latch).
//! * Readers hold the `publish` latch in shared mode for the duration of a statement, which
//!   gives them a stable snapshot of the last committed state.
//! * Recovery replays every fully committed transaction found in the WAL; torn tails are
//!   ignored because their checksum fails.

use crate::cache::Cache;
use drix_core::{err, Result};
use parking_lot::lock_api::{ArcMutexGuard, ArcRwLockReadGuard};
use parking_lot::{Mutex, RawMutex, RawRwLock, RwLock};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub const PAGE_SIZE: usize = 8192;
pub type PageId = u32;
pub type PageBuf = [u8; PAGE_SIZE];

const MAGIC: &[u8; 8] = b"DRIXDB\0\x01";
const FORMAT_VERSION: u32 = 1;

const WAL_PAGE: u8 = 1;
const WAL_COMMIT: u8 = 2;
const WAL_HEADER: usize = 1 + 4 + 8 + 4;

pub fn new_page() -> Arc<PageBuf> {
    Arc::new([0u8; PAGE_SIZE])
}

/// Read access to pages.
pub trait PageRead {
    fn page(&self, id: PageId) -> Result<Arc<PageBuf>>;
}

/// Write access to pages (only inside a write transaction).
pub trait PageWrite: PageRead {
    fn page_mut(&mut self, id: PageId) -> Result<&mut PageBuf>;
    fn alloc(&mut self) -> Result<PageId>;
    fn free(&mut self, id: PageId) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    pub page_count: u32,
    pub freelist_head: PageId,
    pub catalog_root: PageId,
    pub txn_counter: u64,
}

impl Meta {
    fn encode(&self, p: &mut PageBuf) {
        p[..64].fill(0);
        p[0..8].copy_from_slice(MAGIC);
        p[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        p[12..16].copy_from_slice(&(PAGE_SIZE as u32).to_le_bytes());
        p[16..20].copy_from_slice(&self.page_count.to_le_bytes());
        p[20..24].copy_from_slice(&self.freelist_head.to_le_bytes());
        p[24..28].copy_from_slice(&self.catalog_root.to_le_bytes());
        p[28..36].copy_from_slice(&self.txn_counter.to_le_bytes());
        let crc = crc32fast::hash(&p[0..36]);
        p[36..40].copy_from_slice(&crc.to_le_bytes());
    }

    fn decode(p: &PageBuf) -> Result<Meta> {
        if &p[0..8] != MAGIC {
            return Err(err!(Corrupt, "not a DrixDB data file (bad magic)"));
        }
        let crc = u32::from_le_bytes(p[36..40].try_into().unwrap());
        if crc != crc32fast::hash(&p[0..36]) {
            return Err(err!(Corrupt, "meta page checksum mismatch"));
        }
        let version = u32::from_le_bytes(p[8..12].try_into().unwrap());
        if version != FORMAT_VERSION {
            return Err(err!(Corrupt, "unsupported file format version {version}"));
        }
        Ok(Meta {
            page_count: u32::from_le_bytes(p[16..20].try_into().unwrap()),
            freelist_head: u32::from_le_bytes(p[20..24].try_into().unwrap()),
            catalog_root: u32::from_le_bytes(p[24..28].try_into().unwrap()),
            txn_counter: u64::from_le_bytes(p[28..36].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone)]
pub struct StoreOptions {
    /// Number of 8 KB pages kept in the buffer pool.
    pub cache_pages: usize,
    /// fsync the WAL on every commit (durability). Disable only for benchmarks/tests.
    pub fsync: bool,
    /// Checkpoint once the WAL grows beyond this many bytes.
    pub checkpoint_bytes: u64,
}

impl Default for StoreOptions {
    fn default() -> Self {
        StoreOptions { cache_pages: 16_384, fsync: true, checkpoint_bytes: 64 * 1024 * 1024 }
    }
}

#[derive(Default)]
pub struct StoreStats {
    pub disk_reads: AtomicU64,
    pub cache_hits: AtomicU64,
    pub commits: AtomicU64,
    pub pages_written: AtomicU64,
    pub checkpoints: AtomicU64,
}

#[derive(Debug, Clone)]
pub struct StatsSnapshot {
    pub disk_reads: u64,
    pub cache_hits: u64,
    pub commits: u64,
    pub pages_written: u64,
    pub checkpoints: u64,
    pub page_count: u32,
    pub file_bytes: u64,
    pub wal_bytes: u64,
    pub cached_pages: usize,
}

struct Wal {
    file: File,
    size: u64,
}

pub struct Store {
    dir: PathBuf,
    data: File,
    wal: Mutex<Wal>,
    cache: Mutex<Cache>,
    meta: RwLock<Meta>,
    publish: Arc<RwLock<()>>,
    writer: Arc<Mutex<()>>,
    opts: StoreOptions,
    pub stats: StoreStats,
}

pub const DATA_FILE: &str = "drix.db";
pub const WAL_FILE: &str = "drix.wal";

impl Store {
    /// Open (or create) a database in `dir`, running crash recovery if needed.
    pub fn open(dir: impl AsRef<Path>, opts: StoreOptions) -> Result<Arc<Store>> {
        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let data = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(DATA_FILE))?;
        let mut wal_file =
            OpenOptions::new().read(true).append(true).create(true).open(dir.join(WAL_FILE))?;

        recover(&data, &mut wal_file)?;

        let len = data.metadata()?.len();
        let meta = if len == 0 {
            let meta = Meta { page_count: 2, freelist_head: 0, catalog_root: 1, txn_counter: 0 };
            let mut p0 = [0u8; PAGE_SIZE];
            meta.encode(&mut p0);
            let mut p1 = [0u8; PAGE_SIZE];
            crate::btree::init_leaf(&mut p1);
            write_at(&data, &p0, 0)?;
            write_at(&data, &p1, PAGE_SIZE as u64)?;
            data.sync_all()?;
            meta
        } else {
            let mut p0 = [0u8; PAGE_SIZE];
            read_at(&data, &mut p0, 0)?;
            Meta::decode(&p0)?
        };

        Ok(Arc::new(Store {
            dir,
            data,
            wal: Mutex::new(Wal { file: wal_file, size: 0 }),
            cache: Mutex::new(Cache::new(opts.cache_pages.max(64))),
            meta: RwLock::new(meta),
            publish: Arc::new(RwLock::new(())),
            writer: Arc::new(Mutex::new(())),
            opts,
            stats: StoreStats::default(),
        }))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn meta(&self) -> Meta {
        *self.meta.read()
    }

    /// Begin a read-only snapshot.
    pub fn begin_read(self: &Arc<Self>) -> ReadTxn {
        let guard = self.publish.read_arc();
        let meta = *self.meta.read();
        ReadTxn { store: self.clone(), meta, _guard: guard }
    }

    /// Begin the (single) write transaction. Blocks until any other writer finishes.
    pub fn begin_write(self: &Arc<Self>) -> WriteTxn {
        let guard = self.writer.lock_arc();
        let meta = *self.meta.read();
        WriteTxn { store: self.clone(), meta, dirty: HashMap::new(), _guard: guard }
    }

    /// Like `begin_write`, but gives up after `timeout`.
    pub fn try_begin_write(self: &Arc<Self>, timeout: std::time::Duration) -> Option<WriteTxn> {
        let guard = self.writer.try_lock_arc_for(timeout)?;
        let meta = *self.meta.read();
        Some(WriteTxn { store: self.clone(), meta, dirty: HashMap::new(), _guard: guard })
    }

    fn read_page(&self, id: PageId, page_count: u32) -> Result<Arc<PageBuf>> {
        if id >= page_count {
            return Err(err!(Corrupt, "page {id} out of range (page count {page_count})"));
        }
        if let Some(p) = self.cache.lock().get(id) {
            self.stats.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(p);
        }
        let mut buf = new_page();
        read_at(&self.data, Arc::get_mut(&mut buf).unwrap(), id as u64 * PAGE_SIZE as u64)?;
        self.stats.disk_reads.fetch_add(1, Ordering::Relaxed);
        self.cache.lock().insert(id, buf.clone());
        Ok(buf)
    }

    /// Flush the data file and truncate the WAL. Caller must hold the writer lock.
    fn checkpoint_locked(&self) -> Result<()> {
        self.data.sync_all()?;
        let mut wal = self.wal.lock();
        wal.file.set_len(0)?;
        wal.file.sync_all()?;
        wal.size = 0;
        self.stats.checkpoints.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn checkpoint(&self) -> Result<()> {
        let _w = self.writer.lock();
        self.checkpoint_locked()
    }

    /// Write a consistent copy of the database to `dest` (online backup).
    pub fn backup_to(&self, dest: &Path) -> Result<u64> {
        let _w = self.writer.lock();
        self.checkpoint_locked()?;
        let _p = self.publish.read();
        let bytes = std::fs::copy(self.dir.join(DATA_FILE), dest)?;
        Ok(bytes)
    }

    /// Replace the whole database with the contents of a backup file. `after` runs while
    /// all readers and writers are excluded, with read access to the restored pages.
    pub fn restore_from(&self, src: &Path, after: impl FnOnce(&dyn PageRead) -> Result<()>) -> Result<()> {
        let mut bytes = Vec::new();
        File::open(src)?.read_to_end(&mut bytes)?;
        if bytes.len() < PAGE_SIZE || bytes.len() % PAGE_SIZE != 0 {
            return Err(err!(Corrupt, "backup file has an invalid size"));
        }
        let meta = Meta::decode(bytes[..PAGE_SIZE].try_into().unwrap())?;
        let _w = self.writer.lock();
        let _p = self.publish.write();
        self.data.set_len(0)?;
        write_at(&self.data, &bytes, 0)?;
        self.data.sync_all()?;
        {
            let mut wal = self.wal.lock();
            wal.file.set_len(0)?;
            wal.size = 0;
        }
        self.cache.lock().clear();
        *self.meta.write() = meta;
        after(&RawReader { store: self, page_count: meta.page_count })
    }

    pub fn stats(&self) -> StatsSnapshot {
        let s = &self.stats;
        StatsSnapshot {
            disk_reads: s.disk_reads.load(Ordering::Relaxed),
            cache_hits: s.cache_hits.load(Ordering::Relaxed),
            commits: s.commits.load(Ordering::Relaxed),
            pages_written: s.pages_written.load(Ordering::Relaxed),
            checkpoints: s.checkpoints.load(Ordering::Relaxed),
            page_count: self.meta.read().page_count,
            file_bytes: self.data.metadata().map(|m| m.len()).unwrap_or(0),
            wal_bytes: self.wal.lock().size,
            cached_pages: self.cache.lock().len(),
        }
    }
}

/// Lock-free page reader used while the store is already exclusively locked.
struct RawReader<'a> {
    store: &'a Store,
    page_count: u32,
}

impl PageRead for RawReader<'_> {
    fn page(&self, id: PageId) -> Result<Arc<PageBuf>> {
        self.store.read_page(id, self.page_count)
    }
}

/// A consistent read-only snapshot of the last committed state.
pub struct ReadTxn {
    store: Arc<Store>,
    pub meta: Meta,
    _guard: ArcRwLockReadGuard<RawRwLock, ()>,
}

impl PageRead for ReadTxn {
    fn page(&self, id: PageId) -> Result<Arc<PageBuf>> {
        self.store.read_page(id, self.meta.page_count)
    }
}

/// The single active write transaction. Dropping it without `commit` rolls back.
pub struct WriteTxn {
    store: Arc<Store>,
    pub meta: Meta,
    dirty: HashMap<PageId, Arc<PageBuf>>,
    _guard: ArcMutexGuard<RawMutex, ()>,
}

impl PageRead for WriteTxn {
    fn page(&self, id: PageId) -> Result<Arc<PageBuf>> {
        if let Some(p) = self.dirty.get(&id) {
            return Ok(p.clone());
        }
        self.store.read_page(id, self.meta.page_count)
    }
}

impl PageWrite for WriteTxn {
    fn page_mut(&mut self, id: PageId) -> Result<&mut PageBuf> {
        if !self.dirty.contains_key(&id) {
            let p = self.store.read_page(id, self.meta.page_count)?;
            self.dirty.insert(id, p);
        }
        Ok(Arc::make_mut(self.dirty.get_mut(&id).unwrap()))
    }

    fn alloc(&mut self) -> Result<PageId> {
        if self.meta.freelist_head != 0 {
            let id = self.meta.freelist_head;
            let next = {
                let p = self.page(id)?;
                u32::from_le_bytes(p[0..4].try_into().unwrap())
            };
            self.meta.freelist_head = next;
            self.page_mut(id)?.fill(0);
            return Ok(id);
        }
        let id = self.meta.page_count;
        if id == u32::MAX {
            return Err(err!(Io, "database is full"));
        }
        self.meta.page_count += 1;
        self.dirty.insert(id, new_page());
        Ok(id)
    }

    fn free(&mut self, id: PageId) -> Result<()> {
        if id == 0 {
            return Err(err!(Internal, "attempt to free the meta page"));
        }
        let head = self.meta.freelist_head;
        let p = self.page_mut(id)?;
        p.fill(0);
        p[0..4].copy_from_slice(&head.to_le_bytes());
        self.meta.freelist_head = id;
        Ok(())
    }
}

impl WriteTxn {
    pub fn dirty_pages(&self) -> usize {
        self.dirty.len()
    }

    pub fn commit(self) -> Result<()> {
        self.commit_with(|| {})
    }

    /// Commit, running `publish` while readers are excluded so that higher layers can
    /// swap in state (e.g. the in-memory catalog) atomically with the new pages.
    pub fn commit_with(mut self, publish: impl FnOnce()) -> Result<()> {
        let committed = *self.store.meta.read();
        if self.dirty.is_empty() && self.meta == committed {
            let _p = self.store.publish.write();
            publish();
            return Ok(());
        }
        self.meta.txn_counter += 1;
        let meta = self.meta;
        meta.encode(self.page_mut(0)?);
        let txn = meta.txn_counter;
        let store = self.store.clone();

        // 1. Durably log the page images.
        let mut ids: Vec<PageId> = self.dirty.keys().copied().collect();
        ids.sort_unstable();
        let mut buf = Vec::with_capacity(ids.len() * (PAGE_SIZE + WAL_HEADER) + WAL_HEADER);
        for &id in &ids {
            let page = &self.dirty[&id];
            let mut h = crc32fast::Hasher::new();
            h.update(&[WAL_PAGE]);
            h.update(&id.to_le_bytes());
            h.update(&txn.to_le_bytes());
            h.update(&page[..]);
            buf.push(WAL_PAGE);
            buf.extend_from_slice(&id.to_le_bytes());
            buf.extend_from_slice(&txn.to_le_bytes());
            buf.extend_from_slice(&h.finalize().to_le_bytes());
            buf.extend_from_slice(&page[..]);
        }
        let mut h = crc32fast::Hasher::new();
        h.update(&[WAL_COMMIT]);
        h.update(&0u32.to_le_bytes());
        h.update(&txn.to_le_bytes());
        buf.push(WAL_COMMIT);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&txn.to_le_bytes());
        buf.extend_from_slice(&h.finalize().to_le_bytes());
        let wal_size = {
            let mut wal = store.wal.lock();
            wal.file.write_all(&buf)?;
            if store.opts.fsync {
                wal.file.sync_data()?;
            }
            wal.size += buf.len() as u64;
            wal.size
        };

        // 2. Apply to the data file and publish to readers.
        {
            let _p = store.publish.write();
            for &id in &ids {
                write_at(&store.data, &self.dirty[&id][..], id as u64 * PAGE_SIZE as u64)?;
            }
            let mut cache = store.cache.lock();
            for (id, page) in self.dirty.drain() {
                cache.insert(id, page);
            }
            *store.meta.write() = meta;
            publish();
        }
        store.stats.commits.fetch_add(1, Ordering::Relaxed);
        store.stats.pages_written.fetch_add(ids.len() as u64, Ordering::Relaxed);

        // 3. Checkpoint if the log got large (we still hold the writer lock).
        if wal_size > store.opts.checkpoint_bytes {
            store.checkpoint_locked()?;
        }
        Ok(())
    }

    pub fn rollback(self) {}
}

fn recover(data: &File, wal: &mut File) -> Result<()> {
    let mut bytes = Vec::new();
    wal.read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(());
    }
    let mut pos = 0usize;
    let mut pending: Vec<(PageId, usize)> = Vec::new();
    let mut applied = 0usize;
    while pos + WAL_HEADER <= bytes.len() {
        let kind = bytes[pos];
        let id = u32::from_le_bytes(bytes[pos + 1..pos + 5].try_into().unwrap());
        let txn = u64::from_le_bytes(bytes[pos + 5..pos + 13].try_into().unwrap());
        let crc = u32::from_le_bytes(bytes[pos + 13..pos + 17].try_into().unwrap());
        let mut h = crc32fast::Hasher::new();
        h.update(&[kind]);
        h.update(&id.to_le_bytes());
        h.update(&txn.to_le_bytes());
        match kind {
            WAL_PAGE => {
                let start = pos + WAL_HEADER;
                if start + PAGE_SIZE > bytes.len() {
                    break;
                }
                h.update(&bytes[start..start + PAGE_SIZE]);
                if h.finalize() != crc {
                    break;
                }
                pending.push((id, start));
                pos = start + PAGE_SIZE;
            }
            WAL_COMMIT => {
                if h.finalize() != crc {
                    break;
                }
                for (id, start) in pending.drain(..) {
                    write_at(data, &bytes[start..start + PAGE_SIZE], id as u64 * PAGE_SIZE as u64)?;
                }
                applied += 1;
                pos += WAL_HEADER;
            }
            _ => break,
        }
    }
    data.sync_all()?;
    wal.set_len(0)?;
    wal.sync_all()?;
    if applied > 0 {
        eprintln!("drix-storage: recovered {applied} committed transaction(s) from the WAL");
    }
    Ok(())
}

#[cfg(unix)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(buf, off).map_err(Into::into)
}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], off: u64) -> Result<()> {
    use std::os::unix::fs::FileExt;
    f.write_all_at(buf, off).map_err(Into::into)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], mut off: u64) -> Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let n = f.seek_read(&mut buf[done..], off)?;
        if n == 0 {
            return Err(err!(Io, "unexpected end of file"));
        }
        done += n;
        off += n as u64;
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(f: &File, buf: &[u8], mut off: u64) -> Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let n = f.seek_write(&buf[done..], off)?;
        done += n;
        off += n as u64;
    }
    Ok(())
}
