//! Simple throughput benchmark.  Run with:
//!   cargo run --release -p drix-engine --example bench
use drix_engine::{Engine, EngineOptions, Session};
use drix_storage::StoreOptions;
use std::time::Instant;

fn run(engine: &Engine, s: &mut Session, sql: &str) {
    for o in engine.execute(s, sql) {
        if let Err(e) = o.result {
            panic!("{sql}: {e}");
        }
    }
}

fn report(name: &str, ops: usize, start: Instant) {
    let secs = start.elapsed().as_secs_f64();
    println!("{name:<44} {ops:>9} ops  {:>9.1} ms  {:>12.0} ops/s", secs * 1000.0, ops as f64 / secs);
}

fn main() {
    let dir = std::env::temp_dir().join(format!("drix-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let opts = EngineOptions { store: StoreOptions { fsync: true, ..Default::default() }, admin_password: Some("benchmark-pw".into()), ..Default::default() };
    let (engine, _) = Engine::open(&dir, opts).unwrap();
    let mut s = engine.session_for("admin").unwrap();
    run(&engine, &mut s, "CREATE TABLE users (id BIGINT PRIMARY KEY, email TEXT NOT NULL, age INT, score FLOAT, city TEXT)");
    run(&engine, &mut s, "CREATE INDEX users_city ON users (city)");
    let cities = ["Copenhagen", "Aarhus", "Odense", "Aalborg", "Esbjerg", "Berlin", "Oslo", "Stockholm"];

    // 1. bulk insert in one transaction, 1000 rows per statement
    let n = 200_000;
    let t = Instant::now();
    run(&engine, &mut s, "BEGIN");
    for chunk in (0..n).collect::<Vec<_>>().chunks(1000) {
        let vals: Vec<String> = chunk
            .iter()
            .map(|i| format!("({i}, 'user{i}@example.com', {}, {}, '{}')", 18 + i % 60, (i * 7 % 1000) as f64 / 10.0, cities[i % 8]))
            .collect();
        run(&engine, &mut s, &format!("INSERT INTO users VALUES {}", vals.join(",")));
    }
    run(&engine, &mut s, "COMMIT");
    report("bulk insert (1 txn, 1000 rows/stmt)", n, t);

    // 2. single-row autocommit inserts (each one fsyncs the WAL)
    let m = 2_000;
    let t = Instant::now();
    for i in 0..m {
        let id = n + i;
        run(&engine, &mut s, &format!("INSERT INTO users VALUES ({id}, 'x{id}@example.com', 30, 1.5, 'Oslo')"));
    }
    report("single-row insert, autocommit + fsync", m, t);

    // 3. point lookups by primary key
    let q = 50_000;
    let t = Instant::now();
    for i in 0..q {
        let id = (i * 7919) % n;
        run(&engine, &mut s, &format!("SELECT email FROM users WHERE id = {id}"));
    }
    report("point lookup by primary key", q, t);

    // 4. range scan via index
    let r = 2_000;
    let t = Instant::now();
    for i in 0..r {
        let lo = (i * 97) % (n - 100);
        run(&engine, &mut s, &format!("SELECT count(*) FROM users WHERE id BETWEEN {lo} AND {}", lo + 100));
    }
    report("range scan, 100 rows via index", r, t);

    // 5. secondary index equality
    let t = Instant::now();
    for i in 0..20 {
        run(&engine, &mut s, &format!("SELECT count(*) FROM users WHERE city = '{}'", cities[i % 8]));
    }
    report("secondary index lookup (25k rows each)", 20, t);

    // 6. full scan + aggregate
    let t = Instant::now();
    for _ in 0..5 {
        run(&engine, &mut s, "SELECT city, count(*), avg(age), max(score) FROM users GROUP BY city");
    }
    report("full scan + GROUP BY (202k rows)", 5, t);

    // 7. update by primary key
    let u = 5_000;
    let t = Instant::now();
    run(&engine, &mut s, "BEGIN");
    for i in 0..u {
        run(&engine, &mut s, &format!("UPDATE users SET score = score + 1 WHERE id = {}", (i * 31) % n));
    }
    run(&engine, &mut s, "COMMIT");
    report("update by primary key (1 txn)", u, t);

    let st = engine.store().stats();
    println!("\ndata file: {:.1} MB, {} pages, cache hits {} / disk reads {}", st.file_bytes as f64 / 1e6, st.page_count, st.cache_hits, st.disk_reads);
    drop(s);
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}
