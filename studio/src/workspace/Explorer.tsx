import { useMemo, useState, type ReactNode } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import {
  ChevronRight, Code2, Columns3, Copy, Fingerprint, FunctionSquare, KeyRound, Link2, MoreHorizontal, Plus, RefreshCw,
  Search, ShieldCheck, ShieldOff, Star, Table2, Trash2, UserRound, Users, Clock,
} from "lucide-react";
import { useAuth } from "../auth/AuthContext";
import { api, runSql, type TableInfo } from "../lib/api";
import { compactNumber, relativeTime } from "../lib/format";
import { useLocalStorage, useSchema } from "../lib/hooks";
import { quoteIdent } from "../lib/sql";
import { useWorkspace, type ExplorerSection } from "./workspace";
import { useDialogs } from "../components/Shell";
import { ConfirmDialog } from "../components/Confirm";
import { useToast } from "../components/Toast";
import { Skeleton, Tip } from "../components/ui";

function Group({
  id,
  title,
  count,
  actions,
  children,
  defaultOpen = true,
}: {
  id: string;
  title: string;
  count?: number;
  actions?: ReactNode;
  children: ReactNode;
  defaultOpen?: boolean;
}) {
  const [open, setOpen] = useLocalStorage(`drix.explorer.${id}`, defaultOpen);
  return (
    <div className="xg">
      <div className="xg-head" onClick={() => setOpen(!open)} role="button" aria-expanded={open}>
        <ChevronRight size={13} className={`xg-chev ${open ? "open" : ""}`} />
        <span className="xg-title">{title}</span>
        {count !== undefined && <span className="xg-count">{count}</span>}
        <span className="grow" />
        <span className="xg-actions" onClick={(e) => e.stopPropagation()}>
          {actions}
        </span>
      </div>
      {open && <div className="xg-body">{children}</div>}
    </div>
  );
}

function Item({
  icon,
  label,
  meta,
  active,
  depth = 0,
  onClick,
  menu,
  expandable,
  expanded,
  onToggle,
  mono = true,
}: {
  icon: ReactNode;
  label: ReactNode;
  meta?: ReactNode;
  active?: boolean;
  depth?: number;
  onClick?: () => void;
  menu?: ReactNode;
  expandable?: boolean;
  expanded?: boolean;
  onToggle?: () => void;
  mono?: boolean;
}) {
  return (
    <div className={`xi ${active ? "active" : ""}`} style={{ paddingLeft: 10 + depth * 16 }} onClick={onClick} role="treeitem" aria-selected={active}>
      {expandable ? (
        <button
          className="xi-toggle"
          onClick={(e) => {
            e.stopPropagation();
            onToggle?.();
          }}
          aria-label={expanded ? "Collapse" : "Expand"}
        >
          <ChevronRight size={12} className={`xg-chev ${expanded ? "open" : ""}`} />
        </button>
      ) : (
        <span className="xi-spacer" />
      )}
      {icon}
      <span className={`xi-label ${mono ? "mono" : ""}`}>{label}</span>
      {meta !== undefined && <span className="xi-meta">{meta}</span>}
      {menu && (
        <span className="xi-menu" onClick={(e) => e.stopPropagation()}>
          {menu}
        </span>
      )}
    </div>
  );
}

function TableMenu({ t, onDrop }: { t: TableInfo; onDrop: () => void }) {
  const ws = useWorkspace();
  const { user } = useAuth();
  return (
    <DM.Root>
      <DM.Trigger asChild>
        <button className="xi-btn" aria-label={`Actions for ${t.name}`}>
          <MoreHorizontal size={14} />
        </button>
      </DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align="start" sideOffset={4}>
          <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "table", ref: t.name })}>
            <Table2 size={14} /> Open data
          </DM.Item>
          <DM.Item className="menu-item" onSelect={() => ws.newQuery(`SELECT *\nFROM ${quoteIdent(t.name)}\nLIMIT 100;`, t.name)}>
            <Code2 size={14} /> Query in new tab
          </DM.Item>
          {user?.superuser && (
            <DM.Item className="menu-item" onSelect={() => ws.open({ kind: "policies", ref: t.name })}>
              <ShieldCheck size={14} /> Row level security
            </DM.Item>
          )}
          <DM.Item className="menu-item" onSelect={() => navigator.clipboard?.writeText(t.name)}>
            <Copy size={14} /> Copy name
          </DM.Item>
          {user?.superuser && (
            <>
              <DM.Separator className="menu-sep" />
              <DM.Item className="menu-item danger" onSelect={onDrop}>
                <Trash2 size={14} /> Drop table
              </DM.Item>
            </>
          )}
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}

export function Explorer({ section, mobile }: { section: ExplorerSection; mobile?: boolean }) {
  const { user } = useAuth();
  const schema = useSchema();
  const qc = useQueryClient();
  const [filter, setFilter] = useState("");
  return (
    <aside className={`explorer ${mobile ? "mobile" : ""}`} aria-label="Explorer">
      <div className="x-head">
        <span className="x-title">{section === "database" ? "Database" : "Security"}</span>
        <span className="grow" />
        <Tip content="Refresh">
          <button className="xi-btn" onClick={() => qc.invalidateQueries()} aria-label="Refresh">
            <RefreshCw size={13} className={schema.isFetching ? "spin" : ""} />
          </button>
        </Tip>
      </div>
      <div className="x-search">
        <Search size={13} />
        <input placeholder={section === "database" ? "Filter tables, functions…" : "Filter…"} value={filter} onChange={(e) => setFilter(e.target.value)} aria-label="Filter explorer" />
      </div>
      <div className="x-tree" role="tree">
        {section === "database" ? <DatabaseTree filter={filter.toLowerCase()} /> : user?.superuser ? <SecurityTree filter={filter.toLowerCase()} /> : null}
        {schema.isLoading && (
          <div style={{ padding: "8px 14px" }} className="stack">
            {[70, 55, 80, 60].map((w) => (
              <Skeleton key={w} w={`${w}%`} h={12} />
            ))}
          </div>
        )}
      </div>
    </aside>
  );
}

function DatabaseTree({ filter }: { filter: string }) {
  const ws = useWorkspace();
  const { user } = useAuth();
  const toast = useToast();
  const qc = useQueryClient();
  const { createTable } = useDialogs();
  const schema = useSchema();
  const saved = useQuery({ queryKey: ["saved"], queryFn: api.savedQueries });
  const history = useQuery({ queryKey: ["history"], queryFn: () => api.history(100) });
  const [expanded, setExpanded] = useLocalStorage<string[]>("drix.explorer.expanded", []);
  const [drop, setDrop] = useState<TableInfo | null>(null);
  const activeTab = ws.tabs.find((t) => t.id === ws.active);

  const tables = useMemo(() => (schema.data?.tables ?? []).filter((t) => !filter || t.name.toLowerCase().includes(filter)), [schema.data, filter]);
  const fns = (schema.data?.functions ?? []).filter((f) => !filter || f.name.toLowerCase().includes(filter));
  const recent = (history.data?.items ?? []).filter((h) => h.ok).slice(0, 8);

  const toggle = (name: string) => setExpanded(expanded.includes(name) ? expanded.filter((x) => x !== name) : [...expanded, name]);

  return (
    <>
      <Group
        id="tables"
        title="Tables"
        count={tables.length}
        actions={
          user?.superuser && (
            <Tip content="New table">
              <button className="xi-btn" onClick={createTable} aria-label="New table">
                <Plus size={14} />
              </button>
            </Tip>
          )
        }
      >
        {tables.map((t) => {
          const open = expanded.includes(t.name);
          const fkCols = new Set(t.foreign_keys.flatMap((f) => f.columns));
          return (
            <div key={t.name}>
              <Item
                icon={<Table2 size={14} color="var(--blue)" />}
                label={t.name}
                meta={
                  <>
                    {t.rls_enabled && <ShieldCheck size={11} color="var(--green)" />}
                    {compactNumber(t.row_count)}
                  </>
                }
                active={activeTab?.kind === "table" && activeTab.ref === t.name}
                onClick={() => ws.open({ kind: "table", ref: t.name })}
                expandable
                expanded={open}
                onToggle={() => toggle(t.name)}
                menu={<TableMenu t={t} onDrop={() => setDrop(t)} />}
              />
              {open &&
                t.columns.map((c) => (
                  <Item
                    key={c.name}
                    depth={1}
                    icon={
                      c.primary_key ? (
                        <KeyRound size={12} color="var(--yellow)" />
                      ) : fkCols.has(c.name) ? (
                        <Link2 size={12} color="var(--blue)" />
                      ) : t.indexes.some((i) => i.columns[0] === c.name) ? (
                        <Fingerprint size={12} className="faint" />
                      ) : (
                        <Columns3 size={12} className="faint" />
                      )
                    }
                    label={c.name}
                    meta={<span className="xi-type">{c.type_display.toLowerCase()}</span>}
                    onClick={() => navigator.clipboard?.writeText(c.name)}
                  />
                ))}
            </div>
          );
        })}
        {schema.data && tables.length === 0 && <div className="x-empty">{filter ? "No matching tables" : "No tables yet"}</div>}
      </Group>

      <Group
        id="functions"
        title="Functions"
        count={fns.length}
        actions={
          user?.superuser && (
            <Tip content="New function">
              <button className="xi-btn" onClick={() => ws.open({ kind: "function" })} aria-label="New function">
                <Plus size={14} />
              </button>
            </Tip>
          )
        }
      >
        {fns.map((f) => (
          <Item
            key={f.name}
            icon={<FunctionSquare size={14} color="var(--orange)" />}
            label={`${f.name}()`}
            meta={<span className="xi-type">{f.returns}</span>}
            active={activeTab?.kind === "function" && activeTab.ref === f.name}
            onClick={() => ws.open({ kind: "function", ref: f.name })}
          />
        ))}
        {schema.data && fns.length === 0 && <div className="x-empty">No functions</div>}
      </Group>

      <Group
        id="saved"
        title="Saved queries"
        count={saved.data?.items.length}
        actions={
          <Tip content="New query">
            <button className="xi-btn" onClick={() => ws.newQuery()} aria-label="New query">
              <Plus size={14} />
            </button>
          </Tip>
        }
      >
        {saved.data?.items.map((q) => (
          <Item
            key={q.id}
            mono={false}
            icon={<Star size={13} color="var(--accent)" />}
            label={q.name}
            onClick={() => {
              const existing = ws.tabs.find((t) => t.savedId === q.id);
              if (existing) ws.activate(existing.id);
              else ws.open({ kind: "query", sql: q.sql, title: q.name, savedId: q.id });
            }}
          />
        ))}
        {saved.data?.items.length === 0 && <div className="x-empty">Save a query with {navigator.platform.includes("Mac") ? "⌘" : "Ctrl+"}S</div>}
      </Group>

      <Group id="recent" title="Recent" defaultOpen={false}>
        {recent.map((h) => (
          <Item
            key={h.id}
            icon={<Clock size={13} className="faint" />}
            label={h.sql.replace(/\s+/g, " ").slice(0, 60)}
            meta={relativeTime(h.ts).replace(" ago", "")}
            onClick={() => ws.newQuery(h.sql)}
          />
        ))}
        {recent.length === 0 && <div className="x-empty">No queries yet</div>}
      </Group>

      <ConfirmDialog
        open={!!drop}
        onOpenChange={(o) => !o && setDrop(null)}
        title={`Drop table ${drop?.name}?`}
        danger
        confirmLabel="Drop table"
        requireText={drop?.name}
        onConfirm={async () => {
          try {
            await runSql(`DROP TABLE ${quoteIdent(drop!.name)}`, { silent: false });
            toast.success(`Dropped ${drop!.name}`);
            ws.closeWhere((t) => (t.kind === "table" || t.kind === "policies") && t.ref === drop!.name);
            qc.invalidateQueries({ queryKey: ["schema"] });
          } catch (e) {
            toast.error("Could not drop table", (e as Error).message);
          }
        }}
      >
        <div className="callout danger">All rows, indexes and policies of this table are deleted. This can't be undone without a backup.</div>
      </ConfirmDialog>
    </>
  );
}

function SecurityTree({ filter }: { filter: string }) {
  const ws = useWorkspace();
  const schema = useSchema();
  const activeTab = ws.tabs.find((t) => t.id === ws.active);
  const tables = (schema.data?.tables ?? []).filter((t) => !filter || t.name.toLowerCase().includes(filter));
  const roles = (schema.data?.roles ?? []).filter((r) => !filter || r.name.toLowerCase().includes(filter));
  return (
    <>
      <Group id="access" title="Access">
        <Item mono={false} icon={<Users size={14} />} label="Users & roles" active={activeTab?.kind === "roles"} onClick={() => ws.open({ kind: "roles" })} />
        <Item mono={false} icon={<KeyRound size={14} color="var(--yellow)" />} label="API keys" active={activeTab?.kind === "keys"} onClick={() => ws.open({ kind: "keys" })} />
      </Group>
      <Group id="rls" title="Row level security" count={tables.filter((t) => t.rls_enabled).length}>
        {tables.map((t) => (
          <Item
            key={t.name}
            icon={t.rls_enabled ? <ShieldCheck size={14} color="var(--green)" /> : <ShieldOff size={14} className="faint" />}
            label={t.name}
            meta={t.policies.length ? `${t.policies.length} ${t.policies.length === 1 ? "policy" : "policies"}` : t.rls_enabled ? "no policies" : "off"}
            active={activeTab?.kind === "policies" && activeTab.ref === t.name}
            onClick={() => ws.open({ kind: "policies", ref: t.name })}
          />
        ))}
      </Group>
      <Group id="roles" title="Roles" count={roles.length}>
        {roles.map((r) => (
          <Item
            key={r.name}
            icon={r.login ? <UserRound size={14} className="faint" /> : <Users size={14} className="faint" />}
            label={r.name}
            meta={r.superuser ? "superuser" : r.login ? "user" : "role"}
            onClick={() => ws.open({ kind: "roles" })}
          />
        ))}
      </Group>
    </>
  );
}
