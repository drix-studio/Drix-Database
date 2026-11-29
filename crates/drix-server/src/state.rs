//! Shared server state: databases, authentication and error handling.
//!
//! One drixd serves several databases ("projects"). `main` lives in the data directory
//! itself; others live in `<data_dir>/databases/<name>/`. Each database has its own
//! catalog (tables, users, policies, API keys), realtime feed, history and backups.
//!
//! Access rules:
//! * a token is issued for the database the user signed in to (`db` claim);
//! * superusers of `main` are server admins: they may open every database (as superuser)
//!   and create or delete databases;
//! * API keys belong to the database whose catalog stores them.

use crate::config::Config;
use crate::token;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use drix_core::{DrixError, ErrorKind};
use drix_engine::{ChangeEvent, Engine, EngineOptions, Identity, Session};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::broadcast;

pub const MAIN_DB: &str = "main";

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    pub ts: String,
    pub level: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub user: String,
    pub sql: String,
    pub ts: String,
    pub elapsed_ms: f64,
    pub ok: bool,
    pub rows: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Sample {
    pub t: i64,
    pub statements: u64,
    pub errors: u64,
    pub rows_written: u64,
    pub rows_returned: u64,
    pub avg_ms: f64,
}

pub struct ServerSession {
    pub session: Session,
    pub owner: String,
    pub db: String,
    pub last_used: Instant,
}

const MAX_LOGS: usize = 1000;
const MAX_HISTORY: usize = 1000;

/// One database ("project").
pub struct Db {
    pub name: String,
    pub dir: PathBuf,
    pub engine: Arc<Engine>,
    pub changes: broadcast::Sender<Arc<Vec<ChangeEvent>>>,
    pub history: Mutex<VecDeque<HistoryEntry>>,
    pub samples: Mutex<VecDeque<Sample>>,
    pub last_counters: Mutex<(u64, u64, u64, u64, u64)>,
}

impl Db {
    fn new(name: &str, dir: PathBuf, engine: Arc<Engine>) -> Arc<Db> {
        let mut history = VecDeque::new();
        if let Ok(text) = std::fs::read_to_string(dir.join("history.jsonl")) {
            for line in text.lines().rev().take(MAX_HISTORY) {
                if let Ok(h) = serde_json::from_str::<HistoryEntry>(line) {
                    history.push_front(h);
                }
            }
        }
        let (tx, _) = broadcast::channel(1024);
        let sender = tx.clone();
        engine.on_change(Arc::new(move |events: &[ChangeEvent]| {
            let _ = sender.send(Arc::new(events.to_vec()));
        }));
        Arc::new(Db {
            name: name.to_string(),
            dir,
            engine,
            changes: tx,
            history: Mutex::new(history),
            samples: Mutex::new(VecDeque::new()),
            last_counters: Mutex::new((0, 0, 0, 0, 0)),
        })
    }

    pub fn record_history(&self, entry: HistoryEntry) {
        if let Ok(line) = serde_json::to_string(&entry) {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("history.jsonl")) {
                let _ = writeln!(f, "{line}");
            }
        }
        let mut h = self.history.lock();
        h.push_back(entry);
        while h.len() > MAX_HISTORY {
            h.pop_front();
        }
    }

    fn sample(&self) {
        let st = &self.engine.stats;
        let now = (
            st.statements.load(Ordering::Relaxed),
            st.errors.load(Ordering::Relaxed),
            st.rows_written.load(Ordering::Relaxed),
            st.rows_returned.load(Ordering::Relaxed),
            st.busy_micros.load(Ordering::Relaxed),
        );
        let mut last = self.last_counters.lock();
        let d_stmt = now.0 - last.0;
        let sample = Sample {
            t: chrono::Utc::now().timestamp(),
            statements: d_stmt,
            errors: now.1 - last.1,
            rows_written: now.2 - last.2,
            rows_returned: now.3 - last.3,
            avg_ms: if d_stmt > 0 { (now.4 - last.4) as f64 / d_stmt as f64 / 1000.0 } else { 0.0 },
        };
        *last = now;
        let mut q = self.samples.lock();
        q.push_back(sample);
        while q.len() > 300 {
            q.pop_front();
        }
    }
}

pub struct AppState {
    pub dbs: RwLock<BTreeMap<String, Arc<Db>>>,
    pub engine_opts: EngineOptions,
    pub config: Config,
    pub secret: Vec<u8>,
    pub data_dir: PathBuf,
    pub started: Instant,
    pub sessions: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ServerSession>>>>,
    pub logs: Mutex<VecDeque<LogLine>>,
    pub ws_clients: AtomicUsize,
}

pub fn valid_db_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl AppState {
    pub fn new(main: Arc<Engine>, config: Config, engine_opts: EngineOptions) -> Result<Arc<AppState>, String> {
        let data_dir = config.data_dir.clone();
        let secret_path = data_dir.join("secret.key");
        let secret = match std::fs::read(&secret_path) {
            Ok(s) if s.len() >= 32 => s,
            _ => {
                let s = token::random_token(64).into_bytes();
                std::fs::write(&secret_path, &s).map_err(|e| format!("cannot write {}: {e}", secret_path.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&secret_path, std::fs::Permissions::from_mode(0o600));
                }
                s
            }
        };
        let mut dbs = BTreeMap::new();
        dbs.insert(MAIN_DB.to_string(), Db::new(MAIN_DB, data_dir.clone(), main));
        // open the other databases
        if let Ok(rd) = std::fs::read_dir(data_dir.join("databases")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !valid_db_name(&name) || name == MAIN_DB || !e.path().join("drix.db").exists() {
                    continue;
                }
                match Engine::open(e.path(), engine_opts.clone()) {
                    Ok((engine, _)) => {
                        dbs.insert(name.clone(), Db::new(&name, e.path(), engine));
                    }
                    Err(err) => eprintln!("warning: cannot open database {name}: {err}"),
                }
            }
        }
        Ok(Arc::new(AppState {
            dbs: RwLock::new(dbs),
            engine_opts,
            config,
            secret,
            data_dir,
            started: Instant::now(),
            sessions: Mutex::new(HashMap::new()),
            logs: Mutex::new(VecDeque::new()),
            ws_clients: AtomicUsize::new(0),
        }))
    }

    pub fn main_db(&self) -> Arc<Db> {
        self.dbs.read().get(MAIN_DB).cloned().expect("main database")
    }

    pub fn db(&self, name: &str) -> ApiResult<Arc<Db>> {
        self.dbs.read().get(name).cloned().ok_or_else(|| ApiError::not_found(format!("database \"{name}\" does not exist")))
    }

    pub fn all_dbs(&self) -> Vec<Arc<Db>> {
        self.dbs.read().values().cloned().collect()
    }

    /// Create a new, empty database.
    pub fn create_database(&self, name: &str) -> ApiResult<Arc<Db>> {
        if !valid_db_name(name) {
            return Err(ApiError::bad_request("database names use lowercase letters, digits, - and _ (max 40) and start with a letter"));
        }
        if self.dbs.read().contains_key(name) {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists", format!("database \"{name}\" already exists")));
        }
        let dir = self.data_dir.join("databases").join(name);
        if dir.join("drix.db").exists() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists", format!("a database directory for \"{name}\" already exists")));
        }
        let mut opts = self.engine_opts.clone();
        opts.admin_password = Some(token::random_token(24));
        let (engine, _) = Engine::open(&dir, opts)?;
        let db = Db::new(name, dir, engine);
        self.dbs.write().insert(name.to_string(), db.clone());
        Ok(db)
    }

    /// Remove a database from the server. Its files are moved to `<data_dir>/trash/`.
    pub fn delete_database(&self, name: &str) -> ApiResult<PathBuf> {
        if name == MAIN_DB {
            return Err(ApiError::bad_request("the main database cannot be deleted"));
        }
        let db = self.dbs.write().remove(name).ok_or_else(|| ApiError::not_found(format!("database \"{name}\" does not exist")))?;
        let _ = db.engine.checkpoint();
        self.sessions.lock().retain(|_, s| s.try_lock().map(|g| g.db != name).unwrap_or(true));
        let trash = self.data_dir.join("trash");
        std::fs::create_dir_all(&trash).map_err(|e| ApiError::internal(e.to_string()))?;
        let dest = trash.join(format!("{name}-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S")));
        std::fs::rename(&db.dir, &dest).map_err(|e| ApiError::internal(format!("cannot move database files: {e}")))?;
        Ok(dest)
    }

    pub fn log(&self, level: &'static str, message: impl Into<String>) {
        let message = message.into();
        match level {
            "error" => tracing::error!("{message}"),
            "warn" => tracing::warn!("{message}"),
            _ => tracing::info!("{message}"),
        }
        let mut logs = self.logs.lock();
        logs.push_back(LogLine { ts: chrono::Utc::now().to_rfc3339(), level, message });
        while logs.len() > MAX_LOGS {
            logs.pop_front();
        }
    }

    pub fn issue_token(&self, user: &str, db: &str) -> (String, i64) {
        let now = chrono::Utc::now().timestamp();
        let exp = now + self.config.token_ttl_hours as i64 * 3600;
        let claims = token::Claims { sub: user.into(), iat: now, exp, db: Some(db.to_string()) };
        (token::sign(&self.secret, &claims), exp)
    }

    /// Is `user` a server admin (superuser of the main database)?
    pub fn is_server_admin(&self, user: &str) -> bool {
        self.main_db().engine.catalog().roles.get(user).is_some_and(|r| r.superuser && r.login)
    }

    /// Resolve credentials for a request. `requested` is the database named by the request
    /// (header / query), if any.
    pub fn resolve(&self, credential: &str, requested: Option<&str>) -> Result<Auth, ApiError> {
        if credential.starts_with("drix_") {
            let hash = token::hash_key(credential);
            for db in self.all_dbs() {
                let cat = db.engine.catalog();
                if let Some(key) = cat.api_keys.values().find(|k| k.hash == hash) {
                    if requested.is_some_and(|r| r != db.name) {
                        return Err(ApiError::forbidden(format!("this API key belongs to database \"{}\"", db.name)));
                    }
                    let role = if key.kind == "service" { "service_role" } else { "anon" };
                    let identity = db.engine.session_for(role).map_err(ApiError::from)?.identity;
                    return Ok(Auth { identity, db, server_admin: false });
                }
            }
            return Err(ApiError::unauthorized("invalid API key"));
        }
        let claims = token::verify(&self.secret, credential).ok_or_else(|| ApiError::unauthorized("invalid or expired token"))?;
        let home = claims.db.clone().unwrap_or_else(|| MAIN_DB.to_string());
        let target = requested.map(|s| s.to_string()).unwrap_or_else(|| home.clone());
        let db = self.db(&target)?;
        let server_admin = home == MAIN_DB && self.is_server_admin(&claims.sub);
        if target == home {
            let identity = db
                .engine
                .session_for(&claims.sub)
                .map_err(|_| ApiError::unauthorized("the user of this token no longer exists"))?
                .identity;
            return Ok(Auth { identity, db, server_admin });
        }
        if !server_admin {
            return Err(ApiError::forbidden(format!("you don't have access to database \"{target}\"")));
        }
        // server admins act as superusers in every database
        let main_id = self.main_db().engine.session_for(&claims.sub).map_err(ApiError::from)?.identity;
        let identity = Identity {
            user: claims.sub.clone(),
            user_id: main_id.user_id.clone(),
            superuser: true,
            bypass_rls: true,
            roles: vec![claims.sub.clone(), "public".into()],
            session_user: claims.sub.clone(),
            session_user_id: main_id.user_id,
        };
        Ok(Auth { identity, db, server_admin })
    }
}

// ---------- errors ----------

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        ApiError { status, code, message: message.into() }
    }
    pub fn unauthorized(m: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", m)
    }
    pub fn forbidden(m: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "permission_denied", m)
    }
    pub fn bad_request(m: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", m)
    }
    pub fn internal(m: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", m)
    }
}

pub fn status_for(kind: ErrorKind) -> StatusCode {
    match kind {
        ErrorKind::Auth => StatusCode::UNAUTHORIZED,
        ErrorKind::Permission => StatusCode::FORBIDDEN,
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::AlreadyExists | ErrorKind::Transaction => StatusCode::CONFLICT,
        ErrorKind::Syntax | ErrorKind::Semantic | ErrorKind::Type | ErrorKind::Constraint => StatusCode::BAD_REQUEST,
        ErrorKind::Io | ErrorKind::Corrupt | ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl From<DrixError> for ApiError {
    fn from(e: DrixError) -> Self {
        ApiError { status: status_for(e.kind), code: e.kind.code(), message: e.message }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": { "code": self.code, "message": self.message } }))).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

// ---------- auth extractor ----------

/// The authenticated caller and the database the request is about.
pub struct Auth {
    pub identity: Identity,
    pub db: Arc<Db>,
    /// superuser of the main database
    pub server_admin: bool,
}

impl Auth {
    pub fn require_superuser(&self) -> ApiResult<()> {
        if self.identity.superuser {
            Ok(())
        } else {
            Err(ApiError::forbidden("this action requires a superuser"))
        }
    }

    pub fn require_server_admin(&self) -> ApiResult<()> {
        if self.server_admin {
            Ok(())
        } else {
            Err(ApiError::forbidden("only server admins (superusers of the main database) can manage databases"))
        }
    }
}

fn query_param(parts: &Parts, names: &[&str]) -> Option<String> {
    let q = parts.uri.query().unwrap_or("");
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if names.contains(&k) {
                return Some(crate::rest::url_decode(v));
            }
        }
    }
    None
}

pub fn credential_from_parts(parts: &Parts) -> Option<String> {
    if let Some(v) = parts.headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(t) = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")) {
            return Some(t.trim().to_string());
        }
    }
    if let Some(v) = parts.headers.get("apikey").and_then(|v| v.to_str().ok()) {
        return Some(v.trim().to_string());
    }
    query_param(parts, &["token", "apikey"])
}

pub fn database_from_parts(parts: &Parts) -> Option<String> {
    if let Some(v) = parts.headers.get("x-drix-database").and_then(|v| v.to_str().ok()) {
        if !v.trim().is_empty() {
            return Some(v.trim().to_string());
        }
    }
    query_param(parts, &["db", "database"])
}

impl FromRequestParts<Arc<AppState>> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let cred = credential_from_parts(parts).ok_or_else(|| ApiError::unauthorized("missing credentials: send `Authorization: Bearer <token>` or an `apikey` header"))?;
        let requested = database_from_parts(parts);
        state.resolve(&cred, requested.as_deref())
    }
}

pub fn spawn_background(state: Arc<AppState>) {
    // metrics sampler (per database)
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            tick.tick().await;
            for db in s.all_dbs() {
                db.sample();
            }
        }
    });
    // idle session reaper
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            tick.tick().await;
            let mut expired = Vec::new();
            {
                let sessions = s.sessions.lock();
                for (id, sess) in sessions.iter() {
                    if let Ok(g) = sess.try_lock() {
                        if g.last_used.elapsed() > std::time::Duration::from_secs(15 * 60) {
                            expired.push(id.clone());
                        }
                    }
                }
            }
            if !expired.is_empty() {
                let mut sessions = s.sessions.lock();
                for id in &expired {
                    sessions.remove(id);
                }
                drop(sessions);
                s.log("info", format!("closed {} idle session(s)", expired.len()));
            }
        }
    });
    // automatic backups of every database
    if state.config.auto_backup_hours > 0 {
        let s = state.clone();
        tokio::spawn(async move {
            let period = std::time::Duration::from_secs(s.config.auto_backup_hours * 3600);
            let mut tick = tokio::time::interval(period);
            tick.tick().await;
            loop {
                tick.tick().await;
                for db in s.all_dbs() {
                    let keep = s.config.auto_backup_keep;
                    let d = db.clone();
                    let r = tokio::task::spawn_blocking(move || crate::backup::create(&d, "automatic", true, keep)).await;
                    match r {
                        Ok(Ok(b)) => s.log("info", format!("automatic backup {} of {} created", b.id, db.name)),
                        Ok(Err(e)) => s.log("error", format!("automatic backup of {} failed: {}", db.name, e.message)),
                        Err(e) => s.log("error", format!("automatic backup task failed: {e}")),
                    }
                }
            }
        });
    }
}
