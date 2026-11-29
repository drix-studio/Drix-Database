//! Disk-based B+tree over slotted 8 KB pages.
//!
//! Page layout
//! -----------
//! ```text
//! [0]      kind: 1 = leaf, 2 = internal
//! [1..3]   cell count (u16)
//! [3..5]   start of the cell content area (u16)
//! [8..12]  leaf: next-leaf page id | internal: right-most child
//! [16..]   slot array: u16 offsets of cells, sorted by key
//! ...      free space
//! [..end]  cell contents
//!
//! leaf cell:     [u16 key_len][u32 val_info][key][value | u32 overflow_page]
//! internal cell: [u16 key_len][u32 child][key]
//! ```
//! In an internal node, child `c_i` holds keys in `[k_{i-1}, k_i)` and the right-most
//! child holds keys `>= k_last`. Values larger than a quarter page are moved to a chain of
//! overflow pages so every node can always hold at least four cells. The root page id of a
//! tree never changes (root splits copy the old root into a fresh page).
//!
//! Reads binary-search the slot array directly on the page bytes (no decoding). Writes
//! decode the one node they modify, change it and re-encode it.

use crate::store::{PageBuf, PageId, PageRead, PageWrite, PAGE_SIZE};
use drix_core::{err, Result};
use std::cmp::Ordering;
use std::sync::Arc;

const KIND_LEAF: u8 = 1;
const KIND_INTERNAL: u8 = 2;
const HDR: usize = 16;
const OVERFLOW_FLAG: u32 = 1 << 31;
const OVF_HDR: usize = 8;
const OVF_CAP: usize = PAGE_SIZE - OVF_HDR;

/// Largest key accepted by the tree.
pub const MAX_KEY: usize = 1024;
const MAX_INLINE_CELL: usize = (PAGE_SIZE - HDR) / 4 - 2;

pub fn init_leaf(p: &mut PageBuf) {
    p.fill(0);
    p[0] = KIND_LEAF;
    set_content_start(p, PAGE_SIZE);
}

/// Offset where cell contents begin (cells are packed towards the page end).
fn content_start(p: &PageBuf) -> usize {
    let v = u16::from_le_bytes([p[3], p[4]]) as usize;
    if v != 0 {
        return v;
    }
    // pages written before the field existed: compute it
    (0..ncells(p)).map(|i| slot(p, i)).min().unwrap_or(PAGE_SIZE)
}

fn set_content_start(p: &mut PageBuf, v: usize) {
    // PAGE_SIZE (8192) fits in a u16
    p[3..5].copy_from_slice(&(v as u16).to_le_bytes());
}

/// Insert a new leaf cell in place when it fits in the free gap (no decode/re-encode).
fn leaf_insert_in_place(p: &mut PageBuf, pos: usize, key: &[u8], val: &Stored) -> bool {
    let n = ncells(p);
    let cell_len = 6 + key.len() + val.disk_len();
    let slots_end = HDR + 2 * n;
    let start = content_start(p);
    if start < slots_end + 2 + cell_len {
        return false;
    }
    let off = start - cell_len;
    p[off..off + 2].copy_from_slice(&(key.len() as u16).to_le_bytes());
    let info = match val {
        Stored::Inline(b) => b.len() as u32,
        Stored::Overflow { len, .. } => *len | OVERFLOW_FLAG,
    };
    p[off + 2..off + 6].copy_from_slice(&info.to_le_bytes());
    p[off + 6..off + 6 + key.len()].copy_from_slice(key);
    let vs = off + 6 + key.len();
    match val {
        Stored::Inline(b) => p[vs..vs + b.len()].copy_from_slice(b),
        Stored::Overflow { first, .. } => p[vs..vs + 4].copy_from_slice(&first.to_le_bytes()),
    }
    let at = HDR + 2 * pos;
    p.copy_within(at..slots_end, at + 2);
    p[at..at + 2].copy_from_slice(&(off as u16).to_le_bytes());
    p[1..3].copy_from_slice(&((n + 1) as u16).to_le_bytes());
    set_content_start(p, off);
    true
}

// ---------- raw page accessors ----------

#[inline]
fn kind(p: &PageBuf) -> u8 {
    p[0]
}
#[inline]
fn ncells(p: &PageBuf) -> usize {
    u16::from_le_bytes([p[1], p[2]]) as usize
}
#[inline]
fn link(p: &PageBuf) -> u32 {
    u32::from_le_bytes(p[8..12].try_into().unwrap())
}
#[inline]
fn slot(p: &PageBuf, i: usize) -> usize {
    let o = HDR + 2 * i;
    u16::from_le_bytes([p[o], p[o + 1]]) as usize
}
#[inline]
fn cell_key(p: &PageBuf, i: usize) -> &[u8] {
    let off = slot(p, i);
    let klen = u16::from_le_bytes([p[off], p[off + 1]]) as usize;
    &p[off + 6..off + 6 + klen]
}
#[inline]
fn cell_u32(p: &PageBuf, i: usize) -> u32 {
    let off = slot(p, i);
    u32::from_le_bytes(p[off + 2..off + 6].try_into().unwrap())
}

enum ValRef<'a> {
    Inline(&'a [u8]),
    Overflow { first: PageId, len: u32 },
}

fn leaf_val(p: &PageBuf, i: usize) -> ValRef<'_> {
    let off = slot(p, i);
    let klen = u16::from_le_bytes([p[off], p[off + 1]]) as usize;
    let info = cell_u32(p, i);
    let start = off + 6 + klen;
    if info & OVERFLOW_FLAG != 0 {
        let first = u32::from_le_bytes(p[start..start + 4].try_into().unwrap());
        ValRef::Overflow { first, len: info & !OVERFLOW_FLAG }
    } else {
        ValRef::Inline(&p[start..start + info as usize])
    }
}

/// First index whose key is >= `key` (and whether it is an exact match).
fn lower_bound(p: &PageBuf, key: &[u8]) -> (usize, bool) {
    let (mut lo, mut hi) = (0, ncells(p));
    while lo < hi {
        let mid = (lo + hi) / 2;
        match cell_key(p, mid).cmp(key) {
            Ordering::Less => lo = mid + 1,
            Ordering::Equal => return (mid, true),
            Ordering::Greater => hi = mid,
        }
    }
    (lo, false)
}

/// Child page to follow for `key` in an internal node: first i with key < k_i.
fn child_for(p: &PageBuf, key: &[u8]) -> (usize, PageId) {
    let (mut lo, mut hi) = (0, ncells(p));
    while lo < hi {
        let mid = (lo + hi) / 2;
        if key < cell_key(p, mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    if lo < ncells(p) {
        (lo, cell_u32(p, lo))
    } else {
        (lo, link(p))
    }
}

// ---------- decoded nodes (write path) ----------

#[derive(Clone)]
enum Stored {
    Inline(Vec<u8>),
    Overflow { first: PageId, len: u32 },
}

impl Stored {
    fn disk_len(&self) -> usize {
        match self {
            Stored::Inline(v) => v.len(),
            Stored::Overflow { .. } => 4,
        }
    }
}

struct LeafNode {
    cells: Vec<(Vec<u8>, Stored)>,
    next: PageId,
}

struct InternalNode {
    cells: Vec<(Vec<u8>, PageId)>,
    right: PageId,
}

impl LeafNode {
    fn decode(p: &PageBuf) -> LeafNode {
        let n = ncells(p);
        let mut cells = Vec::with_capacity(n + 1);
        for i in 0..n {
            let v = match leaf_val(p, i) {
                ValRef::Inline(b) => Stored::Inline(b.to_vec()),
                ValRef::Overflow { first, len } => Stored::Overflow { first, len },
            };
            cells.push((cell_key(p, i).to_vec(), v));
        }
        LeafNode { cells, next: link(p) }
    }

    fn cell_size(c: &(Vec<u8>, Stored)) -> usize {
        2 + 6 + c.0.len() + c.1.disk_len()
    }

    fn size(&self) -> usize {
        HDR + self.cells.iter().map(Self::cell_size).sum::<usize>()
    }

    fn encode(&self, p: &mut PageBuf) {
        p.fill(0);
        p[0] = KIND_LEAF;
        p[1..3].copy_from_slice(&(self.cells.len() as u16).to_le_bytes());
        p[8..12].copy_from_slice(&self.next.to_le_bytes());
        let mut end = PAGE_SIZE;
        for (i, (k, v)) in self.cells.iter().enumerate() {
            let len = 6 + k.len() + v.disk_len();
            end -= len;
            let s = HDR + 2 * i;
            p[s..s + 2].copy_from_slice(&(end as u16).to_le_bytes());
            p[end..end + 2].copy_from_slice(&(k.len() as u16).to_le_bytes());
            let info = match v {
                Stored::Inline(b) => b.len() as u32,
                Stored::Overflow { len, .. } => *len | OVERFLOW_FLAG,
            };
            p[end + 2..end + 6].copy_from_slice(&info.to_le_bytes());
            p[end + 6..end + 6 + k.len()].copy_from_slice(k);
            let vs = end + 6 + k.len();
            match v {
                Stored::Inline(b) => p[vs..vs + b.len()].copy_from_slice(b),
                Stored::Overflow { first, .. } => p[vs..vs + 4].copy_from_slice(&first.to_le_bytes()),
            }
        }
        set_content_start(p, end);
    }
}

impl InternalNode {
    fn decode(p: &PageBuf) -> InternalNode {
        let n = ncells(p);
        let mut cells = Vec::with_capacity(n + 1);
        for i in 0..n {
            cells.push((cell_key(p, i).to_vec(), cell_u32(p, i)));
        }
        InternalNode { cells, right: link(p) }
    }

    fn cell_size(c: &(Vec<u8>, PageId)) -> usize {
        2 + 6 + c.0.len()
    }

    fn size(&self) -> usize {
        HDR + self.cells.iter().map(Self::cell_size).sum::<usize>()
    }

    fn encode(&self, p: &mut PageBuf) {
        p.fill(0);
        p[0] = KIND_INTERNAL;
        p[1..3].copy_from_slice(&(self.cells.len() as u16).to_le_bytes());
        p[8..12].copy_from_slice(&self.right.to_le_bytes());
        let mut end = PAGE_SIZE;
        for (i, (k, child)) in self.cells.iter().enumerate() {
            end -= 6 + k.len();
            let s = HDR + 2 * i;
            p[s..s + 2].copy_from_slice(&(end as u16).to_le_bytes());
            p[end..end + 2].copy_from_slice(&(k.len() as u16).to_le_bytes());
            p[end + 2..end + 6].copy_from_slice(&child.to_le_bytes());
            p[end + 6..end + 6 + k.len()].copy_from_slice(k);
        }
        set_content_start(p, end);
    }
}

/// Index at which to split so the left half holds about half of the bytes.
fn split_point(sizes: &[usize]) -> usize {
    let total: usize = sizes.iter().sum();
    let mut acc = 0;
    for (i, s) in sizes.iter().enumerate() {
        acc += s;
        if acc >= total / 2 {
            return (i + 1).clamp(1, sizes.len() - 1);
        }
    }
    sizes.len() / 2
}

// ---------- overflow chains ----------

fn write_overflow<W: PageWrite + ?Sized>(w: &mut W, data: &[u8]) -> Result<PageId> {
    let chunks: Vec<&[u8]> = data.chunks(OVF_CAP).collect();
    let mut next: PageId = 0;
    // write back to front so each page knows its successor
    for chunk in chunks.iter().rev() {
        let id = w.alloc()?;
        let p = w.page_mut(id)?;
        p[0..4].copy_from_slice(&next.to_le_bytes());
        p[4..8].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
        p[OVF_HDR..OVF_HDR + chunk.len()].copy_from_slice(chunk);
        next = id;
    }
    Ok(next)
}

fn read_overflow<R: PageRead + ?Sized>(r: &R, first: PageId, len: u32) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len as usize);
    let mut id = first;
    while id != 0 {
        let p = r.page(id)?;
        let n = u32::from_le_bytes(p[4..8].try_into().unwrap()) as usize;
        if n > OVF_CAP {
            return Err(err!(Corrupt, "bad overflow page {id}"));
        }
        out.extend_from_slice(&p[OVF_HDR..OVF_HDR + n]);
        id = u32::from_le_bytes(p[0..4].try_into().unwrap());
    }
    if out.len() != len as usize {
        return Err(err!(Corrupt, "overflow chain length mismatch"));
    }
    Ok(out)
}

fn free_overflow<W: PageWrite + ?Sized>(w: &mut W, first: PageId) -> Result<()> {
    let mut id = first;
    while id != 0 {
        let next = {
            let p = w.page(id)?;
            u32::from_le_bytes(p[0..4].try_into().unwrap())
        };
        w.free(id)?;
        id = next;
    }
    Ok(())
}

fn load_val<R: PageRead + ?Sized>(r: &R, v: ValRef<'_>) -> Result<Vec<u8>> {
    match v {
        ValRef::Inline(b) => Ok(b.to_vec()),
        ValRef::Overflow { first, len } => read_overflow(r, first, len),
    }
}

// ---------- public API ----------

/// Create an empty tree and return its (permanent) root page id.
pub fn create<W: PageWrite + ?Sized>(w: &mut W) -> Result<PageId> {
    let id = w.alloc()?;
    init_leaf(w.page_mut(id)?);
    Ok(id)
}

/// Point lookup.
pub fn get<R: PageRead + ?Sized>(r: &R, root: PageId, key: &[u8]) -> Result<Option<Vec<u8>>> {
    let mut page = r.page(root)?;
    loop {
        match kind(&page) {
            KIND_LEAF => {
                let (i, found) = lower_bound(&page, key);
                return if found { Ok(Some(load_val(r, leaf_val(&page, i))?)) } else { Ok(None) };
            }
            KIND_INTERNAL => {
                let (_, child) = child_for(&page, key);
                page = r.page(child)?;
            }
            k => return Err(err!(Corrupt, "unexpected page kind {k} in B+tree")),
        }
    }
}

/// Insert or replace. Returns true if an existing key was replaced.
pub fn insert<W: PageWrite + ?Sized>(w: &mut W, root: PageId, key: &[u8], val: &[u8]) -> Result<bool> {
    if key.len() > MAX_KEY {
        return Err(err!(Constraint, "key too large ({} bytes, max {MAX_KEY})", key.len()));
    }
    let stored = if 8 + key.len() + val.len() > MAX_INLINE_CELL {
        Stored::Overflow { first: write_overflow(w, val)?, len: val.len() as u32 }
    } else {
        Stored::Inline(val.to_vec())
    };
    let (replaced, split) = insert_rec(w, root, key, stored)?;
    if let Some((sep, right)) = split {
        // Root split: move the old root's contents to a new page, keep the root id stable.
        let left = w.alloc()?;
        let old = *w.page(root)?;
        *w.page_mut(left)? = old;
        let node = InternalNode { cells: vec![(sep, left)], right };
        node.encode(w.page_mut(root)?);
    }
    Ok(replaced)
}

type Split = Option<(Vec<u8>, PageId)>;

fn insert_rec<W: PageWrite + ?Sized>(w: &mut W, id: PageId, key: &[u8], val: Stored) -> Result<(bool, Split)> {
    let page = w.page(id)?;
    match kind(&page) {
        KIND_LEAF => {
            let (pos, found) = lower_bound(&page, key);
            let rightmost = link(&page) == 0;
            let appending = !found && pos == ncells(&page);
            if !found {
                drop(page);
                if leaf_insert_in_place(w.page_mut(id)?, pos, key, &val) {
                    return Ok((false, None));
                }
            }
            let page = w.page(id)?;
            let mut node = LeafNode::decode(&page);
            drop(page);
            if found {
                if let Stored::Overflow { first, .. } = node.cells[pos].1 {
                    free_overflow(w, first)?;
                }
                node.cells[pos].1 = val;
            } else {
                node.cells.insert(pos, (key.to_vec(), val));
            }
            if node.size() <= PAGE_SIZE {
                node.encode(w.page_mut(id)?);
                return Ok((found, None));
            }
            let sizes: Vec<usize> = node.cells.iter().map(LeafNode::cell_size).collect();
            // Appending to the right-most leaf (sequential keys): keep the left page full.
            let at = if appending && rightmost { sizes.len() - 1 } else { split_point(&sizes) };
            let right_cells = node.cells.split_off(at);
            let right_id = w.alloc()?;
            let right = LeafNode { cells: right_cells, next: node.next };
            node.next = right_id;
            let sep = right.cells[0].0.clone();
            right.encode(w.page_mut(right_id)?);
            node.encode(w.page_mut(id)?);
            Ok((found, Some((sep, right_id))))
        }
        KIND_INTERNAL => {
            let (i, child) = child_for(&page, key);
            drop(page);
            let (replaced, split) = insert_rec(w, child, key, val)?;
            let Some((sep, new_child)) = split else { return Ok((replaced, None)) };
            let mut node = InternalNode::decode(&*w.page(id)?);
            if i < node.cells.len() {
                node.cells[i].1 = new_child;
                node.cells.insert(i, (sep, child));
            } else {
                node.cells.push((sep, child));
                node.right = new_child;
            }
            if node.size() <= PAGE_SIZE {
                node.encode(w.page_mut(id)?);
                return Ok((replaced, None));
            }
            let sizes: Vec<usize> = node.cells.iter().map(InternalNode::cell_size).collect();
            let m = split_point(&sizes).min(node.cells.len() - 1);
            let mut right_cells = node.cells.split_off(m);
            let (up_key, mid_child) = right_cells.remove(0);
            let right = InternalNode { cells: right_cells, right: node.right };
            node.right = mid_child;
            let right_id = w.alloc()?;
            right.encode(w.page_mut(right_id)?);
            node.encode(w.page_mut(id)?);
            Ok((replaced, Some((up_key, right_id))))
        }
        k => Err(err!(Corrupt, "unexpected page kind {k} in B+tree")),
    }
}

/// Delete a key. Returns true if it existed. Nodes are not merged (lazy deletion);
/// empty leaves stay in the leaf chain and are skipped by scans.
pub fn delete<W: PageWrite + ?Sized>(w: &mut W, root: PageId, key: &[u8]) -> Result<bool> {
    let mut id = root;
    loop {
        let page = w.page(id)?;
        match kind(&page) {
            KIND_LEAF => {
                let (pos, found) = lower_bound(&page, key);
                if !found {
                    return Ok(false);
                }
                let mut node = LeafNode::decode(&page);
                drop(page);
                let (_, v) = node.cells.remove(pos);
                if let Stored::Overflow { first, .. } = v {
                    free_overflow(w, first)?;
                }
                node.encode(w.page_mut(id)?);
                return Ok(true);
            }
            KIND_INTERNAL => id = child_for(&page, key).1,
            k => return Err(err!(Corrupt, "unexpected page kind {k} in B+tree")),
        }
    }
}

/// Free every page of a tree, including the root.
pub fn destroy<W: PageWrite + ?Sized>(w: &mut W, root: PageId) -> Result<()> {
    let page = w.page(root)?;
    match kind(&page) {
        KIND_LEAF => {
            let mut chains = Vec::new();
            for i in 0..ncells(&page) {
                if let ValRef::Overflow { first, .. } = leaf_val(&page, i) {
                    chains.push(first);
                }
            }
            drop(page);
            for c in chains {
                free_overflow(w, c)?;
            }
        }
        KIND_INTERNAL => {
            let mut children: Vec<PageId> = (0..ncells(&page)).map(|i| cell_u32(&page, i)).collect();
            children.push(link(&page));
            drop(page);
            for c in children {
                destroy(w, c)?;
            }
        }
        k => return Err(err!(Corrupt, "unexpected page kind {k} in B+tree")),
    }
    w.free(root)
}

/// Remove every entry but keep the root page.
pub fn clear<W: PageWrite + ?Sized>(w: &mut W, root: PageId) -> Result<()> {
    let page = w.page(root)?;
    if kind(&page) == KIND_INTERNAL {
        let mut children: Vec<PageId> = (0..ncells(&page)).map(|i| cell_u32(&page, i)).collect();
        children.push(link(&page));
        drop(page);
        for c in children {
            destroy(w, c)?;
        }
    } else {
        let chains: Vec<PageId> = (0..ncells(&page))
            .filter_map(|i| match leaf_val(&page, i) {
                ValRef::Overflow { first, .. } => Some(first),
                _ => None,
            })
            .collect();
        drop(page);
        for c in chains {
            free_overflow(w, c)?;
        }
    }
    init_leaf(w.page_mut(root)?);
    Ok(())
}

/// Forward cursor over a key range `[start, end)`.
pub struct Cursor {
    page: Option<Arc<PageBuf>>,
    idx: usize,
    end: Option<Vec<u8>>,
}

impl Cursor {
    /// Position at the first key >= `start` (or the very first key).
    pub fn seek<R: PageRead + ?Sized>(r: &R, root: PageId, start: Option<&[u8]>, end: Option<Vec<u8>>) -> Result<Cursor> {
        let mut page = r.page(root)?;
        loop {
            match kind(&page) {
                KIND_LEAF => {
                    let idx = match start {
                        Some(k) => lower_bound(&page, k).0,
                        None => 0,
                    };
                    return Ok(Cursor { page: Some(page), idx, end });
                }
                KIND_INTERNAL => {
                    let child = match start {
                        Some(k) => child_for(&page, k).1,
                        None => {
                            if ncells(&page) > 0 {
                                cell_u32(&page, 0)
                            } else {
                                link(&page)
                            }
                        }
                    };
                    page = r.page(child)?;
                }
                k => return Err(err!(Corrupt, "unexpected page kind {k} in B+tree")),
            }
        }
    }

    fn advance<R: PageRead + ?Sized>(&mut self, r: &R) -> Result<bool> {
        loop {
            let Some(page) = &self.page else { return Ok(false) };
            if self.idx < ncells(page) {
                if let Some(end) = &self.end {
                    if cell_key(page, self.idx) >= end.as_slice() {
                        self.page = None;
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
            let next = link(page);
            if next == 0 {
                self.page = None;
                return Ok(false);
            }
            self.page = Some(r.page(next)?);
            self.idx = 0;
        }
    }

    pub fn next<R: PageRead + ?Sized>(&mut self, r: &R) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        if !self.advance(r)? {
            return Ok(None);
        }
        let page = self.page.as_ref().unwrap();
        let key = cell_key(page, self.idx).to_vec();
        let val = load_val(r, leaf_val(page, self.idx))?;
        self.idx += 1;
        Ok(Some((key, val)))
    }

    /// Like `next`, but skips loading the value (for index scans).
    pub fn next_key<R: PageRead + ?Sized>(&mut self, r: &R) -> Result<Option<Vec<u8>>> {
        if !self.advance(r)? {
            return Ok(None);
        }
        let page = self.page.as_ref().unwrap();
        let key = cell_key(page, self.idx).to_vec();
        self.idx += 1;
        Ok(Some(key))
    }
}

/// Tree statistics: (depth, leaf pages, total pages).
pub fn stats<R: PageRead + ?Sized>(r: &R, root: PageId) -> Result<(usize, usize, usize)> {
    fn rec<R: PageRead + ?Sized>(r: &R, id: PageId, depth: usize, out: &mut (usize, usize, usize)) -> Result<()> {
        let p = r.page(id)?;
        out.2 += 1;
        out.0 = out.0.max(depth);
        if kind(&p) == KIND_LEAF {
            out.1 += 1;
            for i in 0..ncells(&p) {
                if let ValRef::Overflow { len, .. } = leaf_val(&p, i) {
                    out.2 += (len as usize).div_ceil(OVF_CAP);
                }
            }
        } else {
            for i in 0..ncells(&p) {
                rec(r, cell_u32(&p, i), depth + 1, out)?;
            }
            rec(r, link(&p), depth + 1, out)?;
        }
        Ok(())
    }
    let mut out = (0, 0, 0);
    rec(r, root, 1, &mut out)?;
    Ok(out)
}
