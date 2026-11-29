use drix_storage::{btree, Store, StoreOptions};
use rand::{Rng, SeedableRng};
use std::collections::BTreeMap;

fn tmpdir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("drix-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn opts() -> StoreOptions {
    StoreOptions { fsync: false, cache_pages: 256, ..Default::default() }
}

#[test]
fn randomized_against_btreemap() {
    let dir = tmpdir("rand");
    let store = Store::open(&dir, opts()).unwrap();
    let mut model = BTreeMap::new();
    let mut rng = rand::rngs::StdRng::seed_from_u64(7);
    let mut w = store.begin_write();
    let root = btree::create(&mut w).unwrap();
    w.commit().unwrap();

    for round in 0..20 {
        let mut w = store.begin_write();
        for _ in 0..1500 {
            let k: u32 = rng.gen_range(0..5000);
            let key = format!("key-{k:08}").into_bytes();
            if rng.gen_bool(0.7) {
                // occasionally very large values to exercise overflow pages
                let len = if rng.gen_bool(0.02) { rng.gen_range(3000..30000) } else { rng.gen_range(0..200) };
                let val: Vec<u8> = (0..len).map(|i| (i as u8).wrapping_add(k as u8)).collect();
                btree::insert(&mut w, root, &key, &val).unwrap();
                model.insert(key, val);
            } else {
                let existed = btree::delete(&mut w, root, &key).unwrap();
                assert_eq!(existed, model.remove(&key).is_some());
            }
        }
        if round % 5 == 4 {
            w.rollback();
            // reload model from committed state
            let r = store.begin_read();
            let mut c = btree::Cursor::seek(&r, root, None, None).unwrap();
            model.clear();
            while let Some((k, v)) = c.next(&r).unwrap() {
                model.insert(k, v);
            }
            continue;
        }
        w.commit().unwrap();
    }

    let r = store.begin_read();
    let mut c = btree::Cursor::seek(&r, root, None, None).unwrap();
    let mut got = Vec::new();
    while let Some(kv) = c.next(&r).unwrap() {
        got.push(kv);
    }
    let want: Vec<_> = model.clone().into_iter().collect();
    assert_eq!(got.len(), want.len());
    assert!(got == want);
    for (k, v) in model.iter().take(200) {
        assert_eq!(btree::get(&r, root, k).unwrap().as_ref(), Some(v));
    }
    // range scan
    let start = b"key-00001000".to_vec();
    let end = b"key-00002000".to_vec();
    let mut c = btree::Cursor::seek(&r, root, Some(&start), Some(end.clone())).unwrap();
    let mut n = 0;
    while let Some((k, _)) = c.next(&r).unwrap() {
        assert!(k >= start && k < end);
        n += 1;
    }
    assert_eq!(n, model.range(start..end).count());
    drop(r);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn survives_reopen_and_wal_replay() {
    let dir = tmpdir("wal");
    {
        let store = Store::open(&dir, StoreOptions { fsync: true, ..opts() }).unwrap();
        let mut w = store.begin_write();
        let root = btree::create(&mut w).unwrap();
        assert_eq!(root, 2);
        for i in 0..5000u32 {
            btree::insert(&mut w, root, &i.to_be_bytes(), format!("v{i}").as_bytes()).unwrap();
        }
        w.commit().unwrap();
        // an uncommitted transaction must vanish
        let mut w = store.begin_write();
        btree::insert(&mut w, root, b"ghost", b"boo").unwrap();
        w.rollback();
    }
    // Simulate a crash where the data file lost the last writes but the WAL survived:
    // the WAL was not checkpointed, so reopening must replay it.
    let store = Store::open(&dir, opts()).unwrap();
    let r = store.begin_read();
    assert_eq!(btree::get(&r, 2, &42u32.to_be_bytes()).unwrap().unwrap(), b"v42");
    assert_eq!(btree::get(&r, 2, b"ghost").unwrap(), None);
    let mut c = btree::Cursor::seek(&r, 2, None, None).unwrap();
    let mut n = 0;
    while c.next(&r).unwrap().is_some() {
        n += 1;
    }
    assert_eq!(n, 5000);
    drop(r);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn torn_wal_tail_is_ignored() {
    let dir = tmpdir("torn");
    {
        let store = Store::open(&dir, opts()).unwrap();
        let mut w = store.begin_write();
        let root = btree::create(&mut w).unwrap();
        btree::insert(&mut w, root, b"a", b"1").unwrap();
        w.commit().unwrap();
        store.checkpoint().unwrap();
        let mut w = store.begin_write();
        btree::insert(&mut w, root, b"b", b"2").unwrap();
        w.commit().unwrap();
    }
    // Corrupt the end of the WAL (simulates a crash mid-write of the last transaction).
    let wal = dir.join(drix_storage::WAL_FILE);
    let mut bytes = std::fs::read(&wal).unwrap();
    let n = bytes.len();
    bytes.truncate(n - 5);
    std::fs::write(&wal, &bytes).unwrap();
    // Also roll the data file back to the checkpoint state is not possible here, but the
    // store must still open cleanly and keep the checkpointed data.
    let store = Store::open(&dir, opts()).unwrap();
    let r = store.begin_read();
    assert_eq!(btree::get(&r, 2, b"a").unwrap().unwrap(), b"1");
    drop(r);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn freed_pages_are_reused() {
    let dir = tmpdir("free");
    let store = Store::open(&dir, opts()).unwrap();
    let mut w = store.begin_write();
    let root = btree::create(&mut w).unwrap();
    for i in 0..3000u32 {
        btree::insert(&mut w, root, &i.to_be_bytes(), &[7u8; 100]).unwrap();
    }
    w.commit().unwrap();
    let before = store.meta().page_count;
    let mut w = store.begin_write();
    btree::clear(&mut w, root).unwrap();
    w.commit().unwrap();
    let mut w = store.begin_write();
    for i in 0..3000u32 {
        btree::insert(&mut w, root, &i.to_be_bytes(), &[7u8; 100]).unwrap();
    }
    w.commit().unwrap();
    assert!(store.meta().page_count <= before + 2, "pages were not reused");
    std::fs::remove_dir_all(&dir).ok();
}
