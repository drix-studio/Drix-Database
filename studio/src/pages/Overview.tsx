import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowUpRight, Clock, Code2, FileCode2, FunctionSquare, Network, ShieldCheck, Table2, type LucideIcon } from "lucide-react";
import { AreaChart } from "../components/AreaChart";
import { Logo } from "../components/Logo";
import { Kbd, Skeleton } from "../components/ui";
import { useDialogs } from "../components/Shell";
import { api, serverLabel } from "../lib/api";
import { compactNumber, formatBytes, formatDuration, formatMs, formatNumber, relativeTime } from "../lib/format";
import { useSchema } from "../lib/hooks";
import { useAuth } from "../auth/AuthContext";
import { useTabStatus, useWorkspace } from "../workspace/workspace";
import { TEMPLATES } from "./SqlPage";

function Action({ icon: Icon, title, desc, kbd, onClick, color }: { icon: LucideIcon; title: string; desc: string; kbd?: string[]; onClick: () => void; color: string }) {
  return (
    <button className="home-action" onClick={onClick}>
      <span className="home-action-icon" style={{ color, background: `color-mix(in srgb, ${color} 14%, transparent)` }}>
        <Icon size={16} />
      </span>
      <span className="grow">
        <span className="home-action-title">{title}</span>
        <span className="home-action-desc">{desc}</span>
      </span>
      {kbd && (
        <span className="row" style={{ gap: 3 }}>
          {kbd.map((k) => (
            <Kbd key={k}>{k}</Kbd>
          ))}
        </span>
      )}
    </button>
  );
}

function Metric({ label, value, sub }: { label: string; value?: string; sub?: string }) {
  return (
    <div className="metric">
      <div className="metric-label">{label}</div>
      <div className="metric-value">{value ?? <Skeleton w={64} h={22} />}</div>
      {sub && <div className="metric-sub">{sub}</div>}
    </div>
  );
}

export default function HomeView() {
  const { user } = useAuth();
  const ws = useWorkspace();
  const { createTable } = useDialogs();
  const schema = useSchema();
  const metrics = useQuery({ queryKey: ["metrics"], queryFn: api.metrics, refetchInterval: 2000, enabled: !!user?.superuser });
  const logs = useQuery({ queryKey: ["logs", 6], queryFn: () => api.logs(6), refetchInterval: 5000, enabled: !!user?.superuser });
  const history = useQuery({ queryKey: ["history"], queryFn: () => api.history(100) });
  const m = metrics.data;
  const tables = [...(schema.data?.tables ?? [])].sort((a, b) => b.row_count - a.row_count);
  const maxRows = Math.max(1, ...tables.map((t) => t.row_count));
  const recent = (history.data?.items ?? []).slice(0, 6);
  useTabStatus(m ? `up ${formatDuration(m.uptime_seconds)} · ${formatNumber(m.engine.statements)} statements` : null);

  return (
    <div className="page home">
      <div className="home-inner">
        <header className="home-hero">
          <Logo size={44} />
          <div>
            <h1>DrixDB</h1>
            <p>
              {serverLabel()} · signed in as <strong>{user?.user}</strong>
              {m && <> · up {formatDuration(m.uptime_seconds)} · v{m.version}</>}
            </p>
          </div>
        </header>

        <div className="home-grid">
          <section>
            <h2 className="home-h">Start</h2>
            <div className="home-actions">
              <Action icon={Code2} color="var(--accent)" title="New query" desc="Open a SQL editor tab" kbd={["⌥", "N"]} onClick={() => ws.newQuery()} />
              {user?.superuser && <Action icon={Table2} color="var(--blue)" title="New table" desc="Design columns, keys and RLS" onClick={createTable} />}
              <Action icon={Network} color="var(--violet)" title="Schema diagram" desc="Tables and their relations" onClick={() => ws.open({ kind: "schema" })} />
              {user?.superuser && <Action icon={ShieldCheck} color="var(--green)" title="Row level security" desc="Who can see which rows" onClick={() => ws.setExplorer("security")} />}
              {user?.superuser && <Action icon={FunctionSquare} color="var(--orange)" title="New function" desc="Reusable SQL logic" onClick={() => ws.open({ kind: "function" })} />}
            </div>

            <h2 className="home-h">Templates</h2>
            <div className="home-links">
              {TEMPLATES.slice(0, 5).map((t) => (
                <button key={t.name} className="home-link" onClick={() => ws.newQuery(t.sql, t.name)}>
                  <FileCode2 size={14} /> {t.name}
                </button>
              ))}
            </div>

            <h2 className="home-h">Recent queries</h2>
            <div className="home-recent">
              {recent.length === 0 && <div className="faint">Queries you run show up here.</div>}
              {recent.map((h) => (
                <button key={h.id} className="home-recent-item" onClick={() => ws.newQuery(h.sql)}>
                  <span className={`dot ${h.ok ? "green" : "red"}`} style={{ boxShadow: "none" }} />
                  <code>{h.sql.replace(/\s+/g, " ")}</code>
                  <span className="faint">{relativeTime(h.ts)}</span>
                </button>
              ))}
            </div>
          </section>

          <section>
            <h2 className="home-h">Database</h2>
            <div className="metrics">
              <Metric label="Tables" value={schema.data ? String(tables.length) : undefined} sub={m ? `${m.database.indexes} indexes` : undefined} />
              <Metric label="Rows" value={schema.data ? compactNumber(tables.reduce((a, t) => a + t.row_count, 0)) : undefined} sub={m ? `${compactNumber(m.engine.rows_written)} written` : undefined} />
              {user?.superuser && (
                <>
                  <Metric label="Storage" value={m ? formatBytes(m.database.file_bytes + m.database.wal_bytes) : undefined} sub={m ? `${formatNumber(m.database.pages)} pages` : undefined} />
                  <Metric label="Cache hits" value={m ? `${(m.database.cache_hit_ratio * 100).toFixed(0)}%` : undefined} sub={m ? `${formatNumber(m.database.cached_pages)} pages cached` : undefined} />
                </>
              )}
            </div>

            {user?.superuser && (
              <div className="home-card">
                <div className="row" style={{ marginBottom: 6 }}>
                  <span className="home-card-title">Statements / second</span>
                  <span className="grow" />
                  <span className="faint num" style={{ fontSize: 12 }}>
                    {m && m.series.length ? formatMs(m.series.slice(-10).reduce((a, s) => a + s.avg_ms, 0) / Math.min(10, m.series.length)) : "–"} avg
                  </span>
                </div>
                {m ? <AreaChart values={m.series.map((s) => s.statements)} height={96} label="Statements per second, last five minutes" /> : <Skeleton h={96} />}
              </div>
            )}

            <h2 className="home-h">
              Tables <span className="grow" />
              <button className="link-btn" onClick={() => ws.open({ kind: "schema" })}>
                Diagram <ArrowUpRight size={12} />
              </button>
            </h2>
            <div className="home-tables">
              {tables.slice(0, 8).map((t) => (
                <button key={t.name} className="home-table" onClick={() => ws.open({ kind: "table", ref: t.name })}>
                  <Table2 size={14} color="var(--blue)" />
                  <span className="mono grow" style={{ textAlign: "left" }}>
                    {t.name}
                  </span>
                  {t.rls_enabled && <ShieldCheck size={12} color="var(--green)" />}
                  <span className="home-table-bar">
                    <span style={{ width: `${Math.max(4, (t.row_count / maxRows) * 100)}%` }} />
                  </span>
                  <span className="num faint" style={{ width: 44, textAlign: "right" }}>
                    {compactNumber(t.row_count)}
                  </span>
                </button>
              ))}
              {schema.data && tables.length === 0 && <div className="faint">No tables yet.</div>}
            </div>

            {user?.superuser && (
              <>
                <h2 className="home-h">
                  Activity <span className="grow" />
                  <button className="link-btn" onClick={() => ws.open({ kind: "logs" })}>
                    Logs <ArrowUpRight size={12} />
                  </button>
                </h2>
                <div className="home-log">
                  {(logs.data?.items ?? []).map((l, i) => (
                    <div key={i} className="home-log-item">
                      {l.level === "info" ? <Clock size={12} className="faint" /> : <AlertTriangle size={12} color={l.level === "error" ? "var(--red)" : "var(--yellow)"} />}
                      <span className="grow">{l.message}</span>
                      <span className="faint">{relativeTime(l.ts)}</span>
                    </div>
                  ))}
                </div>
              </>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
