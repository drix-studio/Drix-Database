//! Buffer pool: a fixed-capacity page cache with CLOCK (second-chance) eviction.

use crate::store::{PageBuf, PageId};
use std::collections::HashMap;
use std::sync::Arc;

struct Slot {
    id: PageId,
    page: Arc<PageBuf>,
    referenced: bool,
}

pub struct Cache {
    slots: Vec<Slot>,
    index: HashMap<PageId, usize>,
    hand: usize,
    capacity: usize,
}

impl Cache {
    pub fn new(capacity: usize) -> Self {
        Cache { slots: Vec::with_capacity(capacity), index: HashMap::with_capacity(capacity), hand: 0, capacity }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn get(&mut self, id: PageId) -> Option<Arc<PageBuf>> {
        let &i = self.index.get(&id)?;
        let slot = &mut self.slots[i];
        slot.referenced = true;
        Some(slot.page.clone())
    }

    pub fn insert(&mut self, id: PageId, page: Arc<PageBuf>) {
        if let Some(&i) = self.index.get(&id) {
            self.slots[i].page = page;
            self.slots[i].referenced = true;
            return;
        }
        if self.slots.len() < self.capacity {
            self.index.insert(id, self.slots.len());
            self.slots.push(Slot { id, page, referenced: true });
            return;
        }
        // CLOCK sweep: clear reference bits until we find a victim.
        loop {
            let slot = &mut self.slots[self.hand];
            if slot.referenced {
                slot.referenced = false;
                self.hand = (self.hand + 1) % self.capacity;
            } else {
                self.index.remove(&slot.id);
                *slot = Slot { id, page, referenced: true };
                self.index.insert(id, self.hand);
                self.hand = (self.hand + 1) % self.capacity;
                return;
            }
        }
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
        self.hand = 0;
    }
}
