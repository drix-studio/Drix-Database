// Typed client for the drixd HTTP API.

export type DataType =
  | "bool" | "int" | "bigint" | "float" | "decimal" | "text"
  | "timestamp" | "date" | "uuid" | "json" | "bytes";

export interface ResultColumn {
  name: string;
  type: DataType | null;
  table?: string;
}

export interface PlanNode {
  op: string;
  detail: string[];
  children: PlanNode[];
  actual?: { rows: number; loops: number; nanos: number };
}

interface Base {
  sql: string;
  elapsed_ms: number;
}
export type StatementResult =
  | (Base & { kind: "rows"; columns: ResultColumn[]; rows: unknown[][]; row_count: number; truncated: boolean; rows_scanned: number })
  | (Base & { kind: "command"; tag: string; rows_affected: number; message: string | null })
  | (Base & { kind: "explain"; plan: PlanNode; text: string })
  | (Base & { kind: "error"; error: { code: string; message: string } });

export interface SqlResponse {
  results: StatementResult[];
  elapsed_ms: number;
  in_transaction: boolean;
  warning: string | null;
}

export interface ColumnInfo {
  name: string;
  type: DataType;
  type_display: string;
  nullable: boolean;
  default: string | null;
  serial: boolean;
  primary_key: boolean;
  max_length: number | null;
}
export interface IndexInfo {
  name: string;
  columns: string[];
  unique: boolean;
  primary: boolean;
}
export interface ForeignKeyInfo {
  name: string;
  columns: string[];
  ref_table: string;
  ref_columns: string[];
  on_delete: string;
}
export interface PolicyInfo {
  name: string;
  command: "ALL" | "SELECT" | "INSERT" | "UPDATE" | "DELETE";
  roles: string[];
  using: string | null;
  check: string | null;
}
export interface TableInfo {
  name: string;
  columns: ColumnInfo[];
  primary_key: string[];
  indexes: IndexInfo[];
  foreign_keys: ForeignKeyInfo[];
  checks: { name: string; expr: string }[];
  rls_enabled: boolean;
  policies: PolicyInfo[];
  grants: Record<string, string[]>;
  row_count: number;
  created_at: string;
}
export interface FunctionInfo {
  name: string;
  params: { name: string; type: DataType }[];
  returns: DataType;
  body: string;
  volatility: string;
  security_definer: boolean;
  owner: string;
  created_at: string;
}
export interface RoleInfo {
  name: string;
  id: string;
  login: boolean;
  superuser: boolean;
  bypass_rls: boolean;
  member_of: string[];
  builtin: boolean;
  has_password: boolean;
  created_at: string;
}
export interface Schema {
  tables: TableInfo[];
  functions: FunctionInfo[];
  roles: RoleInfo[];
}

export interface Identity {
  user: string;
  user_id: string;
  superuser: boolean;
  bypass_rls: boolean;
  roles: string[];
}

export interface Metrics {
  version: string;
  uptime_seconds: number;
  database: {
    file_bytes: number; wal_bytes: number; pages: number; page_size: number; cached_pages: number;
    cache_hit_ratio: number; commits: number; checkpoints: number; tables: number; rows: number;
    indexes: number; functions: number; policies: number; roles: number;
  };
  engine: { statements: number; errors: number; rows_returned: number; rows_written: number; rows_scanned: number };
  connections: { sessions: number; realtime_clients: number };
  tables: { name: string; rows: number }[];
  series: { t: number; statements: number; errors: number; rows_written: number; rows_returned: number; avg_ms: number }[];
}

export interface LogLine {
  ts: string;
  level: "info" | "warn" | "error";
  message: string;
}
export interface HistoryEntry {
  id: string;
  user: string;
  sql: string;
  ts: string;
  elapsed_ms: number;
  ok: boolean;
  rows: number;
  error?: string;
}
export interface SavedQuery {
  id: string;
  name: string;
  sql: string;
  owner: string;
  created_at: string;
  updated_at: string;
}
export interface ApiKey {
  id: string;
  name: string;
  kind: "anon" | "service";
  prefix: string;
  created_at: string;
}
export interface Backup {
  id: string;
  label: string;
  created_at: string;
  size_bytes: number;
  automatic: boolean;
  tables: number;
  rows: number;
}

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) {
    super(message);
  }
}

const SERVER_KEY = "drix.server";
const TOKEN_KEY = "drix.token";
const DB_KEY = "drix.database";
export const MAIN_DB = "main";

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function write(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    /* storage unavailable */
  }
}

/** True when the Studio runs inside the desktop app (Tauri). */
export const isDesktop = typeof window !== "undefined" && ("__TAURI_INTERNALS__" in window || window.location.protocol === "tauri:" || window.location.hostname === "tauri.localhost");

export interface DesktopServerInfo {
  url: string;
  managed: boolean;
  data_dir: string | null;
  admin_user: string | null;
  admin_password: string | null;
  error: string | null;
}

/** In the desktop app: details about the local database the app started (if any). */
export async function desktopServerInfo(): Promise<DesktopServerInfo | null> {
  const t = (window as unknown as { __TAURI_INTERNALS__?: { invoke: (cmd: string) => Promise<unknown> } }).__TAURI_INTERNALS__;
  if (!t) return null;
  try {
    return (await t.invoke("local_server")) as DesktopServerInfo;
  } catch {
    return null;
  }
}

/** Base URL of the server; empty string = same origin as the Studio. */
export function serverUrl(): string {
  const stored = read(SERVER_KEY);
  if (stored === null && isDesktop) return "http://127.0.0.1:7070";
  return (stored ?? "").replace(/\/+$/, "");
}
export function hasStoredServer(): boolean {
  return read(SERVER_KEY) !== null;
}
export function setServerUrl(url: string) {
  write(SERVER_KEY, url.trim() ? url.trim().replace(/\/+$/, "") : null);
}
export function serverLabel(): string {
  const s = serverUrl();
  if (!s) return window.location.host;
  try {
    return new URL(s).host;
  } catch {
    return s;
  }
}
export function getToken(): string | null {
  return read(TOKEN_KEY);
}
export function setToken(t: string | null) {
  write(TOKEN_KEY, t);
}

/** The database (project) the Studio is working in. */
export function currentDatabase(): string {
  return read(DB_KEY) || MAIN_DB;
}
export function setCurrentDatabase(name: string | null) {
  write(DB_KEY, name && name !== MAIN_DB ? name : null);
}

export interface DatabaseInfo {
  name: string;
  main: boolean;
  size_bytes: number;
  tables: number;
  rows: number;
  users: number;
  created_at: string | null;
}

let unauthorizedHandler: (() => void) | null = null;
export function onUnauthorized(fn: () => void) {
  unauthorizedHandler = fn;
}

async function request<T>(path: string, init: { method?: string; body?: unknown; auth?: boolean } = {}): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (init.auth !== false && token) headers.authorization = `Bearer ${token}`;
  if (init.auth !== false) headers["x-drix-database"] = currentDatabase();
  if (init.body !== undefined) headers["content-type"] = "application/json";
  let res: Response;
  try {
    res = await fetch(`${serverUrl()}/v1${path}`, {
      method: init.method ?? (init.body !== undefined ? "POST" : "GET"),
      headers,
      body: init.body !== undefined ? JSON.stringify(init.body) : undefined,
    });
  } catch {
    throw new ApiError(0, "network", `Cannot reach the server at ${serverLabel()}`);
  }
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let data: any = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    throw new ApiError(res.status, "bad_response", `Unexpected response from server (${res.status})`);
  }
  if (!res.ok) {
    if (res.status === 401 && init.auth !== false) unauthorizedHandler?.();
    throw new ApiError(res.status, data?.error?.code ?? "error", data?.error?.message ?? `Request failed (${res.status})`);
  }
  return data as T;
}

export const api = {
  health: () => request<{ status: string; version: string; uptime_seconds: number }>("/health", { auth: false }),
  login: (username: string, password: string, database?: string) =>
    request<{ token: string; expires_at: string; user: Identity; database: string; server_admin: boolean }>("/auth/login", {
      body: { username, password, database: database || undefined },
      auth: false,
    }),
  me: () => request<{ user: Identity; database: string; server_admin: boolean }>("/auth/me"),
  databases: () => request<{ items: DatabaseInfo[]; can_manage: boolean }>("/databases"),
  createDatabase: (name: string) => request<DatabaseInfo>("/databases", { body: { name } }),
  deleteDatabase: (name: string) => request<{ deleted: string; moved_to: string }>(`/databases/${encodeURIComponent(name)}`, { method: "DELETE" }),
  sql: (sql: string, opts: { maxRows?: number; silent?: boolean; asRole?: string } = {}) =>
    request<SqlResponse>("/sql", { body: { sql, max_rows: opts.maxRows, silent: opts.silent ?? false, as_role: opts.asRole } }),
  schema: () => request<Schema>("/schema"),
  metrics: () => request<Metrics>("/metrics"),
  logs: (limit = 200) => request<{ items: LogLine[] }>(`/logs?limit=${limit}`),
  history: (limit = 100) => request<{ items: HistoryEntry[] }>(`/history?limit=${limit}`),
  clearHistory: () => request<void>("/history", { method: "DELETE" }),
  savedQueries: () => request<{ items: SavedQuery[] }>("/saved-queries"),
  saveQuery: (name: string, sql: string, id?: string) =>
    request<{ id: string; name: string }>(id ? `/saved-queries/${id}` : "/saved-queries", { method: id ? "PUT" : "POST", body: { name, sql } }),
  deleteQuery: (id: string) => request<void>(`/saved-queries/${id}`, { method: "DELETE" }),
  apiKeys: () => request<{ items: ApiKey[] }>("/api-keys"),
  createApiKey: (name: string, kind: "anon" | "service") =>
    request<{ id: string; name: string; kind: string; key: string }>("/api-keys", { body: { name, kind } }),
  deleteApiKey: (id: string) => request<void>(`/api-keys/${id}`, { method: "DELETE" }),
  backups: () => request<{ items: Backup[]; auto_backup_hours: number }>("/backups"),
  createBackup: (label: string) => request<Backup>("/backups", { body: { label } }),
  restoreBackup: (id: string) => request<{ restored: string }>(`/backups/${id}/restore`, { method: "POST" }),
  deleteBackup: (id: string) => request<void>(`/backups/${id}`, { method: "DELETE" }),
  async downloadBackup(id: string) {
    const res = await fetch(`${serverUrl()}/v1/backups/${id}/download`, { headers: { authorization: `Bearer ${getToken()}`, "x-drix-database": currentDatabase() } });
    if (!res.ok) throw new ApiError(res.status, "download", "Download failed");
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `drix-${currentDatabase()}-${id}.db`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 2000);
  },
};

/** Run SQL and throw on the first failed statement. */
export async function runSql(sql: string, opts: { silent?: boolean; asRole?: string; maxRows?: number } = {}) {
  const res = await api.sql(sql, { silent: opts.silent ?? true, asRole: opts.asRole, maxRows: opts.maxRows });
  const failed = res.results.find((r) => r.kind === "error");
  if (failed && failed.kind === "error") throw new ApiError(400, failed.error.code, failed.error.message);
  return res;
}

/** Run a single SELECT and return rows as objects. */
export async function queryRows<T = Record<string, unknown>>(sql: string, opts: { asRole?: string; maxRows?: number } = {}): Promise<{ columns: ResultColumn[]; rows: T[]; truncated: boolean }> {
  const res = await runSql(sql, { ...opts, silent: true });
  const last = [...res.results].reverse().find((r) => r.kind === "rows");
  if (!last || last.kind !== "rows") return { columns: [], rows: [], truncated: false };
  const rows = last.rows.map((r) => Object.fromEntries(last.columns.map((c, i) => [c.name, r[i]])) as T);
  return { columns: last.columns, rows, truncated: last.truncated };
}
