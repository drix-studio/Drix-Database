//! Runs every `tests/sql/*.test` file.
//!
//! Format (records separated by blank lines):
//!   statement ok | statement error <substring>   followed by SQL
//!   query [sorted]  followed by SQL, a `----` line and expected rows (`|`-separated)
//!   session <role>  switches the current session (the database is shared)

use drix_engine::{Engine, EngineOptions, QueryResult, Session};
use drix_storage::StoreOptions;
use std::path::PathBuf;

fn fmt_row(r: &[drix_core::Value]) -> String {
    r.iter().map(|v| if v.is_null() { "NULL".to_string() } else { v.to_text() }).collect::<Vec<_>>().join("|")
}

fn run_file(path: &PathBuf) -> Result<usize, String> {
    let dir = std::env::temp_dir().join(format!(
        "drix-slt-{}-{}",
        path.file_stem().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let opts = EngineOptions {
        store: StoreOptions { fsync: false, ..Default::default() },
        admin_password: Some("admin-password".into()),
        ..Default::default()
    };
    let (engine, _) = Engine::open(&dir, opts).map_err(|e| e.to_string())?;
    let mut sessions: std::collections::HashMap<String, Session> = std::collections::HashMap::new();
    sessions.insert("admin".into(), engine.session_for("admin").unwrap());
    let mut current = "admin".to_string();
    let text = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    let mut lines = text.lines().enumerate().peekable();
    while let Some((lineno, line)) = lines.next() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let header: Vec<&str> = line.splitn(3, ' ').collect();
        let mut sql = String::new();
        let mut expected: Vec<String> = Vec::new();
        let mut in_result = false;
        while let Some((_, l)) = lines.peek() {
            if l.trim().is_empty() {
                break;
            }
            let (_, l) = lines.next().unwrap();
            if l.trim() == "----" {
                in_result = true;
            } else if in_result {
                expected.push(l.trim_end().to_string());
            } else {
                sql.push_str(l);
                sql.push('\n');
            }
        }
        let loc = format!("{}:{}", path.display(), lineno + 1);
        match header[0] {
            "session" => {
                let name = header[1].to_string();
                if !sessions.contains_key(&name) {
                    sessions.insert(name.clone(), engine.session_for(&name).map_err(|e| format!("{loc}: {e}"))?);
                }
                current = name;
                continue;
            }
            "statement" | "query" => {}
            other => return Err(format!("{loc}: unknown directive {other}")),
        }
        count += 1;
        let session = sessions.get_mut(&current).unwrap();
        let outcome = engine.query(session, &sql);
        match header[0] {
            "statement" => {
                let want_ok = header.get(1) == Some(&"ok");
                match (&outcome, want_ok) {
                    (Ok(_), true) => {}
                    (Err(e), false) => {
                        let needle = header.get(2).copied().unwrap_or("").trim();
                        if !e.message.contains(needle) {
                            return Err(format!("{loc}: expected error containing {needle:?}, got: {}\n{sql}", e.message));
                        }
                    }
                    (Ok(_), false) => return Err(format!("{loc}: expected an error but statement succeeded\n{sql}")),
                    (Err(e), true) => return Err(format!("{loc}: unexpected error: {}\n{sql}", e.message)),
                }
            }
            _ => {
                let res = outcome.map_err(|e| format!("{loc}: query failed: {}\n{sql}", e.message))?;
                let mut got: Vec<String> = match res {
                    QueryResult::Rows { rows, .. } => rows.iter().map(|r| fmt_row(r)).collect(),
                    QueryResult::Explain { text, .. } => text.lines().map(|l| l.trim().to_string()).collect(),
                    QueryResult::Command { tag, rows_affected, .. } => vec![format!("{tag} {rows_affected}")],
                };
                let mut want = expected.clone();
                if header.get(1) == Some(&"sorted") {
                    got.sort();
                    want.sort();
                }
                if header.get(1) == Some(&"contains") {
                    for w in &want {
                        if !got.iter().any(|g| g.contains(w.as_str())) {
                            return Err(format!("{loc}: output does not contain {w:?}\ngot:\n{}", got.join("\n")));
                        }
                    }
                } else if got != want {
                    return Err(format!(
                        "{loc}: result mismatch\n{sql}\nexpected:\n{}\n\ngot:\n{}",
                        want.join("\n"),
                        got.join("\n")
                    ));
                }
            }
        }
    }
    drop(sessions);
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(count)
}

#[test]
fn sql_logic_tests() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/sql");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "test"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no test files found in {}", root.display());
    let mut failures = Vec::new();
    for f in &files {
        match run_file(f) {
            Ok(n) => println!("ok   {} ({n} records)", f.file_name().unwrap().to_string_lossy()),
            Err(e) => {
                println!("FAIL {}", f.file_name().unwrap().to_string_lossy());
                failures.push(e);
            }
        }
    }
    if !failures.is_empty() {
        panic!("\n{}", failures.join("\n\n"));
    }
}
