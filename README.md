# DrixDB

A SQL database written from scratch in Rust, with its own server, row level security, SQL functions, an auto‑generated REST API, realtime subscriptions, backups and a built‑in Studio that runs in the browser, on your phone (PWA) and as a desktop app.

No Postgres, SQLite or other database underneath: the storage engine, B+trees, write‑ahead log, SQL parser, planner, executor, security model and server are all part of this repository.

```
            ┌──────────── Drix DB (React + TypeScript) ──────────┐
            │      Web  ·  Phone (PWA)  ·  Desktop (Tauri)           │
            └──────────────────────┬─────────────────────────────────┘
                     HTTP / JSON   │   WebSocket
┌──────────────────────────────────▼─────────────────────────────────┐
│ drixd   auth · /v1/sql · auto REST · realtime · backups · metrics  │
├────────────────────────────────────────────────────────────────────┤
│ drix-engine   planner · executor · constraints · RLS · functions   │
├────────────────────────────────────────────────────────────────────┤
│ drix-sql      hand-written lexer + recursive-descent / Pratt parser │
├────────────────────────────────────────────────────────────────────┤
│ drix-storage  8 KB pages · buffer pool · B+trees · WAL · recovery  │
└────────────────────────────────────────────────────────────────────┘
```

## Quick start

Requirements: Rust 1.80+ and Node 18+ (only to build the Studio).

```bash
# 1. build the Studio (it is embedded into the server binary)
cd studio && npm install && npm run build && cd ..

# 2. build and start the server
cargo build --release
./target/release/drixd --data-dir ./drix-data
```

On first start a superuser `admin` is created and its password is printed once (or pass `--admin-password`). Open **http://127.0.0.1:7070** for the Studio.

Load the demo project (teams, projects, tasks, users and RLS policies):

```bash
./target/release/drix -f examples/demo.sql
```

### The `drix` shell

```bash
./target/release/drix                 # interactive, prompts for the password
./target/release/drix -c "SELECT now()"
./target/release/drix -u alice -f script.sql
./target/release/drix -d webshop      # connect to another database
```

Meta‑commands: `\dt` tables, `\d <table>` describe, `\dp <table>` policies, `\du` roles, `\df` functions, `\l` databases, `\c <db>` switch database, `\timing`, `\x`, `\i file`, `\q`. Transactions (`BEGIN … COMMIT`) can span several lines and commands.

### Phone and desktop

* **Phone:** open the Studio URL in Safari or Chrome and choose *Add to Home Screen*. The layout switches to a bottom tab bar, tables become cards, and dialogs become sheets.
* **Desktop app:** `./install.sh --desktop` builds `Drix DB.app` (`.deb`/`.AppImage` on Linux, `.msi` on Windows); open it with `./start.sh --desktop`. The app ships with its own `drixd`:
  * If a server is already running on port 7070 (e.g. `./start.sh`), the app connects to it.
  * Otherwise it starts a private local database in the app's data folder (`~/Library/Application Support/dev.drix.studio/` on macOS) and stops it cleanly when you quit.
  * On first launch it generates the admin password, saves it in `admin-password` in that folder (only you can read it), and fills it in on the sign-in screen.
  * `DRIX_PORT` changes the port, and `cd desktop && npm run build:dmg` also builds a `.dmg` installer.

## Features

**SQL**: `CREATE/ALTER/DROP TABLE`, `PRIMARY KEY`, `UNIQUE`, `NOT NULL`, `DEFAULT`, `CHECK`, `FOREIGN KEY … ON DELETE CASCADE | SET NULL | RESTRICT`, `SERIAL`, indexes (unique, composite), `INSERT … ON CONFLICT … RETURNING`, `UPDATE/DELETE … RETURNING`, joins (inner, left, right, cross, `USING`), `GROUP BY/HAVING`, aggregates, `DISTINCT`, correlated and uncorrelated sub‑queries (`IN`, `EXISTS`, scalar), `CASE`, `LIKE/ILIKE`, JSON `->`/`->>`, `BEGIN/COMMIT/ROLLBACK`, `EXPLAIN [ANALYZE]`, `TRUNCATE`, `VACUUM`. Types: `BOOL INT BIGINT FLOAT DECIMAL TEXT VARCHAR(n) TIMESTAMP DATE UUID JSON BYTES`. See [docs/SQL.md](docs/SQL.md).

**Security**: users and roles with Argon2id passwords, `GRANT/REVOKE` per table, role membership, row level security with `CREATE POLICY … USING … WITH CHECK`, `SECURITY DEFINER` functions, `current_user_id()` / `auth.uid()`. The same rules apply to SQL, REST and realtime.

**Functions**: `CREATE FUNCTION name(args) RETURNS type [IMMUTABLE|STABLE|VOLATILE] [SECURITY DEFINER] AS $$ SELECT … $$`, usable anywhere in queries and in policies. Recursive functions work. About 70 built‑in functions.

**Databases**: one server holds any number of isolated databases (projects), each with its own tables, users, policies, API keys and backups. Switch between them from the title bar in the Studio, with `-d`/`\c` in the shell, or with the `x-drix-database` header / `?db=` in the API.

**Server**: JSON API, login tokens (HS256) and API keys (`anon` respects RLS, `service` has full access), an auto REST API for every table with PostgREST‑style filters, realtime change feeds over WebSocket filtered by RLS, online snapshots with restore and download, metrics, query history and saved queries. See [docs/API.md](docs/API.md).

**Studio**: overview dashboard with live metrics, a virtualized table editor (inline editing, filters, sorting, live updates, a create‑table designer with column presets, RLS and an own‑rows policy in one step; forms open as drawers from the right), a SQL editor (CodeMirror, schema autocomplete, tabs, history, saved queries, EXPLAIN plan tree, CSV/JSON export), an ER diagram of the schema, a database switcher and manager, users/roles/grants/API keys, a policy editor with templates and *test as role*, functions with a test runner, a realtime inspector, backups and logs, a ⌘K command palette, and light/dark themes.

## How it works

* **Storage** (`crates/drix-storage`). The database is one file of 8 KB pages. Tables and indexes are B+trees with slotted pages and overflow chains for large values. Keys use an order‑preserving binary encoding, so comparisons are plain `memcmp`.
* **Durability.** Commits append page images and a commit record to the WAL with CRC32 checksums and `fsync` before anything is published. Crash recovery replays complete transactions and ignores torn tails. Checkpoints truncate the WAL.
* **Concurrency.** One writer at a time. Readers run on the last committed snapshot and are never blocked by an open write transaction: the writer's pages are copy‑on‑write and private until commit.
* **Query engine** (`crates/drix-engine`). AST → bound plan. Predicates are pushed down to scans. Index selection covers equality prefixes, `IN` and ranges. Equi‑joins use hash joins. Aggregation is hash based. RLS predicates are injected into every scan of a protected table, and policies may contain sub‑queries and function calls; recursion between policies is detected.

## Performance

`cargo run --release -p drix-engine --example bench` (Apple Silicon, fsync on):

| Workload | Throughput |
|---|---|
| Bulk insert, 1 transaction | ~225,000 rows/s |
| Point lookup by primary key (full SQL round trip in‑process) | ~100,000 queries/s |
| Update by primary key | ~26,000 rows/s |
| Range scan of 100 rows via index | ~9,700 queries/s |
| Single‑row autocommit insert (one fsync each) | ~230/s (bounded by the disk's fsync) |

## Development

```bash
cargo test --workspace            # unit tests, B+tree property tests, WAL recovery, SQL logic tests
cd studio && npm run dev          # Studio with hot reload, proxies /v1 to 127.0.0.1:7070
```

SQL behaviour is specified by the files in [`tests/sql`](tests/sql); add a `.test` file to add coverage.

| Path | What |
|---|---|
| `crates/drix-core` | values, types, errors, row and key encodings |
| `crates/drix-storage` | pager, buffer pool, WAL, B+tree |
| `crates/drix-sql` | lexer, parser, AST |
| `crates/drix-engine` | catalog, planner, executor, DML/DDL, RLS, functions, sessions |
| `crates/drix-server` | `drixd`: HTTP API, REST, realtime, auth, backups |
| `crates/drix-cli` | `drix` shell |
| `studio/` | Drix DB (React, Vite, PWA) |
| `desktop/` | Tauri wrapper for the Studio |

## Current limitations

These are honest v1 boundaries, and good next steps:

* A single writer at a time (readers are concurrent). MVCC with concurrent writers is the next big step.
* No `UNION`, CTEs (`WITH`), window functions or `FULL JOIN` yet.
* B+tree nodes are not merged after deletes. `VACUUM` rebuilds tables to reclaim space.
* No `INTERVAL` type, and timestamps are stored in UTC.
* There is no TLS in `drixd`; put it behind a reverse proxy (Caddy, nginx) for remote access.
* Rebuilding replaces `target/release/drixd`, and macOS kills a running copy of it, so stop the server before running `./install.sh` (the script checks this).
