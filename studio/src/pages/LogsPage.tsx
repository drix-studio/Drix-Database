import { useMemo, useState } from "react";
import { useWorkspace } from "../workspace/workspace";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Code2, ScrollText, Search, Trash2 } from "lucide-react";
import { TopBar } from "../components/Shell";
import { ConfirmDialog } from "../components/Confirm";
import { Empty } from "../components/ui";
import { api } from "../lib/api";
import { formatDateTime, formatMs } from "../lib/format";
import { useAuth } from "../auth/AuthContext";

export default function LogsPage() {
  const { user } = useAuth();
  const [tab, setTab] = useState<"queries" | "server">("queries");
  return (
    <>
      <TopBar title="Logs" crumb="Platform" />
      <div className="page" style={{ display: "flex", flexDirection: "column" }}>
        <div className="utabs" role="tablist">
          <button role="tab" aria-selected={tab === "queries"} onClick={() => setTab("queries")}>
            <Code2 size={13} /> Query history
          </button>
          {user?.superuser && (
            <button role="tab" aria-selected={tab === "server"} onClick={() => setTab("server")}>
              <ScrollText size={13} /> Server log
            </button>
          )}
        </div>
        {tab === "queries" ? <QueryLog /> : <ServerLog />}
      </div>
    </>
  );
}

function QueryLog() {
  const { user } = useAuth();
  const ws = useWorkspace();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["history", 500], queryFn: () => api.history(500), refetchInterval: 5000 });
  const [search, setSearch] = useState("");
  const [onlyErrors, setOnlyErrors] = useState(false);
  const [clear, setClear] = useState(false);
  const items = useMemo(
    () => (q.data?.items ?? []).filter((h) => (!onlyErrors || !h.ok) && (!search || h.sql.toLowerCase().includes(search.toLowerCase()) || h.user.includes(search))),
    [q.data, search, onlyErrors],
  );
  return (
    <>
      <div className="toolbar">
        <div className="input-group" style={{ width: 280 }}>
          <Search size={14} />
          <input className="input" placeholder="Search SQL or user" value={search} onChange={(e) => setSearch(e.target.value)} />
        </div>
        <div className="tabs" role="tablist">
          <button role="tab" aria-selected={!onlyErrors} onClick={() => setOnlyErrors(false)}>
            All
          </button>
          <button role="tab" aria-selected={onlyErrors} onClick={() => setOnlyErrors(true)}>
            Errors
          </button>
        </div>
        <span className="grow" />
        {user?.superuser && (
          <button className="btn sm ghost" onClick={() => setClear(true)}>
            <Trash2 size={13} /> Clear
          </button>
        )}
      </div>
      <div style={{ flex: 1, overflowY: "auto" }}>
        {items.length === 0 ? (
          <Empty icon={Code2} title="No queries">Statements run through the SQL editor, CLI and API show up here.</Empty>
        ) : (
          <div className="table-scroll">
            <table className="table">
              <thead>
                <tr>
                  <th style={{ width: 170 }}>Time</th>
                  <th style={{ width: 110 }}>User</th>
                  <th>Statement</th>
                  <th style={{ width: 90, textAlign: "right" }}>Duration</th>
                  <th style={{ width: 80, textAlign: "right" }}>Rows</th>
                </tr>
              </thead>
              <tbody>
                {items.map((h) => (
                  <tr key={h.id} style={{ cursor: "pointer" }} onClick={() => ws.newQuery(h.sql)} title="Open in SQL editor">
                    <td className="faint" style={{ fontSize: 12, whiteSpace: "nowrap" }}>
                      <span className={`dot ${h.ok ? "green" : "red"}`} style={{ display: "inline-block", marginRight: 8, boxShadow: "none" }} />
                      {formatDateTime(h.ts)}
                    </td>
                    <td className="mono" style={{ fontSize: 12 }}>
                      {h.user}
                    </td>
                    <td>
                      <code className="mono" style={{ display: "block", maxWidth: 640, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {h.sql}
                      </code>
                      {h.error && <div style={{ color: "var(--red)", fontSize: 12, marginTop: 2 }}>{h.error}</div>}
                    </td>
                    <td className="num faint" style={{ textAlign: "right" }}>
                      {formatMs(h.elapsed_ms)}
                    </td>
                    <td className="num faint" style={{ textAlign: "right" }}>
                      {h.rows}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
      <ConfirmDialog
        open={clear}
        onOpenChange={setClear}
        title="Clear query history?"
        danger
        confirmLabel="Clear"
        onConfirm={async () => {
          await api.clearHistory();
          qc.invalidateQueries({ queryKey: ["history"] });
        }}
      />
    </>
  );
}

function ServerLog() {
  const q = useQuery({ queryKey: ["logs", 500], queryFn: () => api.logs(500), refetchInterval: 3000 });
  return (
    <div style={{ flex: 1, overflowY: "auto" }} className="mono">
      {q.data?.items.map((l, i) => (
        <div key={i} className="row" style={{ padding: "6px 16px", borderBottom: "1px solid var(--border)", fontSize: 12, alignItems: "flex-start" }}>
          <span className="faint" style={{ width: 170, flex: "none" }}>
            {formatDateTime(l.ts)}
          </span>
          <span style={{ width: 48, flex: "none", color: l.level === "error" ? "var(--red)" : l.level === "warn" ? "var(--yellow)" : "var(--text-3)" }}>
            {l.level === "info" ? "INFO" : <span className="row" style={{ gap: 4 }}><AlertTriangle size={11} />{l.level.toUpperCase()}</span>}
          </span>
          <span style={{ wordBreak: "break-word" }}>{l.message}</span>
        </div>
      ))}
    </div>
  );
}
