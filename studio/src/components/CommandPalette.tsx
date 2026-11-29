import { useEffect, useMemo, useRef, useState } from "react";
import { Code2, FunctionSquare, LogOut, Moon, PanelLeft, Plus, ShieldCheck, Star, Sun, Table2, type LucideIcon } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { useSchema } from "../lib/hooks";
import { applyTheme } from "../lib/theme";
import { api } from "../lib/api";
import { useAuth } from "../auth/AuthContext";
import { useWorkspace, type TabKind } from "../workspace/workspace";
import { TAB_ICON, useDialogs } from "./Shell";

interface Cmd {
  id: string;
  group: string;
  label: string;
  icon: LucideIcon;
  color?: string;
  hint?: string;
  keywords?: string;
  run: () => void;
}

const VIEWS: [TabKind, string, string, boolean][] = [
  ["home", "Home", "start overview dashboard", false],
  ["schema", "Schema diagram", "erd relations", false],
  ["roles", "Users & roles", "auth grants permissions", true],
  ["keys", "API keys", "rest anon service", true],
  ["realtime", "Realtime", "live events websocket", false],
  ["backups", "Backups", "snapshot restore", true],
  ["logs", "Logs & query history", "history server", false],
  ["settings", "Settings", "theme preferences", false],
];

export function CommandPalette({ open, onClose }: { open: boolean; onClose: () => void }) {
  const ws = useWorkspace();
  const { user, logout } = useAuth();
  const { createTable } = useDialogs();
  const schema = useSchema();
  const saved = useQuery({ queryKey: ["saved"], queryFn: api.savedQueries, enabled: open });
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const cmds = useMemo<Cmd[]>(() => {
    const list: Cmd[] = [
      { id: "new-query", group: "Actions", label: "New query", icon: Plus, hint: "⌥N", run: () => ws.newQuery() },
      ...(user?.superuser
        ? [
            { id: "new-table", group: "Actions", label: "New table", icon: Plus, run: createTable },
            { id: "new-fn", group: "Actions", label: "New function", icon: Plus, run: () => ws.open({ kind: "function" }) },
          ]
        : []),
      { id: "toggle-explorer", group: "Actions", label: "Toggle explorer", icon: PanelLeft, hint: "⌘B", run: () => ws.setExplorer(ws.explorer ? null : "database") },
    ];
    for (const t of schema.data?.tables ?? []) {
      list.push({ id: `t:${t.name}`, group: "Tables", label: t.name, icon: Table2, color: "var(--blue)", hint: `${t.row_count} rows`, run: () => ws.open({ kind: "table", ref: t.name }) });
      if (user?.superuser) list.push({ id: `p:${t.name}`, group: "Policies", label: `Policies on ${t.name}`, icon: ShieldCheck, color: "var(--green)", keywords: "rls", run: () => ws.open({ kind: "policies", ref: t.name }) });
    }
    for (const f of schema.data?.functions ?? []) {
      list.push({ id: `f:${f.name}`, group: "Functions", label: `${f.name}()`, icon: FunctionSquare, color: "var(--orange)", run: () => ws.open({ kind: "function", ref: f.name }) });
    }
    for (const s of saved.data?.items ?? []) {
      list.push({ id: `s:${s.id}`, group: "Saved queries", label: s.name, icon: Star, color: "var(--accent)", run: () => ws.open({ kind: "query", sql: s.sql, title: s.name, savedId: s.id }) });
    }
    for (const [k, label, kw, su] of VIEWS) {
      if (su && !user?.superuser) continue;
      list.push({ id: `v:${k}`, group: "Views", label, icon: TAB_ICON[k].icon, color: TAB_ICON[k].color, keywords: kw, run: () => ws.open({ kind: k }) });
    }
    for (const t of ws.tabs) {
      list.push({ id: `tab:${t.id}`, group: "Open tabs", label: t.kind === "policies" ? `Policies · ${t.ref}` : t.title, icon: TAB_ICON[t.kind].icon, color: TAB_ICON[t.kind].color, run: () => ws.activate(t.id) });
    }
    list.push(
      { id: "theme-dark", group: "Preferences", label: "Dark theme", icon: Moon, run: () => applyTheme("dark") },
      { id: "theme-light", group: "Preferences", label: "Light theme", icon: Sun, run: () => applyTheme("light") },
      { id: "logout", group: "Preferences", label: "Sign out", icon: LogOut, run: logout },
    );
    return list;
  }, [schema.data, saved.data, ws, user, logout, createTable]);

  const filtered = useMemo(() => {
    const s = q.trim().toLowerCase();
    if (!s) return cmds.filter((c) => c.group !== "Policies");
    const words = s.split(/\s+/);
    return cmds.filter((c) => {
      const hay = `${c.label} ${c.keywords ?? ""} ${c.group}`.toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  }, [cmds, q]);

  useEffect(() => {
    if (open) {
      setQ("");
      setSel(0);
      setTimeout(() => inputRef.current?.focus(), 0);
    }
  }, [open]);
  useEffect(() => setSel(0), [q]);
  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  if (!open) return null;
  let lastGroup = "";
  return (
    <>
      <div className="overlay" onClick={onClose} />
      <div className="palette" role="dialog" aria-label="Command palette">
        <div className="palette-input">
          <Code2 size={16} className="faint" />
          <input
            ref={inputRef}
            placeholder="Type a table, view or command…"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setSel((s) => Math.min(s + 1, filtered.length - 1));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSel((s) => Math.max(s - 1, 0));
              } else if (e.key === "Enter" && filtered[sel]) {
                filtered[sel].run();
                onClose();
              } else if (e.key === "Escape") onClose();
            }}
          />
          <span className="kbd">esc</span>
        </div>
        <div className="palette-list" role="listbox" ref={listRef}>
          {filtered.length === 0 && <div className="empty" style={{ padding: 28 }}>No results for “{q}”</div>}
          {filtered.map((c, i) => {
            const header = c.group !== lastGroup ? <div className="palette-group">{c.group}</div> : null;
            lastGroup = c.group;
            const Icon = c.icon;
            return (
              <div key={c.id}>
                {header}
                <div
                  className="palette-item"
                  role="option"
                  aria-selected={i === sel}
                  onMouseMove={() => setSel(i)}
                  onClick={() => {
                    c.run();
                    onClose();
                  }}
                >
                  <Icon size={15} color={c.color} />
                  <span className="grow">{c.label}</span>
                  {c.hint && <span className="hint">{c.hint}</span>}
                </div>
              </div>
            );
          })}
        </div>
        <div className="palette-foot">
          <span>
            <span className="kbd">↑</span> <span className="kbd">↓</span> navigate
          </span>
          <span>
            <span className="kbd">↵</span> open
          </span>
        </div>
      </div>
    </>
  );
}
