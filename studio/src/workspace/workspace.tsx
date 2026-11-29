// Workspace state: open tabs, the active tab, explorer pane, URL sync and persistence.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useLocation, useNavigate } from "react-router-dom";

export type TabKind =
  | "home" | "table" | "query" | "schema" | "policies" | "function"
  | "roles" | "keys" | "realtime" | "backups" | "logs" | "settings" | "databases";

export interface Tab {
  id: string;
  kind: TabKind;
  title: string;
  /** table name, function name, ... */
  ref?: string;
  /** query tabs */
  sql?: string;
  savedId?: string;
}

export type ExplorerSection = "database" | "security";

const TITLES: Record<TabKind, string> = {
  home: "Home", table: "Table", query: "Query", schema: "Schema", policies: "Policies", function: "Function",
  roles: "Users & Roles", keys: "API Keys", realtime: "Realtime", backups: "Backups", logs: "Logs", settings: "Settings",
  databases: "Databases",
};
const SINGLETONS: TabKind[] = ["home", "schema", "roles", "keys", "realtime", "backups", "logs", "settings", "databases"];

export function tabId(kind: TabKind, ref?: string): string {
  if (SINGLETONS.includes(kind)) return kind;
  return `${kind}:${ref ?? crypto.randomUUID().slice(0, 8)}`;
}

export function routeOf(t: Tab): string {
  switch (t.kind) {
    case "home": return "/";
    case "table": return `/table/${encodeURIComponent(t.ref ?? "")}`;
    case "policies": return `/policies/${encodeURIComponent(t.ref ?? "")}`;
    case "function": return `/function/${encodeURIComponent(t.ref ?? "new")}`;
    case "query": return `/query/${t.id.slice(6)}`;
    default: return `/${t.kind}`;
  }
}

/** Interpret a URL (including the old page URLs) as a tab to open. */
function tabFromPath(path: string, search: string): OpenSpec | null {
  const p = path.replace(/\/+$/, "") || "/";
  const seg = p.split("/").filter(Boolean).map(decodeURIComponent);
  if (p === "/") return { kind: "home" };
  const [a, b] = seg;
  if ((a === "table" || a === "tables") && b) return { kind: "table", ref: b };
  if (a === "tables") return { kind: "home" };
  if (a === "policies" && b) return { kind: "policies", ref: b };
  if (a === "function" || a === "functions") return b ? { kind: "function", ref: b } : null;
  if (a === "query" && b) return { kind: "query", id: `query:${b}` };
  if (a === "sql") {
    const q = new URLSearchParams(search).get("q");
    return { kind: "query", sql: q ?? "" };
  }
  if (a === "auth") return { kind: "roles" };
  if (["schema", "roles", "keys", "realtime", "backups", "logs", "settings", "databases"].includes(a)) return { kind: a as TabKind };
  return null;
}

export interface OpenSpec {
  kind: TabKind;
  ref?: string;
  id?: string;
  sql?: string;
  title?: string;
  savedId?: string;
  /** open in the background */
  background?: boolean;
}

interface WorkspaceApi {
  tabs: Tab[];
  active: string;
  explorer: ExplorerSection | null;
  explorerWidth: number;
  open: (s: OpenSpec) => string;
  close: (id: string) => void;
  closeOthers: (id: string) => void;
  closeWhere: (pred: (t: Tab) => boolean) => void;
  activate: (id: string) => void;
  update: (id: string, patch: Partial<Tab>) => void;
  setExplorer: (s: ExplorerSection | null) => void;
  toggleExplorer: (s: ExplorerSection) => void;
  setExplorerWidth: (w: number) => void;
  newQuery: (sql?: string, title?: string) => void;
}

const Ctx = createContext<WorkspaceApi | null>(null);
/** Set right before switching databases: the next workspace restores its own tabs instead of following the old URL. */
let ignoreUrlOnMount = false;
export function markDatabaseSwitch() {
  ignoreUrlOnMount = true;
}

const STORE_PREFIX = "drix.workspace.v2";
/** Each database keeps its own open tabs. */
const storeKey = (db: string) => (db === "main" ? STORE_PREFIX : `${STORE_PREFIX}:${db}`);

interface Persisted {
  tabs: Tab[];
  active: string;
  explorer: ExplorerSection | null;
  explorerWidth: number;
  queryCounter: number;
}

function load(db: string): Persisted {
  try {
    const raw = localStorage.getItem(storeKey(db));
    if (raw) {
      const p = JSON.parse(raw) as Persisted;
      if (Array.isArray(p.tabs) && p.tabs.length) return p;
    }
  } catch {
    /* ignore */
  }
  return { tabs: [{ id: "home", kind: "home", title: "Home" }], active: "home", explorer: "database", explorerWidth: 264, queryCounter: 0 };
}

export function WorkspaceProvider({ children, database = "main" }: { children: ReactNode; database?: string }) {
  const initial = useMemo(() => load(database), [database]);
  const [tabs, setTabs] = useState<Tab[]>(initial.tabs);
  const [active, setActive] = useState(initial.active);
  const [explorer, setExplorer] = useState<ExplorerSection | null>(initial.explorer);
  const [explorerWidth, setExplorerWidth] = useState(initial.explorerWidth);
  const counter = useRef(initial.queryCounter);
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const activeRef = useRef(active);
  activeRef.current = active;

  useEffect(() => {
    try {
      localStorage.setItem(storeKey(database), JSON.stringify({ tabs, active, explorer, explorerWidth, queryCounter: counter.current } satisfies Persisted));
    } catch {
      /* ignore */
    }
  }, [tabs, active, explorer, explorerWidth, database]);

  const open = useCallback((s: OpenSpec) => {
    const id = s.id ?? (s.kind === "query" ? `query:${crypto.randomUUID().slice(0, 8)}` : tabId(s.kind, s.ref));
    const existing = tabsRef.current.find((t) => t.id === id);
    if (!existing) {
      const title =
        s.title ??
        (s.kind === "query" ? `Query ${++counter.current}` : s.kind === "function" && !s.ref ? "New function" : s.ref ?? TITLES[s.kind]);
      const tab: Tab = { id, kind: s.kind, title, ref: s.ref, sql: s.kind === "query" ? s.sql ?? "" : undefined, savedId: s.savedId };
      setTabs((ts) => {
        const i = ts.findIndex((t) => t.id === activeRef.current);
        const next = [...ts];
        next.splice(i < 0 ? ts.length : i + 1, 0, tab);
        return next;
      });
    }
    if (!s.background) setActive(id);
    return id;
  }, []);

  const close = useCallback((id: string) => {
    setTabs((ts) => {
      const i = ts.findIndex((t) => t.id === id);
      if (i < 0) return ts;
      const next = ts.filter((t) => t.id !== id);
      if (next.length === 0) next.push({ id: "home", kind: "home", title: "Home" });
      if (activeRef.current === id) setActive(next[Math.max(0, i - 1)].id);
      return next;
    });
  }, []);

  const closeWhere = useCallback((pred: (t: Tab) => boolean) => {
    setTabs((ts) => {
      const next = ts.filter((t) => !pred(t));
      if (next.length === 0) next.push({ id: "home", kind: "home", title: "Home" });
      if (!next.some((t) => t.id === activeRef.current)) setActive(next[next.length - 1].id);
      return next;
    });
  }, []);

  const closeOthers = useCallback((id: string) => closeWhere((t) => t.id !== id), [closeWhere]);
  const update = useCallback((id: string, patch: Partial<Tab>) => setTabs((ts) => ts.map((t) => (t.id === id ? { ...t, ...patch } : t))), []);
  const toggleExplorer = useCallback((s: ExplorerSection) => setExplorer((cur) => (cur === s ? null : s)), []);
  const newQuery = useCallback((sql = "", title?: string) => void open({ kind: "query", sql, title }), [open]);

  // ---- URL <-> active tab ----
  const loc = useLocation();
  const nav = useNavigate();
  const lastRoute = useRef<string | null>(null);

  useEffect(() => {
    // URL changed (initial load, back/forward, a link): open what it points to
    const full = loc.pathname + loc.search;
    if (ignoreUrlOnMount) {
      ignoreUrlOnMount = false;
      return;
    }
    if (full === lastRoute.current) return;
    const spec = tabFromPath(loc.pathname, loc.search);
    if (spec) {
      if (spec.kind === "query" && spec.id && !tabsRef.current.some((t) => t.id === spec.id)) return;
      open(spec);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loc.pathname, loc.search]);

  useEffect(() => {
    const t = tabs.find((x) => x.id === active);
    if (!t) return;
    const r = routeOf(t);
    if (loc.pathname !== r || loc.search) {
      lastRoute.current = r;
      nav(r, { replace: false });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, tabs]);

  const api: WorkspaceApi = {
    tabs, active, explorer, explorerWidth, open, close, closeOthers, closeWhere, activate: setActive, update,
    setExplorer, toggleExplorer, setExplorerWidth, newQuery,
  };
  return <Ctx.Provider value={api}>{children}</Ctx.Provider>;
}

export function useWorkspace(): WorkspaceApi {
  const c = useContext(Ctx);
  if (!c) throw new Error("useWorkspace outside WorkspaceProvider");
  return c;
}

// ---- per-tab context: which tab a view belongs to, and its status-bar text ----

interface TabCtx {
  tab: Tab;
  active: boolean;
}
export const TabContext = createContext<TabCtx | null>(null);
export function useTab(): TabCtx {
  const c = useContext(TabContext);
  if (!c) throw new Error("useTab outside a tab");
  return c;
}

type StatusMap = Record<string, ReactNode>;
const StatusCtx = createContext<{ status: StatusMap; set: (id: string, n: ReactNode) => void }>({ status: {}, set: () => {} });

export function StatusProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<StatusMap>({});
  const set = useCallback((id: string, n: ReactNode) => setStatus((s) => (s[id] === n ? s : { ...s, [id]: n })), []);
  return <StatusCtx.Provider value={{ status, set }}>{children}</StatusCtx.Provider>;
}

export function useStatusMap() {
  return useContext(StatusCtx).status;
}

/** Publish a short status text for the current tab (shown in the status bar). */
export function useTabStatus(text: string | null) {
  const { set } = useContext(StatusCtx);
  const tab = useContext(TabContext);
  useEffect(() => {
    if (tab) set(tab.tab.id, text);
  }, [tab?.tab.id, text, set, tab]);
}
