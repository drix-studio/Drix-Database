//! Server configuration: `drix.toml` + command-line flags.

use clap::Parser;
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "drixd", version, about = "DrixDB server — SQL database with RLS, realtime and a built-in Studio")]
pub struct Args {
    /// Path to a drix.toml config file
    #[arg(long, short, env = "DRIX_CONFIG")]
    pub config: Option<PathBuf>,
    /// Address to listen on
    #[arg(long, env = "DRIX_HOST")]
    pub host: Option<String>,
    /// Port to listen on
    #[arg(long, short, env = "DRIX_PORT")]
    pub port: Option<u16>,
    /// Directory holding the database files
    #[arg(long, short, env = "DRIX_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
    /// Password for the `admin` superuser (only used when the database is created)
    #[arg(long, env = "DRIX_ADMIN_PASSWORD", hide_env_values = true)]
    pub admin_password: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    /// Buffer pool size in MB.
    pub cache_mb: usize,
    /// fsync the WAL on commit.
    pub fsync: bool,
    /// Allowed CORS origins; ["*"] allows all.
    pub cors_origins: Vec<String>,
    /// Lifetime of login tokens.
    pub token_ttl_hours: u64,
    /// Maximum rows returned by one statement through /v1/sql.
    pub max_result_rows: usize,
    /// Take an automatic backup every N hours (0 = off).
    pub auto_backup_hours: u64,
    /// Keep at most this many automatic backups.
    pub auto_backup_keep: usize,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            host: "127.0.0.1".into(),
            port: 7070,
            data_dir: PathBuf::from("./drix-data"),
            cache_mb: 128,
            fsync: true,
            cors_origins: vec!["*".into()],
            token_ttl_hours: 24 * 7,
            max_result_rows: 10_000,
            auto_backup_hours: 0,
            auto_backup_keep: 7,
        }
    }
}

impl Config {
    pub fn load(args: &Args) -> Result<Config, String> {
        let mut cfg = match &args.config {
            Some(p) => {
                let text = std::fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
                toml::from_str(&text).map_err(|e| format!("invalid config {}: {e}", p.display()))?
            }
            None => match std::fs::read_to_string("drix.toml") {
                Ok(text) => toml::from_str(&text).map_err(|e| format!("invalid drix.toml: {e}"))?,
                Err(_) => Config::default(),
            },
        };
        if let Some(h) = &args.host {
            cfg.host = h.clone();
        }
        if let Some(p) = args.port {
            cfg.port = p;
        }
        if let Some(d) = &args.data_dir {
            cfg.data_dir = d.clone();
        }
        Ok(cfg)
    }
}
