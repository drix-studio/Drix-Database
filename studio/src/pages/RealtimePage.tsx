import { useEffect, useRef, useState } from "react";
import { DatabaseZap, Pause, Play, Trash2 } from "lucide-react";
import { TopBar } from "../components/Shell";
import { Empty, OpBadge } from "../components/ui";
import { realtime, type ChangeMessage } from "../lib/realtime";
import { useRealtimeStatus, useSchema } from "../lib/hooks";
import { useAuth } from "../auth/AuthContext";
import { serverUrl } from "../lib/api";

const OPS = ["INSERT", "UPDATE", "DELETE"] as const;

export default function RealtimePage() {
  const schema = useSchema();
  const { user } = useAuth();
  const status = useRealtimeStatus();
  const tables = schema.data?.tables ?? [];
  const [table, setTable] = useState<string>(user?.superuser ? "*" : "");
  const [ops, setOps] = useState<Set<string>>(new Set(OPS));
  const [paused, setPaused] = useState(false);
  const [events, setEvents] = useState<(ChangeMessage & { key: number })[]>([]);
  const counter = useRef(0);
  const opsRef = useRef(ops);
  opsRef.current = ops;

  useEffect(() => {
    if (!table && tables.length) setTable(tables[0].name);
  }, [table, tables]);

  useEffect(() => {
    if (!table || paused) return;
    return realtime.subscribe(table, (m) => {
      if (!opsRef.current.has(m.op)) return;
      setEvents((ev) => [{ ...m, key: ++counter.current }, ...ev].slice(0, 500));
    });
  }, [table, paused]);

  const base = (serverUrl() || window.location.origin).replace(/^http/, "ws");

  return (
    <>
      <TopBar title="Realtime" crumb="Platform">
        <span className="row faint" style={{ fontSize: 12 }}>
          <span className={`dot ${status === "open" && !paused ? "green" : status === "connecting" ? "yellow" : ""}`} />
          {paused ? "Paused" : status === "open" ? "Listening" : status === "connecting" ? "Connecting…" : "Disconnected"}
        </span>
      </TopBar>
      <div className="page" style={{ display: "flex", flexDirection: "column" }}>
        <div className="toolbar">
          <select className="select" style={{ width: 220 }} value={table} onChange={(e) => setTable(e.target.value)} aria-label="Table">
            {user?.superuser && <option value="*">All tables</option>}
            {tables.map((t) => (
              <option key={t.name} value={t.name}>
                {t.name}
              </option>
            ))}
          </select>
          {OPS.map((op) => (
            <label key={op} className="row" style={{ fontSize: 12 }}>
              <input
                type="checkbox"
                className="checkbox"
                checked={ops.has(op)}
                onChange={(e) => {
                  const s = new Set(ops);
                  if (e.target.checked) s.add(op);
                  else s.delete(op);
                  setOps(s);
                }}
              />
              {op}
            </label>
          ))}
          <span className="grow" />
          <span className="faint num" style={{ fontSize: 12 }}>
            {events.length} events
          </span>
          <button className="btn sm" onClick={() => setPaused(!paused)}>
            {paused ? <Play size={13} /> : <Pause size={13} />} {paused ? "Resume" : "Pause"}
          </button>
          <button className="btn sm ghost icon" onClick={() => setEvents([])} aria-label="Clear events">
            <Trash2 size={13} />
          </button>
        </div>
        <div style={{ flex: 1, overflowY: "auto" }}>
          {events.length === 0 ? (
            <Empty icon={DatabaseZap} title="Waiting for changes">
              Inserts, updates and deletes on {table === "*" ? "any table" : <span className="inline-code">{table}</span>} appear here the moment they're committed. Events are filtered by the subscriber's RLS policies.
            </Empty>
          ) : (
            events.map((e) => (
              <div key={e.key} className="feed-item">
                <span className="faint num" style={{ fontSize: 12 }}>
                  {new Date(e.ts).toLocaleTimeString("en-US")}
                </span>
                <span className="row">
                  <OpBadge op={e.op} />
                </span>
                <div>
                  <div className="mono" style={{ fontSize: 12, marginBottom: 4 }}>
                    {e.table}
                  </div>
                  <pre>{JSON.stringify(e.op === "DELETE" ? e.old : e.new)}</pre>
                  {e.op === "UPDATE" && e.old && <pre style={{ color: "var(--text-3)", marginTop: 2 }}>was {JSON.stringify(e.old)}</pre>}
                </div>
              </div>
            ))
          )}
        </div>
        <details style={{ borderTop: "1px solid var(--border)", padding: "10px 16px", flex: "none" }}>
          <summary className="muted" style={{ cursor: "pointer" }}>Subscribe from your app</summary>
          <pre className="code" style={{ marginTop: 10 }}>{`const ws = new WebSocket("${base}/v1/realtime?apikey=<anon key>");
ws.onopen = () => ws.send(JSON.stringify({
  type: "subscribe", id: "notes", table: "notes",
  events: ["INSERT", "UPDATE", "DELETE"], filter: "owner=eq.alice"
}));
ws.onmessage = (m) => console.log(JSON.parse(m.data));`}</pre>
        </details>
      </div>
    </>
  );
}
