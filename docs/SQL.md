# DrixDB SQL reference

## Types

| Type | Aliases | Notes |
|---|---|---|
| `BOOL` | `BOOLEAN` | |
| `INT` | `INTEGER`, `INT4`, `SMALLINT` | 32-bit range |
| `BIGINT` | `INT8` | 64-bit |
| `SERIAL` / `BIGSERIAL` | | auto-incrementing `INT` / `BIGINT`, implies `NOT NULL` |
| `FLOAT` | `REAL`, `DOUBLE PRECISION`, `FLOAT8` | 64-bit IEEE |
| `DECIMAL` | `NUMERIC(p, s)` | exact, 28 significant digits |
| `TEXT` | `VARCHAR(n)`, `CHAR(n)` | `VARCHAR(n)` enforces the length |
| `TIMESTAMP` | `TIMESTAMPTZ`, `DATETIME` | microseconds, stored in UTC |
| `DATE` | | |
| `UUID` | | `gen_random_uuid()` |
| `JSON` | `JSONB` | `->`, `->>`, `json_build_object`, `json_agg` |
| `BYTES` | `BYTEA`, `BLOB` | literal `'\x00ff'` |

String literals are converted to the column type automatically (`created_at > '2024-01-01'`). `CAST(x AS type)` and `x::type` convert explicitly.

## Tables

```sql
CREATE TABLE [IF NOT EXISTS] name (
  col TYPE [NOT NULL] [PRIMARY KEY] [UNIQUE] [DEFAULT expr] [CHECK (expr)]
           [REFERENCES other(col) [ON DELETE CASCADE | SET NULL | RESTRICT | NO ACTION]],
  ...,
  [PRIMARY KEY (a, b)], [UNIQUE (a, b)], [CHECK (expr)],
  [FOREIGN KEY (a) REFERENCES other(b) ON DELETE CASCADE]
);
ALTER TABLE t ADD COLUMN c TYPE ... | DROP COLUMN c | RENAME COLUMN a TO b | RENAME TO t2
ALTER TABLE t ENABLE | DISABLE ROW LEVEL SECURITY
DROP TABLE [IF EXISTS] a, b
TRUNCATE t
CREATE [UNIQUE] INDEX [IF NOT EXISTS] name ON t (a, b)
DROP INDEX [IF EXISTS] name
VACUUM [t]            -- rebuild storage to reclaim space after many deletes
SHOW TABLES
```

Foreign key columns get an index automatically.

## Queries

```sql
SELECT [DISTINCT] exprs FROM t [alias]
  [[INNER | LEFT | RIGHT | CROSS] JOIN u ON ... | USING (col)] , v ...
  [WHERE ...] [GROUP BY ...] [HAVING ...]
  [ORDER BY expr [ASC | DESC] [NULLS FIRST | LAST], ...] [LIMIT n] [OFFSET m]
```

* Sub-queries: `x IN (SELECT ...)`, `EXISTS (SELECT ...)`, scalar `(SELECT ...)`, derived tables `FROM (SELECT ...) alias`. Correlated sub-queries are supported.
* Aggregates: `count(*)`, `count([DISTINCT] x)`, `sum`, `avg`, `min`, `max`, `string_agg(x, sep)`, `json_agg`, `bool_and`, `bool_or`.
* Operators: `+ - * / %`, `||`, `= <> < <= > >=`, `AND OR NOT`, `IS [NOT] NULL`, `IS [NOT] DISTINCT FROM`, `BETWEEN`, `IN`, `LIKE`, `ILIKE`, `->`, `->>`, `CASE`.

## Writing data

```sql
INSERT INTO t [(cols)] VALUES (...), (...) | SELECT ... | DEFAULT VALUES
  [ON CONFLICT [(cols)] DO NOTHING | DO UPDATE SET c = excluded.c [WHERE ...]]
  [RETURNING * | exprs]
UPDATE t [alias] SET c = expr, ... [WHERE ...] [RETURNING ...]
DELETE FROM t [alias] [WHERE ...] [RETURNING ...]
BEGIN; ...; COMMIT;   -- or ROLLBACK
```

Every statement outside `BEGIN` runs in its own transaction. After an error inside a transaction, further statements fail until `ROLLBACK`.

## Functions

```sql
CREATE [OR REPLACE] FUNCTION name(param TYPE, ...) RETURNS TYPE
  [IMMUTABLE | STABLE | VOLATILE] [SECURITY DEFINER | SECURITY INVOKER]
  AS $$ SELECT ... $$;              -- or:  RETURN expression
DROP FUNCTION [IF EXISTS] name;
```

Parameters are referenced by name (column names win on conflict) or as `$1`, `$2`. The function returns the first column of the first row. `IMMUTABLE` and `STABLE` results are cached within a statement. `SECURITY DEFINER` runs with the owner's rights, which is useful for helper functions in policies.

Built-ins include: `now()`, `current_date`, `current_user`, `session_user`, `current_user_id()` (alias `auth.uid()`), `gen_random_uuid()`, `random()`, `lower`, `upper`, `length`, `trim`, `ltrim`, `rtrim`, `substr`, `replace`, `concat`, `concat_ws`, `left`, `right`, `strpos`, `split_part`, `starts_with`, `ends_with`, `reverse`, `repeat`, `initcap`, `lpad`, `rpad`, `coalesce`, `nullif`, `greatest`, `least`, `abs`, `round`, `trunc`, `floor`, `ceil`, `sqrt`, `power`, `exp`, `ln`, `log`, `mod`, `sign`, `pi`, `date_trunc`, `date_part` / `extract(field FROM ts)`, `to_timestamp`, `json_build_object`, `json_build_array`, `to_json`, `json_typeof`, `json_array_length`, `typeof`, `version()`.

## Users, roles and privileges

```sql
CREATE USER alice WITH PASSWORD 'secret-pass' [SUPERUSER] [BYPASSRLS] [IN ROLE editors];
CREATE ROLE editors;
ALTER USER alice WITH PASSWORD '...' | SUPERUSER | NOSUPERUSER | BYPASSRLS | LOGIN | NOLOGIN;
DROP USER alice;
GRANT editors TO alice;            REVOKE editors FROM alice;
GRANT SELECT, INSERT, UPDATE, DELETE ON t1, t2 TO editors;
GRANT ALL ON ALL TABLES TO editors;
REVOKE DELETE ON t FROM editors;
```

Built-in roles:

* `anon`: used by anon API keys.
* `authenticated`: every user who signs in.
* `service_role`: used by service keys; superuser.
* `public`: everyone.

Only superusers run DDL.

## Row level security

```sql
ALTER TABLE notes ENABLE ROW LEVEL SECURITY;
CREATE [OR REPLACE] POLICY name ON notes
  [FOR ALL | SELECT | INSERT | UPDATE | DELETE]
  [TO role, ...]                    -- default: public
  [USING (expr)]                    -- which existing rows are visible / affected
  [WITH CHECK (expr)];              -- which new rows are allowed (defaults to USING)
DROP POLICY [IF EXISTS] name ON notes;
```

* With RLS enabled, rows are visible only if some applicable policy allows them. With no policies, nothing is visible.
* Superusers and `BYPASSRLS` roles skip policies.
* Policies may use sub-queries and functions.
* Inside a `SECURITY DEFINER` function, `current_user` is the owner, while `session_user` and `current_user_id()` remain the signed-in user.

## EXPLAIN

`EXPLAIN SELECT ...` shows the plan: scans, index scans with their conditions, hash joins, aggregates and sorts. `EXPLAIN ANALYZE` also runs the query and reports rows and time per node. `EXPLAIN` also works for `UPDATE` and `DELETE`.
