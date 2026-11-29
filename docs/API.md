# DrixDB HTTP API

The base path is `/v1`. Send credentials as `Authorization: Bearer <token>` (from login) or as an `apikey: <key>` header. For WebSockets use `?token=` or `?apikey=`.

## Databases

One server can hold several databases (projects). Each has its own tables, users, roles, policies, API keys, history, saved queries and backups. `main` always exists; others live in `data_dir/databases/<name>/`.

Pick the database with the `x-drix-database: <name>` header or a `?db=<name>` query parameter (also on the realtime WebSocket). Without either, the request goes to the database the credential belongs to:

* **Tokens** are issued for the database you signed in to (`database` in the login body, default `main`). They only work there, except for **server admins** — superusers of `main` — whose tokens work in every database, with superuser rights.
* **API keys** belong to the database they were created in, so `apikey` requests need no header.

| | |
|---|---|
| `GET /databases` | databases you can open → `{items: [{name, main, size_bytes, tables, rows, users, created_at}], can_manage}` |
| `POST /databases` `{name}` | create one (server admins). Names: lowercase letters, digits, `-` and `_`, starting with a letter, max 40 characters |
| `DELETE /databases/{name}` | delete one (server admins). The files are moved to `data_dir/trash/`, so they can be recovered by hand; `main` can't be deleted |

## Auth

| | |
|---|---|
| `POST /auth/login` `{username, password, database?}` | → `{token, expires_at, user, database, server_admin}` |
| `GET /auth/me` | current identity → `{user, database, server_admin}` |
| `POST /sessions` | server-side session for multi-request transactions → `{session}`; send it as `x-drix-session` |
| `DELETE /sessions/{id}` | close a session (rolls back an open transaction) |

## SQL

`POST /sql` with body `{"sql": "...", "max_rows": 1000, "silent": false}`:

```json
{ "results": [
    { "kind": "rows", "columns": [{"name": "id", "type": "int"}], "rows": [[1]], "row_count": 1, "elapsed_ms": 0.4 },
    { "kind": "command", "tag": "INSERT", "rows_affected": 2 },
    { "kind": "error", "error": { "code": "constraint_violation", "message": "..." } } ],
  "in_transaction": false }
```

A script stops at the first error. Superusers can pass `"as_role": "alice"` to run the statement as another role.

## REST (auto-generated for every table)

| | |
|---|---|
| `GET /rest/{table}?select=a,b&order=a.desc&limit=20&offset=40` | list rows |
| `GET /rest/{table}?age=gte.18&name=ilike.*an*&id=in.(1,2,3)&deleted_at=is.null` | filters: `eq neq gt gte lt lte like ilike is in`, negate with `not.` |
| `POST /rest/{table}` body: object or array | insert, returns the new rows |
| `POST /rest/{table}?on_conflict=id` + `Prefer: resolution=merge-duplicates` | upsert (`ignore-duplicates` for DO NOTHING) |
| `PATCH /rest/{table}?id=eq.1` body: object | update the matching rows |
| `DELETE /rest/{table}?id=eq.1` | delete the matching rows (filters are required, or pass `?all=true`) |

Send `Prefer: count=exact` to get `Content-Range: 0-19/250` and `X-Total-Count`. Grants and RLS apply exactly as for SQL.

## Realtime

`GET /realtime` upgrades to a WebSocket.

```json
→ {"type":"subscribe","id":"s1","table":"notes","events":["INSERT","UPDATE"],"filter":"owner=eq.alice"}
← {"type":"subscribed","id":"s1","table":"notes"}
← {"type":"change","subscription":"s1","table":"notes","op":"INSERT","new":{...},"old":null,"ts":"..."}
→ {"type":"unsubscribe","id":"s1"}      → {"type":"ping"}
```

Events are sent after commit, and only if the subscriber may read the row (SELECT grant + RLS). Table `"*"` (all tables) is for superusers only.

## Administration (superuser)

| | |
|---|---|
| `GET /schema` | tables, columns, indexes, foreign keys, policies, grants, functions, roles |
| `GET /metrics` | storage, cache and engine counters, plus a per-second series for the last 5 minutes |
| `GET /logs` | server log |
| `GET /history`, `DELETE /history` | query history (users see their own) |
| `GET/POST /saved-queries`, `PUT/DELETE /saved-queries/{id}` | saved queries |
| `GET/POST /api-keys`, `DELETE /api-keys/{id}` | API keys `{name, kind: "anon" \| "service"}`; the key is returned once |
| `GET/POST /backups`, `POST /backups/{id}/restore`, `GET /backups/{id}/download`, `DELETE /backups/{id}` | snapshots |
| `GET /health` | no auth required |
