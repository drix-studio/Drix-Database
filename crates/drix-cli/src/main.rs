//! drix — interactive SQL shell for DrixDB.

use clap::Parser;
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;
use serde_json::{json, Value as J};
use std::io::{IsTerminal, Read};
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

#[derive(Parser)]
#[command(name = "drix", version, about = "Interactive SQL shell for DrixDB")]
struct Args {
    /// Server URL
    #[arg(long, short = 'H', env = "DRIX_URL", default_value = "http://127.0.0.1:7070")]
    url: String,
    /// User name
    #[arg(long, short, env = "DRIX_USER", default_value = "admin")]
    user: String,
    /// Password (prompted if omitted)
    #[arg(long, env = "DRIX_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Database (project) to connect to
    #[arg(long, short = 'd', env = "DRIX_DATABASE", default_value = "main")]
    database: String,
    /// Run a command and exit
    #[arg(long, short)]
    command: Option<String>,
    /// Run a SQL file and exit
    #[arg(long, short)]
    file: Option<String>,
}

struct Client {
    agent: ureq::Agent,
    base: String,
    token: String,
    session: String,
    db: String,
}

impl Client {
    fn login(agent: &ureq::Agent, base: &str, user: &str, password: &str, db: &str) -> Result<String, String> {
        let resp = agent
            .post(&format!("{base}/v1/auth/login"))
            .send_json(json!({ "username": user, "password": password, "database": db }));
        let body: J = match resp {
            Ok(r) => r.into_json().map_err(|e| e.to_string())?,
            Err(ureq::Error::Status(_, r)) => {
                let j: J = r.into_json().unwrap_or(J::Null);
                return Err(j["error"]["message"].as_str().unwrap_or("login failed").to_string());
            }
            Err(e) => return Err(format!("cannot reach {base}: {e}")),
        };
        Ok(body["token"].as_str().ok_or("no token in response")?.to_string())
    }

    fn connect(base: &str, user: &str, password: &str, db: &str) -> Result<Client, String> {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(600)).build();
        let base = base.trim_end_matches('/').to_string();
        // Users of a database sign in to it directly; server admins sign in to main and act in any database.
        let token = match Client::login(&agent, &base, user, password, db) {
            Ok(t) => t,
            Err(e) if db != "main" => Client::login(&agent, &base, user, password, "main").map_err(|_| e)?,
            Err(e) => return Err(e),
        };
        let mut c = Client { agent, base, token, session: String::new(), db: String::new() };
        c.open_session(db)?;
        Ok(c)
    }

    /// Start a server-side session (keeps transactions open across statements) in `db`.
    fn open_session(&mut self, db: &str) -> Result<(), String> {
        let r = self
            .agent
            .post(&format!("{}/v1/sessions", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .set("x-drix-database", db)
            .call();
        let s: J = match r {
            Ok(r) => r.into_json().map_err(|e| e.to_string())?,
            Err(ureq::Error::Status(_, r)) => {
                let j: J = r.into_json().unwrap_or(J::Null);
                return Err(j["error"]["message"].as_str().unwrap_or("cannot open database").to_string());
            }
            Err(e) => return Err(e.to_string()),
        };
        let session = s["session"].as_str().ok_or("no session id")?.to_string();
        if !self.session.is_empty() {
            self.close_session();
        }
        self.session = session;
        self.db = db.to_string();
        Ok(())
    }

    fn close_session(&self) {
        let _ = self
            .agent
            .delete(&format!("{}/v1/sessions/{}", self.base, self.session))
            .set("authorization", &format!("Bearer {}", self.token))
            .set("x-drix-database", &self.db)
            .call();
    }

    fn get(&self, path: &str) -> Result<J, String> {
        self.agent
            .get(&format!("{}{path}", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .set("x-drix-database", &self.db)
            .call()
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())
    }

    fn sql(&self, sql: &str) -> Result<J, String> {
        let r = self
            .agent
            .post(&format!("{}/v1/sql", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .set("x-drix-session", &self.session)
            .set("x-drix-database", &self.db)
            .send_json(json!({ "sql": sql }));
        match r {
            Ok(r) => r.into_json().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(_, r)) => {
                let j: J = r.into_json().unwrap_or(J::Null);
                Err(j["error"]["message"].as_str().unwrap_or("request failed").to_string())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

struct Settings {
    timing: bool,
    expanded: bool,
    color: bool,
}

fn paint(s: &str, code: &str, on: bool) -> String {
    if on {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

fn cell(v: &J) -> String {
    match v {
        J::Null => "NULL".into(),
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn print_table(columns: &[J], rows: &[J], st: &Settings) {
    let names: Vec<String> = columns.iter().map(|c| c["name"].as_str().unwrap_or("?").to_string()).collect();
    let numeric: Vec<bool> = columns
        .iter()
        .map(|c| matches!(c["type"].as_str(), Some("int" | "bigint" | "float" | "decimal")))
        .collect();
    let data: Vec<Vec<String>> = rows
        .iter()
        .map(|r| r.as_array().map(|a| a.iter().map(cell).collect()).unwrap_or_default())
        .collect();
    if st.expanded {
        let w = names.iter().map(|n| n.width()).max().unwrap_or(0);
        for (i, r) in data.iter().enumerate() {
            println!("{}", paint(&format!("-[ RECORD {} ]{}", i + 1, "-".repeat(20)), "2", st.color));
            for (n, v) in names.iter().zip(r) {
                println!("{:w$} | {}", paint(n, "1", st.color), v.replace('\n', "\\n"), w = w);
            }
        }
        return;
    }
    let mut widths: Vec<usize> = names.iter().map(|n| n.width()).collect();
    for r in &data {
        for (i, v) in r.iter().enumerate() {
            let len = v.replace('\n', "\\n").width().min(60);
            if len > widths[i] {
                widths[i] = len;
            }
        }
    }
    let line = |l: &str, m: &str, r: &str| {
        let parts: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
        format!("{l}{}{r}", parts.join(m))
    };
    println!("{}", paint(&line("┌", "┬", "┐"), "2", st.color));
    let header: Vec<String> =
        names.iter().zip(&widths).map(|(n, w)| format!(" {}{} ", paint(n, "1", st.color), " ".repeat(w - n.width()))).collect();
    println!("{}{}{}", paint("│", "2", st.color), header.join(&paint("│", "2", st.color)), paint("│", "2", st.color));
    println!("{}", paint(&line("├", "┼", "┤"), "2", st.color));
    for r in &data {
        let cells: Vec<String> = r
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let mut s = v.replace('\n', "\\n");
                if s.width() > 60 {
                    s = s.chars().take(57).collect::<String>() + "...";
                }
                let pad = " ".repeat(widths[i].saturating_sub(s.width()));
                let shown = if v == "NULL" { paint(&s, "2", st.color) } else { s };
                if numeric[i] { format!(" {pad}{shown} ") } else { format!(" {shown}{pad} ") }
            })
            .collect();
        println!("{}{}{}", paint("│", "2", st.color), cells.join(&paint("│", "2", st.color)), paint("│", "2", st.color));
    }
    println!("{}", paint(&line("└", "┴", "┘"), "2", st.color));
}

fn print_results(resp: &J, st: &Settings) -> bool {
    let mut ok = true;
    for r in resp["results"].as_array().into_iter().flatten() {
        match r["kind"].as_str() {
            Some("rows") => {
                let rows = r["rows"].as_array().cloned().unwrap_or_default();
                print_table(r["columns"].as_array().map(|v| v.as_slice()).unwrap_or(&[]), &rows, st);
                let n = r["row_count"].as_u64().unwrap_or(0);
                let mut footer = format!("({n} row{})", if n == 1 { "" } else { "s" });
                if r["truncated"].as_bool() == Some(true) {
                    footer.push_str(&format!(", showing first {}", rows.len()));
                }
                println!("{}", paint(&footer, "2", st.color));
            }
            Some("command") => {
                let tag = r["tag"].as_str().unwrap_or("");
                let n = r["rows_affected"].as_u64().unwrap_or(0);
                if matches!(tag, "INSERT" | "UPDATE" | "DELETE") {
                    println!("{tag} {n}");
                } else {
                    println!("{tag}");
                }
                if let Some(m) = r["message"].as_str() {
                    println!("{}", paint(&format!("NOTICE: {m}"), "33", st.color));
                }
            }
            Some("explain") => print!("{}", r["text"].as_str().unwrap_or("")),
            Some("error") => {
                ok = false;
                let msg = r["error"]["message"].as_str().unwrap_or("error");
                eprintln!("{}", paint(&format!("ERROR: {msg}"), "31", st.color));
            }
            _ => {}
        }
        if st.timing {
            println!("{}", paint(&format!("Time: {:.3} ms", r["elapsed_ms"].as_f64().unwrap_or(0.0)), "2", st.color));
        }
    }
    if let Some(w) = resp["warning"].as_str() {
        eprintln!("{}", paint(&format!("WARNING: {w}"), "33", st.color));
    }
    ok
}

fn run_sql(client: &Client, sql: &str, st: &Settings) -> bool {
    match client.sql(sql) {
        Ok(resp) => print_results(&resp, st),
        Err(e) => {
            eprintln!("{}", paint(&format!("ERROR: {e}"), "31", st.color));
            false
        }
    }
}

const HELP: &str = "\
Meta-commands:
  \\dt            list tables            \\d <table>   describe a table
  \\du            list roles             \\df          list functions
  \\dp <table>    show RLS policies      \\i <file>    run a SQL file
  \\timing        toggle timing          \\x           toggle expanded output
  \\l             list databases         \\c <db>      switch database
  \\conninfo      connection info        \\q           quit
SQL statements end with ';'. Transactions (BEGIN ... COMMIT) span multiple lines.";

fn meta(client: &mut Client, cmd: &str, st: &mut Settings) -> bool {
    let mut parts = cmd.split_whitespace();
    let head = parts.next().unwrap_or("");
    let arg = parts.next();
    match head {
        "\\q" | "\\quit" => return false,
        "\\?" | "\\h" | "\\help" => println!("{HELP}"),
        "\\timing" => {
            st.timing = !st.timing;
            println!("Timing is {}.", if st.timing { "on" } else { "off" });
        }
        "\\x" => {
            st.expanded = !st.expanded;
            println!("Expanded display is {}.", if st.expanded { "on" } else { "off" });
        }
        "\\conninfo" => println!("Connected to database \"{}\" on {} (session {}…)", client.db, client.base, &client.session[..8]),
        "\\l" | "\\list" => match client.get("/v1/databases") {
            Ok(j) => {
                for d in j["items"].as_array().into_iter().flatten() {
                    let name = d["name"].as_str().unwrap_or("");
                    let mark = if name == client.db { "*" } else { " " };
                    println!(
                        "{mark} {:20} {:>6} tables {:>10} rows",
                        paint(name, "1", st.color),
                        d["tables"].as_u64().unwrap_or(0),
                        d["rows"].as_u64().unwrap_or(0)
                    );
                }
            }
            Err(e) => eprintln!("ERROR: {e}"),
        },
        "\\c" | "\\connect" => match arg {
            Some(db) => match client.open_session(db) {
                Ok(()) => println!("You are now connected to database \"{db}\"."),
                Err(e) => eprintln!("ERROR: {e}"),
            },
            None => println!("Connected to database \"{}\".", client.db),
        },
        "\\dt" => {
            run_sql(client, "SHOW TABLES", st);
        }
        "\\du" | "\\df" | "\\d" | "\\dp" => match client.get("/v1/schema") {
            Ok(schema) => describe(&schema, head, arg, st),
            Err(e) => eprintln!("ERROR: {e}"),
        },
        "\\i" => match arg {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(sql) => {
                    run_sql(client, &sql, st);
                }
                Err(e) => eprintln!("ERROR: cannot read {path}: {e}"),
            },
            None => eprintln!("usage: \\i <file>"),
        },
        other => eprintln!("unknown command {other}; try \\?"),
    }
    true
}

fn describe(schema: &J, head: &str, arg: Option<&str>, st: &Settings) {
    let col = |n: &str, t: &str| json!({ "name": n, "type": t });
    match head {
        "\\du" => {
            let rows: Vec<J> = schema["roles"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| {
                    let mut attrs = Vec::new();
                    if r["superuser"].as_bool() == Some(true) {
                        attrs.push("Superuser");
                    }
                    if r["bypass_rls"].as_bool() == Some(true) {
                        attrs.push("Bypass RLS");
                    }
                    if r["login"].as_bool() != Some(true) {
                        attrs.push("Cannot login");
                    }
                    json!([r["name"], attrs.join(", "), r["member_of"].as_array().map(|a| a.iter().map(cell).collect::<Vec<_>>().join(", "))])
                })
                .collect();
            print_table(&[col("role", "text"), col("attributes", "text"), col("member of", "text")], &rows, st);
        }
        "\\df" => {
            let rows: Vec<J> = schema["functions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    let params: Vec<String> = f["params"].as_array().into_iter().flatten().map(|p| format!("{} {}", cell(&p["name"]), cell(&p["type"]).to_uppercase())).collect();
                    json!([f["name"], params.join(", "), cell(&f["returns"]).to_uppercase(), f["volatility"], if f["security_definer"].as_bool() == Some(true) { "definer" } else { "invoker" }])
                })
                .collect();
            print_table(&[col("name", "text"), col("arguments", "text"), col("returns", "text"), col("volatility", "text"), col("security", "text")], &rows, st);
        }
        _ => {
            let Some(name) = arg else {
                eprintln!("usage: {head} <table>");
                return;
            };
            let Some(t) = schema["tables"].as_array().into_iter().flatten().find(|t| t["name"] == name) else {
                eprintln!("ERROR: table \"{name}\" not found");
                return;
            };
            if head == "\\dp" {
                println!("Row level security: {}", if t["rls_enabled"].as_bool() == Some(true) { "enabled" } else { "disabled" });
                let rows: Vec<J> = t["policies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| json!([p["name"], p["command"], p["roles"].as_array().map(|a| a.iter().map(cell).collect::<Vec<_>>().join(", ")), p["using"], p["check"]]))
                    .collect();
                print_table(&[col("policy", "text"), col("command", "text"), col("roles", "text"), col("using", "text"), col("with check", "text")], &rows, st);
                return;
            }
            println!("Table \"{name}\"");
            let rows: Vec<J> = t["columns"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| json!([c["name"], c["type_display"], if c["nullable"].as_bool() == Some(true) { "" } else { "not null" }, c["default"]]))
                .collect();
            print_table(&[col("column", "text"), col("type", "text"), col("nullable", "text"), col("default", "text")], &rows, st);
            for i in t["indexes"].as_array().into_iter().flatten() {
                let kind = if i["primary"].as_bool() == Some(true) { "PRIMARY KEY" } else if i["unique"].as_bool() == Some(true) { "UNIQUE" } else { "INDEX" };
                println!("  {} {} ({})", cell(&i["name"]), kind, i["columns"].as_array().map(|a| a.iter().map(cell).collect::<Vec<_>>().join(", ")).unwrap_or_default());
            }
            for fk in t["foreign_keys"].as_array().into_iter().flatten() {
                println!(
                    "  FOREIGN KEY ({}) REFERENCES {}({}) ON DELETE {}",
                    fk["columns"].as_array().map(|a| a.iter().map(cell).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    cell(&fk["ref_table"]),
                    fk["ref_columns"].as_array().map(|a| a.iter().map(cell).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
                    cell(&fk["on_delete"]).to_uppercase()
                );
            }
        }
    }
}

/// True when the buffer ends with `;` outside quotes / comments.
fn statement_complete(buf: &str) -> bool {
    let (mut sq, mut dq, mut dollar) = (false, false, false);
    let b: Vec<char> = buf.chars().collect();
    let mut last_sig: Option<char> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if !sq && !dq && !dollar && c == '-' && b.get(i + 1) == Some(&'-') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        match c {
            '\'' if !dq && !dollar => sq = !sq,
            '"' if !sq && !dollar => dq = !dq,
            '$' if !sq && !dq && b.get(i + 1) == Some(&'$') => {
                dollar = !dollar;
                i += 1;
            }
            _ => {}
        }
        if !c.is_whitespace() {
            last_sig = Some(c);
        }
        i += 1;
    }
    !sq && !dq && !dollar && last_sig == Some(';')
}

fn main() {
    let args = Args::parse();
    let color = std::io::stdout().is_terminal();
    let password = match args.password.clone() {
        Some(p) => p,
        None => match rpassword::prompt_password(format!("Password for {}: ", args.user)) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(2);
            }
        },
    };
    let mut client = match Client::connect(&args.url, &args.user, &password, &args.database) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let mut st = Settings { timing: false, expanded: false, color };
    if let Some(cmd) = &args.command {
        std::process::exit(if run_sql(&client, cmd, &st) { 0 } else { 1 });
    }
    if let Some(f) = &args.file {
        let sql = if f == "-" {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s).ok();
            s
        } else {
            std::fs::read_to_string(f).unwrap_or_else(|e| {
                eprintln!("error: cannot read {f}: {e}");
                std::process::exit(2)
            })
        };
        std::process::exit(if run_sql(&client, &sql, &st) { 0 } else { 1 });
    }
    println!("drix {} — connected to {} as {} (database \"{}\")", env!("CARGO_PKG_VERSION"), client.base, args.user, client.db);
    println!("Type \\? for help, \\q to quit.\n");
    let mut rl = DefaultEditor::new().expect("terminal");
    let hist = std::env::var("HOME").map(|h| format!("{h}/.drix_history")).unwrap_or_else(|_| ".drix_history".into());
    let _ = rl.load_history(&hist);
    let mut buf = String::new();
    let mut in_txn = false;
    loop {
        let prompt = if !buf.is_empty() {
            format!("{}-> ", client.db)
        } else if in_txn {
            format!("{}*> ", client.db)
        } else {
            format!("{}=> ", client.db)
        };
        match rl.readline(&prompt) {
            Ok(line) => {
                let trimmed = line.trim();
                if buf.is_empty() && trimmed.starts_with('\\') {
                    let _ = rl.add_history_entry(trimmed);
                    if !meta(&mut client, trimmed, &mut st) {
                        break;
                    }
                    continue;
                }
                if trimmed.is_empty() && buf.is_empty() {
                    continue;
                }
                buf.push_str(&line);
                buf.push('\n');
                if statement_complete(&buf) {
                    let sql = std::mem::take(&mut buf);
                    let _ = rl.add_history_entry(sql.trim());
                    match client.sql(&sql) {
                        Ok(resp) => {
                            print_results(&resp, &st);
                            in_txn = resp["in_transaction"].as_bool().unwrap_or(false);
                        }
                        Err(e) => eprintln!("{}", paint(&format!("ERROR: {e}"), "31", st.color)),
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                buf.clear();
                println!("^C");
            }
            Err(ReadlineError::Eof) => break,
            Err(e) => {
                eprintln!("error: {e}");
                break;
            }
        }
    }
    let _ = rl.save_history(&hist);
    client.close_session();
}
