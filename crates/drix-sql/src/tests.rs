use crate::ast::*;
use crate::*;

fn ok(sql: &str) -> Statement {
    match parse_one(sql) {
        Ok(s) => s,
        Err(e) => panic!("failed to parse {sql:?}: {e}"),
    }
}

#[test]
fn parses_select_with_everything() {
    let s = ok("SELECT DISTINCT u.id, u.name AS n, count(*) FROM users u \
                LEFT JOIN posts p ON p.user_id = u.id \
                WHERE u.age >= 18 AND u.name ILIKE '%a%' AND p.id IS NOT NULL \
                GROUP BY u.id, u.name HAVING count(*) > 1 \
                ORDER BY n DESC NULLS LAST, 1 LIMIT 10 OFFSET 5");
    let Statement::Select(q) = s else { panic!() };
    assert!(q.distinct);
    assert_eq!(q.projection.len(), 3);
    assert!(matches!(q.from, Some(FromItem::Join { kind: JoinKind::Left, .. })));
    assert_eq!(q.group_by.len(), 2);
    assert!(q.order_by[0].desc);
    assert_eq!(q.order_by[0].nulls_first, Some(false));
}

#[test]
fn operator_precedence() {
    let e = parse_expr("1 + 2 * 3 = 7 AND NOT a OR b").unwrap();
    assert_eq!(e.to_string(), "((((1 + (2 * 3)) = 7) AND NOT a) OR b)");
    let e = parse_expr("x BETWEEN 1 AND 5 AND y NOT IN (1, 2)").unwrap();
    assert_eq!(e.to_string(), "(x BETWEEN 1 AND 5 AND y NOT IN (1, 2))");
    let e = parse_expr("data->'a'->>'b' = 'c'").unwrap();
    assert_eq!(e.to_string(), "(((data -> 'a') ->> 'b') = 'c')");
    let e = parse_expr("-price::int").unwrap();
    assert_eq!(e.to_string(), "-CAST(price AS INT)");
}

#[test]
fn parses_ddl() {
    let s = ok("CREATE TABLE IF NOT EXISTS posts (
        id BIGSERIAL PRIMARY KEY,
        owner_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        title VARCHAR(200) NOT NULL DEFAULT 'untitled',
        price DECIMAL(10, 2) CHECK (price >= 0),
        created_at TIMESTAMP WITH TIME ZONE DEFAULT now(),
        UNIQUE (owner_id, title)
    )");
    let Statement::CreateTable(t) = s else { panic!() };
    assert_eq!(t.columns.len(), 5);
    assert!(t.columns[0].primary_key);
    assert_eq!(t.columns[1].references.as_ref().unwrap().on_delete, RefAction::Cascade);
    assert_eq!(t.columns[3].ty.modifiers, vec![10, 2]);
    assert_eq!(t.constraints.len(), 1);
    ok("ALTER TABLE posts ADD COLUMN body TEXT");
    ok("ALTER TABLE posts RENAME COLUMN body TO content");
    ok("ALTER TABLE posts ENABLE ROW LEVEL SECURITY");
    ok("CREATE UNIQUE INDEX posts_title ON posts (title)");
    ok("DROP TABLE IF EXISTS a, b");
}

#[test]
fn parses_security() {
    let s = ok("CREATE POLICY own_rows ON posts FOR SELECT TO authenticated USING (owner_id = current_user_id())");
    let Statement::CreatePolicy(p) = s else { panic!() };
    assert_eq!(p.command, PolicyCommand::Select);
    assert_eq!(p.roles, vec!["authenticated"]);
    ok("CREATE POLICY ins ON posts FOR INSERT WITH CHECK (owner_id = current_user_id())");
    ok("CREATE USER alice WITH PASSWORD 'secret' IN ROLE editors");
    ok("GRANT SELECT, INSERT ON posts, comments TO editors");
    ok("GRANT ALL ON ALL TABLES TO admin_role");
    ok("GRANT editors TO alice");
    ok("REVOKE DELETE ON posts FROM editors");
}

#[test]
fn parses_functions() {
    let s = ok("CREATE OR REPLACE FUNCTION add(a INT, b INT) RETURNS INT LANGUAGE sql IMMUTABLE AS $$ SELECT a + b $$");
    let Statement::CreateFunction(f) = s else { panic!() };
    assert!(f.or_replace);
    assert_eq!(f.params.len(), 2);
    assert_eq!(f.volatility, Volatility::Immutable);
    assert_eq!(f.body.trim(), "SELECT a + b");
    let s = ok("CREATE FUNCTION twice(x INT) RETURNS INT RETURN x * 2");
    let Statement::CreateFunction(f) = s else { panic!() };
    assert_eq!(f.body, "SELECT (x * 2)");
}

#[test]
fn parses_dml() {
    ok("INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y') ON CONFLICT (a) DO UPDATE SET b = excluded.b RETURNING *");
    ok("INSERT INTO t SELECT * FROM u WHERE x > 1");
    ok("UPDATE t SET a = a + 1, b = DEFAULT WHERE id = $1 RETURNING id");
    ok("DELETE FROM t WHERE id IN (SELECT id FROM u)");
    ok("SELECT * FROM a JOIN b USING (id)");
    ok("SELECT CASE WHEN a > 1 THEN 'big' ELSE 'small' END, extract(year FROM now()), x::text FROM t");
}

#[test]
fn script_and_errors() {
    let v = parse_script("BEGIN; INSERT INTO t VALUES (1); COMMIT;").unwrap();
    assert_eq!(v.len(), 3);
    assert_eq!(v[1].sql, "INSERT INTO t VALUES (1)");
    let e = parse("SELECT FROM WHERE").unwrap_err();
    assert!(e.message.contains("line 1"), "{}", e.message);
    let e = parse("SELECT 1\nFROM t WHERE (a = 1").unwrap_err();
    assert!(e.message.contains("line 2"), "{}", e.message);
    assert!(parse("SELECT 'unterminated").is_err());
}
