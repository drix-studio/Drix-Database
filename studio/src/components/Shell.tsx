import { createContext, lazy, Suspense, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import {
  Archive, Code2, Database, FunctionSquare, Home, KeyRound, Layers, LogOut, Moon, MoreHorizontal, Network, Plus, Radio,
  ScrollText, Search, Settings, ShieldCheck, Sun, Table2, Users, X, type LucideIcon,
} from "lucide-react";
import { useAuth } from "../auth/AuthContext";
import { api, serverLabel } from "../lib/api";
import { useIsMobile, useRealtimeStatus } from "../lib/hooks";
import { applyTheme, getThemePref } from "../lib/theme";
import { initials, formatMs } from "../lib/format";
import { StatusProvider, TabContext, useStatusMap, useWorkspace, type Tab, type TabKind } from "../workspace/workspace";
import { Explorer } from "../workspace/Explorer";
import { CommandPalette } from "./CommandPalette";
import { Sheet } from "./Dialog";
import { Logo } from "./Logo";
import { Kbd, MOD, Spinner, Tip } from "./ui";
import { CreateTableDialog } from "../pages/TableEditor";
import { DatabaseSwitcher, DbGlyph, NewDatabaseDrawer } from "./Databases";

// ---------------------------------------------------------------- views

const HomeView = lazy(() => import("../pages/Overview"));
const TableTab = lazy(() => import("../pages/TableEditor"));
const QueryView = lazy(() => import("../pages/SqlPage"));
const SchemaView = lazy(() => import("../pages/SchemaPage"));
const PoliciesTab = lazy(() => import("../pages/PoliciesPage"));
const FunctionTab = lazy(() => import("../pages/FunctionsPage"));
const RolesView = lazy(() => import("../pages/AuthPage"));
const KeysView = lazy(() => import("../pages/KeysPage"));
const RealtimeView = lazy(() => import("../pages/RealtimePage"));
const BackupsView = lazy(() => import("../pages/BackupsPage"));
const LogsView = lazy(() => import("../pages/LogsPage"));
const SettingsView = lazy(() => import("../pages/SettingsPage"));
const DatabasesView = lazy(() => import("../pages/DatabasesPage"));

const VIEWS: Record<TabKind, React.ComponentType> = {
  home: HomeView, table: TableTab, query: QueryView, schema: SchemaView, policies: PoliciesTab, function: FunctionTab,
  roles: RolesView, keys: KeysView, realtime: RealtimeView, backups: BackupsView, logs: LogsView, settings: SettingsView,
  databases: DatabasesView,
};

export const TAB_ICON: Record<TabKind, { icon: LucideIcon; color: string }> = {
  home: { icon: Home, color: "var(--text-2)" },
  table: { icon: Table2, color: "var(--blue)" },
  query: { icon: Code2, color: "var(--accent)" },
  schema: { icon: Network, color: "var(--violet)" },
  policies: { icon: ShieldCheck, color: "var(--green)" },
  function: { icon: FunctionSquare, color: "var(--orange)" },
  roles: { icon: Users, color: "var(--text-2)" },
  keys: { icon: KeyRound, color: "var(--yellow)" },
  realtime: { icon: Radio, color: "var(--green)" },
  backups: { icon: Archive, color: "var(--text-2)" },
  logs: { icon: ScrollText, color: "var(--text-2)" },
  settings: { icon: Settings, color: "var(--text-2)" },
  databases: { icon: Database, color: "var(--accent)" },
};

export function TabIcon({ kind, size = 14 }: { kind: TabKind; size?: number }) {
  const { icon: Icon, color } = TAB_ICON[kind];
  return <Icon size={size} color={color} style={{ flex: "none" }} />;
}

function tabLabel(t: Tab) {
  if (t.kind === "policies") return `Policies · ${t.ref}`;
  return t.title;
}

// ---------------------------------------------------------------- global dialogs

interface DialogsApi {
  createTable: () => void;
  createDatabase: () => void;
}
const DialogsCtx = createContext<DialogsApi>({ createTable: () => {}, createDatabase: () => {} });
export const useDialogs = () => useContext(DialogsCtx);

// ---------------------------------------------------------------- shell

export function Shell() {
  const mobile = useIsMobile();
  const ws = useWorkspace();
  const { user } = useAuth();
  const [palette, setPalette] = useState(false);
  const [createTable, setCreateTable] = useState(false);
  const [createDatabase, setCreateDatabase] = useState(false);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPalette((p) => !p);
      } else if (mod && e.key.toLowerCase() === "b") {
        e.preventDefault();
        ws.setExplorer(ws.explorer ? null : "database");
      } else if (e.altKey && e.key.toLowerCase() === "n") {
        e.preventDefault();
        ws.newQuery();
      } else if (e.altKey && e.key.toLowerCase() === "w") {
        e.preventDefault();
        ws.close(ws.active);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [ws]);

  const dialogs: DialogsApi = { createTable: () => setCreateTable(true), createDatabase: () => setCreateDatabase(true) };

  return (
    <DialogsCtx.Provider value={dialogs}>
      <StatusProvider>
        {mobile ? <MobileShell onPalette={() => setPalette(true)} /> : <DesktopShell onPalette={() => setPalette(true)} />}
        <CommandPalette open={palette} onClose={() => setPalette(false)} />
        {user?.superuser && (
          <CreateTableDialog open={createTable} onOpenChange={setCreateTable} onCreated={(name) => ws.open({ kind: "table", ref: name })} />
        )}
        <NewDatabaseDrawer open={createDatabase} onOpenChange={setCreateDatabase} />
      </StatusProvider>
    </DialogsCtx.Provider>
  );
}

function DesktopShell({ onPalette }: { onPalette: () => void }) {
  const ws = useWorkspace();
  return (
    <div className="ws" style={{ ["--explorer-w" as string]: `${ws.explorerWidth}px` }}>
      <TitleBar onPalette={onPalette} />
      <div className={`ws-body ${ws.explorer ? "" : "no-explorer"}`}>
        <Rail />
        {ws.explorer && (
          <>
            <Explorer section={ws.explorer} />
            <ExplorerResizer />
          </>
        )}
        <main className="ws-main">
          <TabStrip />
          <TabViews />
        </main>
      </div>
      <StatusBar />
    </div>
  );
}

function ExplorerResizer() {
  const ws = useWorkspace();
  return (
    <div
      className="ws-resizer"
      role="separator"
      aria-orientation="vertical"
      onPointerDown={(e) => {
        e.preventDefault();
        const startX = e.clientX;
        const start = ws.explorerWidth;
        const move = (ev: PointerEvent) => ws.setExplorerWidth(Math.max(200, Math.min(480, start + ev.clientX - startX)));
        const up = () => {
          window.removeEventListener("pointermove", move);
          window.removeEventListener("pointerup", up);
        };
        window.addEventListener("pointermove", move);
        window.addEventListener("pointerup", up);
      }}
    />
  );
}

// ---------------------------------------------------------------- title bar

function NewMenu({ children }: { children: ReactNode }) {
  const ws = useWorkspace();
  const { user } = useAuth();
  const { createTable } = useDialogs();
  return (
    <DM.Root>
      <DM.Trigger asChild>{children}</DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align="end" sideOffset={6}>
          <DM.Item className="menu-item" onSelect={() => ws.newQuery()}>
            <Code2 size={14} /> New query <span className="menu-kbd">⌥N</span>
          </DM.Item>
          {user?.superuser && (
            <>
              <DM.Item className="menu-item" onSelect={createTable}>
                <Table2 size={14} /> New table
              </DM.Item>
              <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "function" })}>
                <FunctionSquare size={14} /> New function
              </DM.Item>
            </>
          )}
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

function UserMenu({ children }: { children: ReactNode }) {
  const { user, logout } = useAuth();
  const ws = useWorkspace();
  return (
    <DM.Root>
      <DM.Trigger asChild>{children}</DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align="end" sideOffset={6}>
          <div className="menu-head">
            <div style={{ fontWeight: 600 }}>{user?.user}</div>
            <div className="faint" style={{ fontSize: 12 }}>
              {user?.superuser ? "Superuser" : "User"} · {serverLabel()}
            </div>
          </div>
          <DM.Separator className="menu-sep" />
          <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "databases" })}>
            <Database size={14} /> Databases
          </DM.Item>
          <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "settings" })}>
            <Settings size={14} /> Settings
          </DM.Item>
          <DM.Item className="menu-item danger" onSelect={logout}>
            <LogOut size={14} /> Sign out
          </DM.Item>
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

function ThemeToggle() {
  const [dark, setDark] = useState(() => document.documentElement.dataset.theme === "dark");
  return (
    <Tip content={dark ? "Light theme" : "Dark theme"}>
      <button
        className="tb-btn"
        aria-label="Toggle theme"
        onClick={() => {
          applyTheme(dark ? "light" : "dark");
          setDark(!dark);
        }}
      >
        {dark ? <Sun size={15} /> : <Moon size={15} />}
      </button>
    </Tip>
  );
}

function TitleBar({ onPalette }: { onPalette: () => void }) {
  const { user } = useAuth();
  const ws = useWorkspace();
  const { createDatabase } = useDialogs();
  void getThemePref;
  return (
    <header className="titlebar">
      <div className="tb-left">
        <Logo size={22} />
        <span className="tb-brand">DrixDB</span>
        <span className="tb-slash">/</span>
        <DatabaseSwitcher onNew={createDatabase} onManage={() => ws.open({ kind: "databases" })} />
        <span className="tb-host">
          <span className="dot green" /> {serverLabel()}
        </span>
      </div>
      <button className="cmdbar" onClick={onPalette}>
        <Search size={14} />
        <span className="grow">Search tables, open views, run commands…</span>
        <Kbd>{MOD}</Kbd>
        <Kbd>K</Kbd>
      </button>
      <div className="tb-right">
        <NewMenu>
          <button className="btn sm primary">
            <Plus size={14} /> New
          </button>
        </NewMenu>
        <ThemeToggle />
        <UserMenu>
          <button className="tb-avatar" aria-label="Account">
            <span className="avatar">{initials(user?.user ?? "?")}</span>
          </button>
        </UserMenu>
      </div>
    </header>
  );
}

// ---------------------------------------------------------------- rail

function Rail() {
  const ws = useWorkspace();
  const { user } = useAuth();
  const activeKind = ws.tabs.find((t) => t.id === ws.active)?.kind;
  const item = (key: string, label: string, Icon: LucideIcon, onClick: () => void, on: boolean) => (
    <Tip key={key} content={label} side="right">
      <button className={`rail-btn ${on ? "on" : ""}`} onClick={onClick} aria-label={label} aria-pressed={on}>
        <Icon size={19} strokeWidth={1.7} />
      </button>
    </Tip>
  );
  return (
    <nav className="rail" aria-label="Views">
      {item("db", "Database explorer (⌘B)", Database, () => ws.toggleExplorer("database"), ws.explorer === "database")}
      {user?.superuser && item("sec", "Security", ShieldCheck, () => ws.toggleExplorer("security"), ws.explorer === "security")}
      <div className="rail-sep" />
      {item("home", "Home", Home, () => ws.open({ kind: "home" }), activeKind === "home")}
      {item("schema", "Schema diagram", Network, () => ws.open({ kind: "schema" }), activeKind === "schema")}
      {item("rt", "Realtime", Radio, () => ws.open({ kind: "realtime" }), activeKind === "realtime")}
      {user?.superuser && item("bk", "Backups", Archive, () => ws.open({ kind: "backups" }), activeKind === "backups")}
      {item("logs", "Logs", ScrollText, () => ws.open({ kind: "logs" }), activeKind === "logs")}
      <div className="grow" />
      {item("settings", "Settings", Settings, () => ws.open({ kind: "settings" }), activeKind === "settings")}
    </nav>
  );
}

// ---------------------------------------------------------------- tabs

function TabStrip() {
  const ws = useWorkspace();
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    ref.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [ws.active]);
  return (
    <div className="tabstrip" role="tablist" ref={ref}>
      {ws.tabs.map((t) => (
        <div
          key={t.id}
          role="tab"
          aria-selected={t.id === ws.active}
          className="wtab"
          title={tabLabel(t)}
          onClick={() => ws.activate(t.id)}
          onAuxClick={(e) => {
            if (e.button === 1) ws.close(t.id);
          }}
        >
          <TabIcon kind={t.kind} size={13} />
          <span className="wtab-title">{tabLabel(t)}</span>
          <button
            className="wtab-close"
            aria-label={`Close ${tabLabel(t)}`}
            onClick={(e) => {
              e.stopPropagation();
              ws.close(t.id);
            }}
          >
            <X size={12} />
          </button>
        </div>
      ))}
      <NewMenu>
        <button className="tabstrip-add" aria-label="New tab">
          <Plus size={14} />
        </button>
      </NewMenu>
      <div className="grow" />
    </div>
  );
}

function TabViews() {
  const ws = useWorkspace();
  // mount a view the first time it becomes active, then keep it alive (state, scroll, results)
  const [visited, setVisited] = useState<Set<string>>(() => new Set([ws.active]));
  useEffect(() => {
    setVisited((v) => (v.has(ws.active) ? v : new Set(v).add(ws.active)));
  }, [ws.active]);
  return (
    <div className="ws-views">
      {ws.tabs
        .filter((t) => visited.has(t.id) || t.id === ws.active)
        .map((t) => {
          const View = VIEWS[t.kind];
          const active = t.id === ws.active;
          return (
            <section key={t.id} className="view" hidden={!active} role="tabpanel">
              <TabContext.Provider value={{ tab: t, active }}>
                <Suspense
                  fallback={
                    <div className="empty grow">
                      <Spinner />
                    </div>
                  }
                >
                  <View />
                </Suspense>
              </TabContext.Provider>
            </section>
          );
        })}
    </div>
  );
}

// ---------------------------------------------------------------- status bar

function StatusBar() {
  const ws = useWorkspace();
  const status = useStatusMap();
  const { user, database } = useAuth();
  const rt = useRealtimeStatus();
  const ping = useQuery({
    queryKey: ["ping"],
    queryFn: async () => {
      const t = performance.now();
      const h = await api.health();
      return { ms: performance.now() - t, version: h.version };
    },
    refetchInterval: 10_000,
  });
  const up = ping.isSuccess && !ping.isError;
  return (
    <footer className="statusbar-g">
      <span className="sb-item">
        <span className={`dot ${up ? "green" : ping.isError ? "red" : "yellow"}`} />
        {up ? "Connected" : ping.isError ? "Disconnected" : "Connecting"} · {serverLabel()}
      </span>
      <span className="sb-item">
        <Database size={12} /> {database}
      </span>
      <span className="sb-item">
        <Users size={12} /> {user?.user}
      </span>
      {status[ws.active] && <span className="sb-item sb-main">{status[ws.active]}</span>}
      <span className="grow" />
      <span className="sb-item">
        <Radio size={12} color={rt === "open" ? "var(--green)" : undefined} /> {rt === "open" ? "Live" : "Realtime idle"}
      </span>
      {ping.data && <span className="sb-item num">{formatMs(ping.data.ms)}</span>}
      <span className="sb-item">
        <Layers size={12} /> {ws.tabs.length} tabs
      </span>
      <span className="sb-item">DrixDB {ping.data?.version ?? ""}</span>
    </footer>
  );
}

// ---------------------------------------------------------------- mobile

function MobileShell({ onPalette }: { onPalette: () => void }) {
  const ws = useWorkspace();
  const { user, logout, database } = useAuth();
  const { createDatabase } = useDialogs();
  const [explorerOpen, setExplorerOpen] = useState(false);
  const [tabsOpen, setTabsOpen] = useState(false);
  const [more, setMore] = useState(false);
  const active = ws.tabs.find((t) => t.id === ws.active);

  // opening something from the explorer closes it
  const lastActive = useRef(ws.active);
  useEffect(() => {
    if (lastActive.current !== ws.active) {
      setExplorerOpen(false);
      setTabsOpen(false);
      setMore(false);
    }
    lastActive.current = ws.active;
  }, [ws.active]);

  return (
    <div className="mws">
      <header className="m-titlebar">
        <DatabaseSwitcher onNew={createDatabase} onManage={() => { setExplorerOpen(false); ws.open({ kind: "databases" }); }}>
          <button className="m-dbbtn" aria-label={`Database: ${database}. Switch database`}>
            <DbGlyph name={database} size={26} />
          </button>
        </DatabaseSwitcher>
        <button className="m-tabtitle" onClick={() => setTabsOpen(true)}>
          {active && <TabIcon kind={active.kind} />}
          <span>{explorerOpen ? "Explorer" : active ? tabLabel(active) : "Drix"}</span>
          <span className="m-tabcount">{ws.tabs.length}</span>
        </button>
        <button className="tb-btn" onClick={onPalette} aria-label="Search">
          <Search size={18} />
        </button>
        <NewMenu>
          <button className="tb-btn" aria-label="New">
            <Plus size={19} />
          </button>
        </NewMenu>
      </header>
      <div className="m-body">
        {explorerOpen ? <Explorer section={ws.explorer ?? "database"} mobile /> : <TabViews />}
      </div>
      <nav className="m-nav" aria-label="Main">
        <button
          className={explorerOpen && ws.explorer !== "security" ? "on" : ""}
          onClick={() => {
            ws.setExplorer("database");
            setExplorerOpen(!(explorerOpen && ws.explorer === "database"));
          }}
        >
          <Database size={20} strokeWidth={1.7} /> Data
        </button>
        <button className={!explorerOpen && active?.kind === "query" ? "on" : ""} onClick={() => (active?.kind === "query" ? setExplorerOpen(false) : ws.newQuery())}>
          <Code2 size={20} strokeWidth={1.7} /> SQL
        </button>
        <button className={!explorerOpen && active?.kind === "schema" ? "on" : ""} onClick={() => { setExplorerOpen(false); ws.open({ kind: "schema" }); }}>
          <Network size={20} strokeWidth={1.7} /> Schema
        </button>
        {user?.superuser ? (
          <button
            className={explorerOpen && ws.explorer === "security" ? "on" : ""}
            onClick={() => {
              ws.setExplorer("security");
              setExplorerOpen(true);
            }}
          >
            <ShieldCheck size={20} strokeWidth={1.7} /> Security
          </button>
        ) : (
          <button className={!explorerOpen && active?.kind === "home" ? "on" : ""} onClick={() => { setExplorerOpen(false); ws.open({ kind: "home" }); }}>
            <Home size={20} strokeWidth={1.7} /> Home
          </button>
        )}
        <button onClick={() => setMore(true)}>
          <MoreHorizontal size={20} strokeWidth={1.7} /> More
        </button>
      </nav>

      <Sheet open={tabsOpen} onOpenChange={setTabsOpen} title={`Open tabs (${ws.tabs.length})`}>
        <div className="list">
          {ws.tabs.map((t) => (
            <div key={t.id} className={`list-item ${t.id === ws.active ? "active" : ""}`} style={{ height: 46 }} onClick={() => { setExplorerOpen(false); ws.activate(t.id); setTabsOpen(false); }}>
              <TabIcon kind={t.kind} size={16} />
              <span className="name">{tabLabel(t)}</span>
              <button className="btn ghost sm icon" style={{ marginLeft: "auto" }} aria-label={`Close ${tabLabel(t)}`} onClick={(e) => { e.stopPropagation(); ws.close(t.id); }}>
                <X size={14} />
              </button>
            </div>
          ))}
        </div>
      </Sheet>
      <Sheet open={more} onOpenChange={setMore} title="More">
        <div className="list">
          {(
            [
              ["home", "Home"],
              ["databases", "Databases"],
              ["realtime", "Realtime"],
              ...(user?.superuser ? ([["roles", "Users & Roles"], ["keys", "API Keys"], ["backups", "Backups"]] as const) : []),
              ["logs", "Logs"],
              ["settings", "Settings"],
            ] as [TabKind, string][]
          ).map(([k, label]) => (
            <button key={k} className="list-item" style={{ height: 46 }} onClick={() => { setExplorerOpen(false); ws.open({ kind: k }); setMore(false); }}>
              <TabIcon kind={k} size={17} /> {label}
            </button>
          ))}
          <button className="list-item" style={{ height: 46, color: "var(--red)" }} onClick={logout}>
            <LogOut size={17} /> Sign out ({user?.user})
          </button>
        </div>
      </Sheet>
    </div>
  );
}

// ---------------------------------------------------------------- view header (used by every view)

export function TopBar({ title, crumb, children }: { title: ReactNode; crumb?: ReactNode; children?: ReactNode }) {
  return (
    <header className="view-header">
      {crumb && <span className="vh-crumb">{crumb}</span>}
      {crumb && <span className="vh-sep">/</span>}
      <h1>{title}</h1>
      <div className="spacer" />
      {children}
    </header>
  );
}
