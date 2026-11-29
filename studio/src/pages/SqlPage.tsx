import { useCallback, useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import * as DM from "@radix-ui/react-dropdown-menu";
import { BookmarkPlus, ChevronDown, FileCode2, Gauge, ListTree, Play, Star } from "lucide-react";
import { SqlEditor } from "../components/SqlEditor";
import { ResultsPanel } from "../components/ResultsPanel";
import { Dialog } from "../components/Dialog";
import { useToast } from "../components/Toast";
import { MOD, Spinner, Tip } from "../components/ui";
import { api, type SqlResponse } from "../lib/api";
import { formatMs } from "../lib/format";
import { useIsMobile, useLocalStorage, useSchema } from "../lib/hooks";
import { useTab, useTabStatus, useWorkspace } from "../workspace/workspace";

export const TEMPLATES: { name: string; sql: string }[] = [
  {
    name: "Table with row level security",
    sql: `CREATE TABLE notes (
  id BIGSERIAL PRIMARY KEY,
  owner_id UUID NOT NULL DEFAULT current_user_id(),
  body TEXT NOT NULL,
  created_at TIMESTAMP NOT NULL DEFAULT now()
);

ALTER TABLE notes ENABLE ROW LEVEL SECURITY;
GRANT SELECT, INSERT, UPDATE, DELETE ON notes TO authenticated;

CREATE POLICY "own notes" ON notes FOR ALL TO authenticated
  USING (owner_id = current_user_id())
  WITH CHECK (owner_id = current_user_id());`,
  },
  {
    name: "User with role",
    sql: `CREATE ROLE editors;
CREATE USER alice WITH PASSWORD 'change-me-please' IN ROLE editors;
GRANT SELECT, INSERT, UPDATE ON notes TO editors;`,
  },
  {
    name: "SQL function",
    sql: `CREATE OR REPLACE FUNCTION is_team_member(team INT) RETURNS BOOL
STABLE SECURITY DEFINER
AS $$
  SELECT EXISTS (
    SELECT 1 FROM memberships m
    WHERE m.team_id = team AND m.user_name = session_user
  )
$$;`,
  },
  {
    name: "Upsert",
    sql: `INSERT INTO settings (key, value) VALUES ('theme', 'dark')
ON CONFLICT (key) DO UPDATE SET value = excluded.value
RETURNING *;`,
  },
  {
    name: "Join and aggregate",
    sql: `SELECT t.name, count(p.id) AS players, sum(p.goals) AS goals
FROM teams t
LEFT JOIN players p ON p.team_id = t.id
GROUP BY t.name
ORDER BY goals DESC NULLS LAST;`,
  },
  {
    name: "Transaction",
    sql: `BEGIN;
UPDATE accounts SET balance = balance - 100 WHERE id = 1;
UPDATE accounts SET balance = balance + 100 WHERE id = 2;
COMMIT;`,
  },
];

export default function QueryView() {
  const { tab } = useTab();
  const ws = useWorkspace();
  const toast = useToast();
  const qc = useQueryClient();
  const schema = useSchema();
  const mobile = useIsMobile();
  const [sql, setSql] = useState(tab.sql ?? "");
  const [editorH, setEditorH] = useLocalStorage<number>("drix.sql.editorH", 300);
  const [result, setResult] = useState<SqlResponse | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveOpen, setSaveOpen] = useState(false);
  const [renaming, setRenaming] = useState(false);

  // persist the text into the tab (debounced) so it survives reloads
  const saveTimer = useRef<number | null>(null);
  const onChange = useCallback(
    (v: string) => {
      setSql(v);
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(() => ws.update(tab.id, { sql: v }), 400);
    },
    [ws, tab.id],
  );
  useEffect(() => () => {
    if (saveTimer.current) window.clearTimeout(saveTimer.current);
  }, []);

  const run = useCallback(
    async (text: string, mode: "run" | "explain" | "analyze" = "run") => {
      let q = text.trim();
      if (!q) return;
      if (mode !== "run") q = `EXPLAIN ${mode === "analyze" ? "ANALYZE " : ""}${q.replace(/;\s*$/, "")}`;
      setRunning(true);
      setError(null);
      try {
        const res = await api.sql(q);
        setResult(res);
        if (/\b(create|drop|alter|grant|revoke|policy|function|insert|update|delete|truncate)\b/i.test(q)) qc.invalidateQueries({ queryKey: ["schema"] });
        qc.invalidateQueries({ queryKey: ["history"] });
      } catch (e) {
        setError((e as Error).message);
      } finally {
        setRunning(false);
      }
    },
    [qc],
  );

  const rowsResult = result ? [...result.results].reverse().find((r) => r.kind === "rows") : undefined;
  const failed = result?.results.find((r) => r.kind === "error");
  useTabStatus(
    running
      ? "Running…"
      : failed
        ? "Query failed"
        : rowsResult && rowsResult.kind === "rows"
          ? `${rowsResult.row_count.toLocaleString("en-US")} rows · ${formatMs(result!.elapsed_ms)}`
          : result
            ? `Done · ${formatMs(result.elapsed_ms)}`
            : null,
  );

  const onSplitter = (e: React.PointerEvent) => {
    const startY = e.clientY;
    const start = editorH;
    const el = e.currentTarget as HTMLElement;
    el.classList.add("dragging");
    const move = (ev: PointerEvent) => setEditorH(Math.max(100, Math.min(window.innerHeight - 260, start + ev.clientY - startY)));
    const up = () => {
      el.classList.remove("dragging");
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  return (
    <>
      <div className="toolbar">
        <span className="vt-title" onDoubleClick={() => setRenaming(true)} title="Double-click to rename">
          {tab.savedId ? <Star size={14} color="var(--accent)" /> : <FileCode2 size={15} color="var(--accent)" />}
          {renaming ? (
            <input
              className="input vt-rename"
              autoFocus
              defaultValue={tab.title}
              onBlur={(e) => {
                ws.update(tab.id, { title: e.target.value.trim() || tab.title });
                setRenaming(false);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                if (e.key === "Escape") setRenaming(false);
              }}
            />
          ) : (
            <strong>{tab.title}</strong>
          )}
        </span>
        <span className="tb-divider" />
        <button className="btn sm primary" onClick={() => run(sql)} disabled={running}>
          {running ? <Spinner /> : <Play size={13} fill="currentColor" />} Run
          {!mobile && <span className="kbd-inline">{MOD}↵</span>}
        </button>
        <button className="btn sm" onClick={() => run(sql, "explain")} disabled={running}>
          <ListTree size={13} /> Explain
        </button>
        <button className="btn sm" onClick={() => run(sql, "analyze")} disabled={running}>
          <Gauge size={13} /> Analyze
        </button>
        <span className="grow" />
        <DM.Root>
          <DM.Trigger asChild>
            <button className="btn sm ghost">
              <FileCode2 size={13} /> {!mobile && "Templates"} <ChevronDown size={12} />
            </button>
          </DM.Trigger>
          <DM.Portal>
            <DM.Content className="menu" align="end" sideOffset={4}>
              {TEMPLATES.map((t) => (
                <DM.Item key={t.name} className="menu-item" onSelect={() => ws.newQuery(t.sql, t.name)}>
                  {t.name}
                </DM.Item>
              ))}
            </DM.Content>
          </DM.Portal>
        </DM.Root>
        <Tip content={`Save query (${MOD}S)`}>
          <button className="btn sm ghost icon" onClick={() => setSaveOpen(true)} aria-label="Save query">
            <BookmarkPlus size={14} />
          </button>
        </Tip>
      </div>
      <div style={{ height: mobile ? 210 : editorH, display: "flex", flex: "none", minHeight: 0 }}>
        <SqlEditor value={sql} onChange={onChange} onRun={(s) => run(s)} onSave={() => setSaveOpen(true)} schema={schema.data} placeholder="SELECT * FROM …   (⌘/Ctrl + Enter to run)" autoFocus />
      </div>
      {!mobile && <div className="splitter" onPointerDown={onSplitter} role="separator" aria-orientation="horizontal" />}
      <ResultsPanel response={result} running={running} error={error} />
      <SaveDialog
        open={saveOpen}
        onOpenChange={setSaveOpen}
        name={tab.title}
        savedId={tab.savedId}
        sql={sql}
        onSaved={(id, name) => {
          ws.update(tab.id, { savedId: id, title: name, sql });
          qc.invalidateQueries({ queryKey: ["saved"] });
          toast.success("Query saved");
        }}
      />
    </>
  );
}

function SaveDialog({
  open,
  onOpenChange,
  name: initialName,
  savedId,
  sql,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (o: boolean) => void;
  name: string;
  savedId?: string;
  sql: string;
  onSaved: (id: string, name: string) => void;
}) {
  const [name, setName] = useState(initialName);
  const [busy, setBusy] = useState(false);
  const toast = useToast();
  useEffect(() => {
    if (open) setName(initialName);
  }, [open, initialName]);
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={savedId ? "Update saved query" : "Save query"}
      description="Saved queries are stored on the server and appear in the explorer on all your devices."
      footer={
        <>
          <button className="btn" onClick={() => onOpenChange(false)}>
            Cancel
          </button>
          <button
            className="btn primary"
            disabled={!name.trim() || busy}
            onClick={async () => {
              setBusy(true);
              try {
                const r = await api.saveQuery(name.trim(), sql, savedId);
                onSaved(r.id, r.name);
                onOpenChange(false);
              } catch (e) {
                toast.error("Could not save", (e as Error).message);
              } finally {
                setBusy(false);
              }
            }}
          >
            Save
          </button>
        </>
      }
    >
      <div className="field" style={{ marginBottom: 0 }}>
        <label>Name</label>
        <input className="input" value={name} onChange={(e) => setName(e.target.value)} autoFocus />
      </div>
    </Dialog>
  );
}
