// Database (project) switching: the title-bar switcher and the "New database" drawer.
import { useEffect, useState, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import { Check, ChevronsUpDown, Database, LayoutGrid, Plus } from "lucide-react";
import { useAuth } from "../auth/AuthContext";
import { api, type DatabaseInfo } from "../lib/api";
import { compactNumber, formatBytes } from "../lib/format";
import { Drawer } from "./Dialog";
import { useToast } from "./Toast";

const GLYPH_COLORS = ["#7c5cff", "#2f7bf6", "#0f9f6e", "#e0742b", "#d6457a", "#0e9bb3", "#8a6d1f", "#5b5fc7"];

export function dbColor(name: string) {
  let h = 0;
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return name === "main" ? "var(--accent)" : GLYPH_COLORS[h % GLYPH_COLORS.length];
}

export function DbGlyph({ name, size = 26 }: { name: string; size?: number }) {
  return (
    <span className="db-glyph" style={{ background: dbColor(name), width: size, height: size, fontSize: size * 0.42 }}>
      {name.slice(0, 1)}
    </span>
  );
}

export const VALID_DB_NAME = /^[a-z][a-z0-9_-]{0,39}$/;

export function useDatabases() {
  const { user } = useAuth();
  return useQuery({ queryKey: ["databases"], queryFn: api.databases, enabled: !!user, staleTime: 10_000 });
}

/** Switch to another database, reporting failures as a toast. */
export function useSwitchDatabase() {
  const { switchDatabase } = useAuth();
  const toast = useToast();
  return async (name: string) => {
    try {
      await switchDatabase(name);
    } catch (e) {
      toast.error(`Could not open ${name}`, (e as Error).message);
    }
  };
}

export function DatabaseSwitcher({ onNew, onManage, children }: { onNew: () => void; onManage: () => void; children?: ReactNode }) {
  const { database, serverAdmin } = useAuth();
  const dbs = useDatabases();
  const switchTo = useSwitchDatabase();
  const items = [...(dbs.data?.items ?? [])].sort((a, b) => Number(b.main) - Number(a.main) || a.name.localeCompare(b.name));
  const canManage = dbs.data?.can_manage ?? serverAdmin;
  return (
    <DM.Root onOpenChange={(o) => o && dbs.refetch()}>
      <DM.Trigger asChild>
        {children ?? (
          <button className="db-switch" aria-label={`Database: ${database}. Switch database`}>
            <DbGlyph name={database} size={18} />
            <span className="name">{database}</span>
            <ChevronsUpDown size={13} className="faint" />
          </button>
        )}
      </DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align="start" sideOffset={6} style={{ minWidth: 280 }}>
          <div className="menu-head faint" style={{ fontSize: 11, fontWeight: 650, letterSpacing: "0.06em", textTransform: "uppercase" }}>
            Databases
          </div>
          {items.map((d) => (
            <DM.Item key={d.name} className="db-item" onSelect={() => switchTo(d.name)}>
              <DbGlyph name={d.name} />
              <span className="grow" style={{ minWidth: 0 }}>
                <span style={{ display: "block", fontWeight: 550 }}>{d.name}</span>
                <span className="meta">
                  {d.tables} tables · {compactNumber(d.rows)} rows · {formatBytes(d.size_bytes)}
                </span>
              </span>
              {d.name === database && <Check size={14} color="var(--accent)" />}
            </DM.Item>
          ))}
          {dbs.isLoading && <div className="menu-head faint">Loading…</div>}
          {canManage && (
            <>
              <DM.Separator className="menu-sep" />
              <DM.Item className="menu-item" onSelect={onNew}>
                <Plus size={14} /> New database…
              </DM.Item>
              <DM.Item className="menu-item" onSelect={onManage}>
                <LayoutGrid size={14} /> Manage databases
              </DM.Item>
            </>
          )}
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

export function NewDatabaseDrawer({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (o: boolean) => void; onCreated?: (d: DatabaseInfo) => void }) {
  const [name, setName] = useState("");
  const [openAfter, setOpenAfter] = useState(true);
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  const qc = useQueryClient();
  const switchTo = useSwitchDatabase();
  const dbs = useDatabases();
  useEffect(() => {
    if (open) {
      setName("");
      setOpenAfter(true);
    }
  }, [open]);
  const n = name.trim();
  const taken = (dbs.data?.items ?? []).some((d) => d.name === n);
  const problem = !n ? null : !VALID_DB_NAME.test(n) ? "Use lowercase letters, digits, - and _ (start with a letter)" : taken ? "A database with this name already exists" : null;

  async function create() {
    setBusy(true);
    try {
      const d = await api.createDatabase(n);
      toast.success(`Created database ${d.name}`);
      await qc.invalidateQueries({ queryKey: ["databases"] });
      onOpenChange(false);
      onCreated?.(d);
      if (openAfter) await switchTo(d.name);
    } catch (e) {
      toast.error("Could not create database", (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Drawer
      open={open}
      onOpenChange={onOpenChange}
      width={480}
      icon={<Database size={17} />}
      title="New database"
      description="A separate project with its own tables, users, policies, API keys and backups."
      footer={
        <>
          <button className="btn" onClick={() => onOpenChange(false)}>
            Cancel
          </button>
          <button className="btn primary" disabled={!n || !!problem || busy} onClick={create}>
            {busy ? "Creating…" : "Create database"}
          </button>
        </>
      }
    >
      <div className="field">
        <label htmlFor="dbname">Name</label>
        <div className="row" style={{ gap: 10 }}>
          <DbGlyph name={n || "?"} size={34} />
          <input
            id="dbname"
            className={`input mono${problem ? " invalid" : ""}`}
            placeholder="e.g. webshop"
            value={name}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            onChange={(e) => setName(e.target.value.toLowerCase())}
            onKeyDown={(e) => e.key === "Enter" && n && !problem && create()}
          />
        </div>
        <div className="hint" style={{ color: problem ? "var(--red)" : undefined }}>
          {problem ?? "Lowercase, used in URLs and the x-drix-database header."}
        </div>
      </div>

      <div className="drawer-section" style={{ marginTop: 18 }}>
        <div className="drawer-section-title">What you get</div>
        <ul className="db-get">
          <li>An empty database with the built-in roles admin, anon, authenticated and service_role</li>
          <li>Its own REST API and realtime feed, selected with the database name</li>
          <li>Separate API keys, saved queries, history and automatic backups</li>
          <li>You stay a superuser in it as a server admin</li>
        </ul>
      </div>

      <label className="option-row" style={{ cursor: "pointer" }}>
        <input type="checkbox" className="checkbox" checked={openAfter} onChange={(e) => setOpenAfter(e.target.checked)} />
        <div className="grow">
          <div className="title">Open it after creating</div>
          <div className="hint">Switches the Studio to the new database.</div>
        </div>
      </label>
    </Drawer>
  );
}
