//! The engine façade: sessions, transactions and statement dispatch.

use crate::catalog::{Catalog, RoleDef};
use crate::context::{Ctx, Env, Identity, Shared};
use crate::dml::{self, Tx};
use crate::eval::{eval_bool, identity_for};
use crate::exec;
use crate::planner::{self, Scope};
use crate::result::{ChangeEvent, ColumnInfo, QueryResult, StatementOutcome};
use crate::{auth, ddl};
use drix_core::{err, Result, Row, Value};
use drix_sql::ast::{PolicyCommand, Privilege, Statement};
use drix_storage::{PageRead, Store, StoreOptions, WriteTxn};
use parking_lot::RwLock;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type ChangeListener = Arc<dyn Fn(&[ChangeEvent]) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub store: StoreOptions,
    /// Name of the superuser created on first start.
    pub admin_user: String,
    /// Password for that superuser (generated if None).
    pub admin_password: Option<String>,
    /// How long a statement waits for the write lock.
    pub write_timeout: Duration,
}

impl Default for EngineOptions {
    fn default() -> Self {
        EngineOptions {
            store: StoreOptions::default(),
            admin_user: "admin".into(),
            admin_password: None,
            write_timeout: Duration::from_secs(15),
        }
    }
}

/// Information about a freshly created database.
#[derive(Debug, Clone)]
pub struct Bootstrap {
    pub admin_user: String,
    pub admin_password: String,
}

#[derive(Default)]
pub struct EngineStats {
    pub statements: AtomicU64,
    pub errors: AtomicU64,
    pub rows_returned: AtomicU64,
    pub rows_written: AtomicU64,
    pub rows_scanned: AtomicU64,
    pub busy_micros: AtomicU64,
}

struct TxnState {
    w: WriteTxn,
    catalog: Catalog,
    base: Arc<Catalog>,
    changes: Vec<ChangeEvent>,
    failed: bool,
    started: Instant,
}

/// A client session. Holds the identity and, between BEGIN and COMMIT, the open transaction.
pub struct Session {
    pub identity: Identity,
    txn: Option<TxnState>,
}

impl Session {
    pub fn new(identity: Identity) -> Session {
        Session { identity, txn: None }
    }

    pub fn system() -> Session {
        Session::new(Identity::system())
    }

    pub fn in_transaction(&self) -> bool {
        self.txn.is_some()
    }

    /// Seconds since the open transaction started.
    pub fn transaction_age(&self) -> Option<Duration> {
        self.txn.as_ref().map(|t| t.started.elapsed())
    }

    /// Abort any open transaction.
    pub fn rollback(&mut self) {
        self.txn = None;
    }
}

pub struct Engine {
    store: Arc<Store>,
    catalog: RwLock<Arc<Catalog>>,
    listeners: RwLock<Vec<ChangeListener>>,
    pub stats: EngineStats,
    write_timeout: Duration,
    started: Instant,
}

fn now_micros() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

fn random_password() -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut r = rand::thread_rng();
    (0..20).map(|_| CHARS[r.gen_range(0..CHARS.len())] as char).collect()
}

impl Engine {
    /// Open or create a database directory.
    pub fn open(dir: impl AsRef<Path>, opts: EngineOptions) -> Result<(Arc<Engine>, Option<Bootstrap>)> {
        let store = Store::open(dir, opts.store.clone())?;
        let catalog = {
            let r = store.begin_read();
            Catalog::load(&r, r.meta.catalog_root)?
        };
        let engine = Arc::new(Engine {
            store,
            catalog: RwLock::new(Arc::new(catalog)),
            listeners: RwLock::new(Vec::new()),
            stats: EngineStats::default(),
            write_timeout: opts.write_timeout,
            started: Instant::now(),
        });
        let mut boot = None;
        if engine.catalog.read().roles.is_empty() {
            let password = opts.admin_password.clone().unwrap_or_else(random_password);
            let hash = auth::hash_password(&password)?;
            let now = now_micros();
            engine.update_catalog(|cat| {
                let mk = |name: &str, login: bool, superuser: bool, hash: Option<String>, builtin: bool| RoleDef {
                    name: name.into(),
                    id: uuid::Uuid::new_v4().to_string(),
                    login,
                    superuser,
                    bypass_rls: superuser,
                    password_hash: hash,
                    member_of: vec![],
                    builtin,
                    created_at: now,
                };
                cat.roles.insert(opts.admin_user.clone(), mk(&opts.admin_user, true, true, Some(hash), true));
                cat.roles.insert("anon".into(), mk("anon", false, false, None, true));
                cat.roles.insert("authenticated".into(), mk("authenticated", false, false, None, true));
                cat.roles.insert("service_role".into(), mk("service_role", false, true, None, true));
                Ok(())
            })?;
            boot = Some(Bootstrap { admin_user: opts.admin_user.clone(), admin_password: password });
        }
        Ok((engine, boot))
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        self.catalog.read().clone()
    }

    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn on_change(&self, f: ChangeListener) {
        self.listeners.write().push(f);
    }

    // ---------- sessions & auth ----------

    pub fn authenticate(&self, user: &str, password: &str) -> Result<Session> {
        let cat = self.catalog();
        let bad = || err!(Auth, "invalid username or password");
        let role = cat.roles.get(user).ok_or_else(bad)?;
        if !role.login {
            return Err(bad());
        }
        let hash = role.password_hash.as_ref().ok_or_else(bad)?;
        if !auth::verify_password(password, hash) {
            return Err(bad());
        }
        Ok(Session::new(identity_for(&cat, user)))
    }

    /// Session for an existing role (after token validation, or for API keys).
    pub fn session_for(&self, role: &str) -> Result<Session> {
        let cat = self.catalog();
        let r = cat.role(role)?;
        let mut id = identity_for(&cat, &r.name);
        if !r.login {
            id.roles.retain(|x| x != "authenticated");
        }
        Ok(Session::new(id))
    }

    // ---------- execution ----------

    fn begin_txn(&self) -> Result<TxnState> {
        let w = self
            .store
            .try_begin_write(self.write_timeout)
            .ok_or_else(|| err!(Transaction, "could not obtain the write lock within {:?}; another transaction is running", self.write_timeout))?;
        let base = self.catalog();
        Ok(TxnState { w, catalog: (*base).clone(), base, changes: Vec::new(), failed: false, started: Instant::now() })
    }

    fn commit(&self, t: TxnState) -> Result<()> {
        let TxnState { mut w, catalog, base, changes, .. } = t;
        if catalog != *base {
            let root = w.meta.catalog_root;
            catalog.persist(&mut w, root, &base)?;
        }
        let new_cat = Arc::new(catalog);
        let slot = &self.catalog;
        w.commit_with(|| *slot.write() = new_cat)?;
        if !changes.is_empty() {
            self.stats.rows_written.fetch_add(changes.len() as u64, Ordering::Relaxed);
            let listeners: Vec<ChangeListener> = self.listeners.read().clone();
            for l in listeners {
                l(&changes);
            }
        }
        Ok(())
    }

    /// Run a mutation of the catalog in its own transaction (used by the server for API keys etc.).
    pub fn update_catalog<T>(&self, f: impl FnOnce(&mut Catalog) -> Result<T>) -> Result<T> {
        let mut t = self.begin_txn()?;
        let out = f(&mut t.catalog)?;
        self.commit(t)?;
        Ok(out)
    }

    /// Execute a script of one or more statements. Stops at the first error.
    pub fn execute(&self, session: &mut Session, sql: &str) -> Vec<StatementOutcome> {
        let parsed = match drix_sql::parse_script(sql) {
            Ok(p) => p,
            Err(e) => {
                self.stats.errors.fetch_add(1, Ordering::Relaxed);
                if let Some(t) = session.txn.as_mut() {
                    t.failed = true;
                }
                return vec![StatementOutcome { sql: sql.trim().to_string(), result: Err(e), elapsed: Duration::ZERO, rows_scanned: 0 }];
            }
        };
        let mut out = Vec::with_capacity(parsed.len());
        for p in parsed {
            let start = Instant::now();
            let shared = Shared::default();
            let result = self.exec_statement(session, &p.statement, &shared);
            let elapsed = start.elapsed();
            let scanned = shared.rows_scanned.get();
            self.stats.statements.fetch_add(1, Ordering::Relaxed);
            self.stats.busy_micros.fetch_add(elapsed.as_micros() as u64, Ordering::Relaxed);
            self.stats.rows_scanned.fetch_add(scanned, Ordering::Relaxed);
            match &result {
                Ok(QueryResult::Rows { rows, .. }) => {
                    self.stats.rows_returned.fetch_add(rows.len() as u64, Ordering::Relaxed);
                }
                Err(_) => {
                    self.stats.errors.fetch_add(1, Ordering::Relaxed);
                }
                _ => {}
            }
            let failed = result.is_err();
            out.push(StatementOutcome { sql: p.sql, result, elapsed, rows_scanned: scanned });
            if failed {
                break;
            }
        }
        out
    }

    /// Convenience: run a script and return the last result (or the first error).
    pub fn query(&self, session: &mut Session, sql: &str) -> Result<QueryResult> {
        let mut outs = self.execute(session, sql);
        match outs.pop() {
            Some(o) => o.result,
            None => Ok(QueryResult::ok("EMPTY")),
        }
    }

    fn exec_statement(&self, session: &mut Session, stmt: &Statement, shared: &Shared) -> Result<QueryResult> {
        match stmt {
            Statement::Begin => {
                if session.txn.is_some() {
                    return Ok(QueryResult::with_message("BEGIN", "there is already a transaction in progress"));
                }
                session.txn = Some(self.begin_txn()?);
                Ok(QueryResult::ok("BEGIN"))
            }
            Statement::Commit => match session.txn.take() {
                None => Ok(QueryResult::with_message("COMMIT", "there is no transaction in progress")),
                Some(t) if t.failed => Ok(QueryResult::with_message("ROLLBACK", "transaction was aborted by an earlier error and has been rolled back")),
                Some(t) => {
                    self.commit(t)?;
                    Ok(QueryResult::ok("COMMIT"))
                }
            },
            Statement::Rollback => {
                if session.txn.take().is_none() {
                    return Ok(QueryResult::with_message("ROLLBACK", "there is no transaction in progress"));
                }
                Ok(QueryResult::ok("ROLLBACK"))
            }
            _ => {
                if let Some(mut t) = session.txn.take() {
                    if t.failed {
                        session.txn = Some(t);
                        return Err(err!(Transaction, "current transaction is aborted, commands ignored until end of transaction block (run ROLLBACK)"));
                    }
                    let r = self.run_in_txn(&mut t, stmt, &session.identity, shared);
                    if r.is_err() {
                        t.failed = true;
                    }
                    session.txn = Some(t);
                    return r;
                }
                if stmt.is_read_only() {
                    return self.run_read(stmt, &session.identity, shared);
                }
                let mut t = self.begin_txn()?;
                let r = self.run_in_txn(&mut t, stmt, &session.identity, shared)?;
                self.commit(t)?;
                Ok(r)
            }
        }
    }

    fn run_read(&self, stmt: &Statement, identity: &Identity, shared: &Shared) -> Result<QueryResult> {
        let r = self.store.begin_read();
        let cat = self.catalog();
        let ctx = Ctx::new(&r, &cat, identity, shared, now_micros());
        read_statement(&ctx, stmt)
    }

    fn run_in_txn(&self, t: &mut TxnState, stmt: &Statement, identity: &Identity, shared: &Shared) -> Result<QueryResult> {
        let mut tx = Tx {
            w: &mut t.w,
            cat: &mut t.catalog,
            changes: &mut t.changes,
            identity,
            shared,
            now: now_micros(),
        };
        match stmt {
            Statement::Select(_) | Statement::ShowTables | Statement::Explain { .. } => {
                let ctx = tx.ctx();
                read_statement(&ctx, stmt)
            }
            Statement::Insert(i) => dml::insert(&mut tx, i),
            Statement::Update(u) => dml::update(&mut tx, u),
            Statement::Delete(d) => dml::delete(&mut tx, d),
            Statement::CreateTable(c) => ddl::create_table(&mut tx, c),
            Statement::DropTable { names, if_exists } => ddl::drop_table(&mut tx, names, *if_exists),
            Statement::AlterTable { table, op } => ddl::alter_table(&mut tx, table, op),
            Statement::CreateIndex(c) => ddl::create_index(&mut tx, c),
            Statement::DropIndex { name, if_exists } => ddl::drop_index(&mut tx, name, *if_exists),
            Statement::TruncateTable { table } => ddl::truncate(&mut tx, table),
            Statement::CreateFunction(f) => ddl::create_function(&mut tx, f),
            Statement::DropFunction { name, if_exists } => ddl::drop_function(&mut tx, name, *if_exists),
            Statement::CreatePolicy(p) => ddl::create_policy(&mut tx, p),
            Statement::DropPolicy { name, table, if_exists } => ddl::drop_policy(&mut tx, name, table, *if_exists),
            Statement::CreateRole(r) => ddl::create_role(&mut tx, r),
            Statement::AlterRole(r) => ddl::alter_role(&mut tx, r),
            Statement::DropRole { name, if_exists } => ddl::drop_role(&mut tx, name, *if_exists),
            Statement::Grant(g) => ddl::grant(&mut tx, g, false),
            Statement::Revoke(g) => ddl::grant(&mut tx, g, true),
            Statement::GrantRole { role, to } => ddl::grant_role(&mut tx, role, to, false),
            Statement::RevokeRole { role, from } => ddl::grant_role(&mut tx, role, from, true),
            Statement::Vacuum { table } => ddl::vacuum(&mut tx, table.as_deref()),
            Statement::Begin | Statement::Commit | Statement::Rollback => unreachable!(),
        }
    }

    // ---------- realtime support ----------

    /// Can `identity` see this row of `table` (SELECT privilege + RLS)?
    pub fn row_visible(&self, identity: &Identity, table: &str, row: &Row) -> bool {
        let r = self.store.begin_read();
        let cat = self.catalog();
        let Ok(t) = cat.table(table) else { return false };
        let shared = Shared::default();
        let ctx = Ctx::new(&r, &cat, identity, &shared, now_micros());
        if !planner::has_privilege(&ctx, t, Privilege::Select) {
            return false;
        }
        match planner::rls_predicate(&ctx, t, PolicyCommand::Select, false) {
            Ok(None) => true,
            Ok(Some(pred)) => {
                let mut full = row.clone();
                full.resize(t.columns.len(), Value::Null);
                eval_bool(&pred, &Env::new(&full, None), &ctx).unwrap_or(false)
            }
            Err(_) => false,
        }
    }

    // ---------- backups ----------

    pub fn backup_to(&self, dest: &Path) -> Result<u64> {
        self.store.backup_to(dest)
    }

    pub fn restore_from(&self, src: &Path) -> Result<()> {
        let slot = &self.catalog;
        self.store.restore_from(src, |pages: &dyn PageRead| {
            let root = {
                let meta_page = pages.page(0)?;
                u32::from_le_bytes(meta_page[24..28].try_into().unwrap())
            };
            let cat = Catalog::load(pages, root)?;
            *slot.write() = Arc::new(cat);
            Ok(())
        })
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.store.checkpoint()
    }

    // ---------- introspection ----------

    /// Schema visible to `identity`, as JSON for the Studio and REST API.
    pub fn schema(&self, identity: &Identity) -> serde_json::Value {
        let cat = self.catalog();
        let visible = |t: &crate::catalog::TableDef| {
            identity.superuser || identity.roles.iter().any(|r| t.grants.contains_key(r)) || t.grants.contains_key("public")
        };
        let tables: Vec<serde_json::Value> = cat
            .tables
            .values()
            .filter(|t| visible(t))
            .map(|t| {
                let pk: Vec<String> = t.primary_key().map(|p| p.columns.clone()).unwrap_or_default();
                json!({
                    "name": t.name,
                    "columns": t.columns.iter().map(|c| json!({
                        "name": c.name,
                        "type": c.ty,
                        "type_display": c.type_display,
                        "nullable": c.nullable,
                        "default": if c.serial { Some(format!("nextval({})", c.name)) } else { c.default.clone() },
                        "serial": c.serial,
                        "primary_key": pk.contains(&c.name),
                        "max_length": c.max_len,
                    })).collect::<Vec<_>>(),
                    "primary_key": pk,
                    "indexes": t.indexes.iter().map(|i| json!({
                        "name": i.name, "columns": i.columns, "unique": i.unique, "primary": i.primary
                    })).collect::<Vec<_>>(),
                    "foreign_keys": t.foreign_keys,
                    "checks": t.checks,
                    "rls_enabled": t.rls_enabled,
                    "policies": if identity.superuser { serde_json::to_value(&t.policies).unwrap() } else { json!([]) },
                    "grants": if identity.superuser { serde_json::to_value(&t.grants).unwrap() } else { json!({}) },
                    "row_count": t.row_count,
                    "created_at": drix_core::format_timestamp(t.created_at, true),
                })
            })
            .collect();
        let functions: Vec<serde_json::Value> = cat
            .functions
            .values()
            .map(|f| {
                json!({
                    "name": f.name,
                    "params": f.params.iter().map(|(n, t)| json!({"name": n, "type": t})).collect::<Vec<_>>(),
                    "returns": f.returns,
                    "body": f.body,
                    "volatility": f.volatility,
                    "security_definer": f.security_definer,
                    "owner": f.owner,
                    "created_at": drix_core::format_timestamp(f.created_at, true),
                })
            })
            .collect();
        let roles: Vec<serde_json::Value> = if identity.superuser {
            cat.roles
                .values()
                .map(|r| {
                    json!({
                        "name": r.name,
                        "id": r.id,
                        "login": r.login,
                        "superuser": r.superuser,
                        "bypass_rls": r.bypass_rls,
                        "member_of": r.member_of,
                        "builtin": r.builtin,
                        "has_password": r.password_hash.is_some(),
                        "created_at": drix_core::format_timestamp(r.created_at, true),
                    })
                })
                .collect()
        } else {
            vec![]
        };
        json!({ "tables": tables, "functions": functions, "roles": roles })
    }
}

fn read_statement(ctx: &Ctx, stmt: &Statement) -> Result<QueryResult> {
    match stmt {
        Statement::Select(q) => {
            let planned = planner::plan_query(q, ctx, None)?;
            let rows = exec::run(&planned.plan, ctx, None)?;
            let columns = planned
                .cols
                .into_iter()
                .enumerate()
                .map(|(i, c)| {
                    // fall back to the type of the first non-NULL value
                    let ty = c.ty.or_else(|| rows.iter().find_map(|r| r.get(i).and_then(|v| v.data_type())));
                    ColumnInfo { name: c.name, ty, table: c.table }
                })
                .collect();
            Ok(QueryResult::Rows { columns, rows })
        }
        Statement::ShowTables => Ok(ddl::show_tables(ctx.catalog, ctx.identity)),
        Statement::Explain { analyze, statement } => explain(ctx, statement, *analyze),
        other => Err(err!(Internal, "{} is not a read-only statement", other.tag())),
    }
}

fn explain(ctx: &Ctx, stmt: &Statement, analyze: bool) -> Result<QueryResult> {
    let plan = match stmt {
        Statement::Select(q) => planner::plan_query(q, ctx, None)?.plan,
        Statement::Update(u) => dml_scan(ctx, &u.table, u.alias.as_deref(), u.selection.as_ref(), PolicyCommand::Update)?,
        Statement::Delete(d) => dml_scan(ctx, &d.table, d.alias.as_deref(), d.selection.as_ref(), PolicyCommand::Delete)?,
        other => return Err(err!(Semantic, "EXPLAIN is not supported for {}", other.tag())),
    };
    let mut footer = String::new();
    if analyze {
        if !matches!(stmt, Statement::Select(_)) {
            return Err(err!(Semantic, "EXPLAIN ANALYZE currently supports SELECT only"));
        }
        *ctx.shared.analyze.borrow_mut() = Some(Default::default());
        let start = Instant::now();
        let rows = exec::run(&plan, ctx, None)?;
        footer = format!(
            "Rows: {}\nRows scanned: {}\nExecution Time: {:.3} ms\n",
            rows.len(),
            ctx.shared.rows_scanned.get(),
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
    let node = exec::explain(&plan, ctx);
    let text = exec::explain_text(&node) + &footer;
    Ok(QueryResult::Explain { plan: node, text })
}

fn dml_scan(ctx: &Ctx, table: &str, alias: Option<&str>, selection: Option<&drix_sql::ast::Expr>, cmd: PolicyCommand) -> Result<crate::plan::Plan> {
    let t = ctx.catalog.table(table)?;
    let scope = Scope::for_table(t, alias.unwrap_or(table));
    let conj = match selection {
        Some(w) => vec![planner::bind(w, &scope, ctx)?],
        None => vec![],
    };
    planner::plan_table_scan(t, conj, true, cmd, ctx)
}
